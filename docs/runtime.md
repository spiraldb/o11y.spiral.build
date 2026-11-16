# Configured local/proxy runtime

`o11y::runtime::configured_router()` composes the real generated control-plane
routes and OTLP logs, traces, and metrics intake over HTTP/protobuf and standard gRPC.
The default intake publishes synchronously. It returns None only when no configured
runtime variables are present; the caller can then serve the default health shell.
Partial, invalid or unauthorized configuration returns an opaque startup error and
must stop startup. It never converts such an error into an unconfigured shell.

Set the Application ID, public origin, database DSN and one source for the
Application signing key. The HTTP service also requires `O11Y_BROWSER_COOKIE_KEY`, a shared
secret containing the standard base64 encoding of 64 random bytes. Background-only roles do
not use it. Supply the key through the runtime secret store.

```sh
export O11Y_APP_CLIENT_ID=client_YOUR_APPLICATION
export O11Y_PUBLIC_ORIGIN=https://YOUR_APP_ORIGIN
export O11Y_APP_JWK_FILE=/private/operator/application-private.jwk.json
export O11Y_DATABASE_URL='host=127.0.0.1 port=5432 user=o11y dbname=o11y'
```

Supply the database DSN through the operator's secret configuration. The signing key must
be registered to this Application and at most 64 KiB. On Unix, the file must be readable
only by its owner. To inject the JSON directly from a runtime secret store, set
`O11Y_APP_JWK_JSON` in place of `O11Y_APP_JWK_FILE`. Setting both fails startup.
The runtime reads the key at startup and uses the public SDK
`PrivateKeyJwtProvider` with explicit credentials. It never looks for personal
`SPIRAL_*` tokens, saved user logins, ambient workload credentials or static
installation-token fallbacks. Startup verifies the authenticated app is the exact
configured active Application before opening the service.

Optional endpoint variables default to:

| Variable | Default |
| --- | --- |
| `O11Y_PLATFORM_API_URL` | `https://api.spiraldb.dev` |
| `O11Y_PLATFORM_RESOURCE_URL` | The configured platform API URL |
| `O11Y_PLATFORM_AUTH_URL` | `https://auth.spiraldb.com` |
| `O11Y_SCANDAL_URL` | `https://scandal.spiraldb.dev` |

Endpoint URLs must use HTTPS, or HTTP on loopback for explicit local service tests.
The public audience is always a canonical HTTPS origin with no path, credentials,
query, fragment or trailing slash. An HTTP server may sit behind its TLS reverse
proxy; the configured origin, not an untrusted Host header, defines the application audience.
Optional `O11Y_PROMETHEUS_WORKER` enables bounded reference metric evaluation with an
absolute executable path; it has no default. See [evaluation configuration and semantics](metrics-evaluation.md).
The separate `o11y rules-worker` process requires that setting and complete runtime configuration;
it uses its own query host and renewable installation authority for [durable metric alerts](alert-rules.md).

Changing any runtime setting requires restart. Merely setting an optional endpoint or
policy without the required configuration fails closed.

`O11Y_DATABASE_MIGRATIONS` defaults to `apply`, which applies missing committed migrations
under a database lock. Set it to `verify` for rolling deployments after the database has
been initialized. Verification requires the complete migration ledger to match and makes
no schema changes at startup. See the [Cloud Run deployment guide](../deploy/gcp/README.md).

## Buffered logs canary

The deployed smoke uses synchronous Catalog publication. For the dedicated
[US-East canary](https://github.com/spiraldb/o11y.spiral.build/issues/25), provision
one Pub/Sub topic and attach its pull subscription before enabling the intake.
Keep the dedicated active sink on its base logs schema for the pilot. Set the same
`O11Y_PUBSUB_LOGS_SINK_ID` on both processes.

| Process | Additional variable | Value |
| --- | --- | --- |
| `o11y` | `O11Y_PUBSUB_LOGS_TOPIC` | `projects/PROJECT/topics/TOPIC` |
| `o11y logs-worker` | `O11Y_PUBSUB_LOGS_SUBSCRIPTION` | `projects/PROJECT/subscriptions/SUBSCRIPTION` |

Both processes require the Application, database and platform settings above.
On GCP, attach separate service identities. Grant the intake identity Pub/Sub
Publisher on the topic and the worker identity Pub/Sub Subscriber on the
subscription. The worker also needs the app database and renewable Spiral
installation authority. Give it a continuously running process. Test the
identities and subscription on synthetic data before enabling a service mirror.

The intake accepts the canary's logs after Pub/Sub confirms the publish. The
message retains the accepted sink revision, producer identity, timestamp and
original protobuf. The revision identifies the destination, schema and
processor. The worker collects compatible requests for up to two seconds,
64 messages or 4 MiB of raw OTLP, subject to the writer's 10,000-row and
16 MiB projected-data bounds. It checks current installation and sink authority
and commits to the retained Table. It then acknowledges the messages. Traces,
metrics and logs for other sinks use synchronous Catalog publication.

Expect retries and occasional duplicates after ambiguous publication or lost
acknowledgments. During a platform failure or suspension, uncommitted
deliveries remain eligible for redelivery. Monitor the oldest unacknowledged
message age against the subscription's retention limit. The worker logs
aggregate committed rows, raw and projected bytes, and acceptance-to-commit
age. Measure query visibility independently. To roll back a mirror, disable
its Collector branch and drain the subscription before removing the worker.

For local testing, set `O11Y_PUBSUB_EMULATOR_ENDPOINT` on each process to the
official emulator's loopback HTTP URL including its port. The app uses
anonymous credentials for that endpoint. Run the emulator tests with its
URL in `O11Y_TEST_PUBSUB_EMULATOR`. The local qualification command starts the
pinned emulator in Docker, runs the two fault tests, and stops its container.

```sh
deploy/local/pubsub-qualification.sh
```

## Input byte-rate policy

Intake defaults to 32 MiB/s globally, 8 MiB/s per verified installation and 4 MiB/s per
verified sink, each with a one-second burst. HTTP and gRPC share the same buckets across
signals. The optional `O11Y_INTAKE_BYTE_RATE_LIMITS` environment variable sets strict JSON
for the process's input-attempt policy. For example, to use the defaults explicitly:

```json
{"global":{"bytesPerSecond":33554432,"burstBytes":33554432},"perInstallation":{"bytesPerSecond":8388608,"burstBytes":8388608},"perSink":{"bytesPerSecond":4194304,"burstBytes":4194304}}
```

All three fields are required; use `"perSink": null` to disable only the sink dimension.
Rates/bursts are positive unsigned integers, ordered sink <= installation <= global.
Every active burst must fit the 1 MiB message bound plus the five-byte gRPC prefix.
Unknown/duplicate fields, omitted policies, wrong types, oversized/non-UTF8 settings and
invalid bounds fail startup with the ordinary opaque configuration error. The setting is
limited to 8 KiB. Registries are capped at 1,024 installations and 4,096 sinks; only fully
replenished idle entries can be forgotten. Registry pressure also rejects immediately.

The gate charges fully buffered bytes after current authorization and before decoding or
publication. HTTP counts its body; gRPC includes framing. Malformed messages, retries,
failed publication and canceled work retain their charges. Failed or oversized body reads
are not charged by this gate. Empty HTTP messages cost no byte credit. There is no waiting,
refund, byte-rate retry deadline or hard memory guarantee. Pressure returns retryable
503/Unavailable; current body/concurrency/deadline controls still apply.

These are attempted wire bytes, not successful publication, a usage estimate or a bill.
The policy is process-local: replicas and restarts have independent full bursts. Choosing a
rate does not establish sustainable capacity. Customer cardinality, cluster-wide fairness
and authoritative Spiral metering remain separate work.

## Database and runtime boundaries

Use one authoritative PostgreSQL endpoint at a literal loopback address, localhost,
or an absolute Unix socket path. The runtime rejects multi-host and remote DSNs and
`sslmode=require`. To connect to a remote database, use a local proxy that handles
the authenticated, encrypted connection.

The runtime checks and applies committed migrations before serving requests. Sink and
rule operations share one pool per process. Set `O11Y_DATABASE_POOL_SIZE` to a value
from 1 to 16 to override the default of 4. Include every app replica, rules worker,
and overlap during a rollout when sizing the database connection budget.

Pool checkout has a two-second deadline. When a connection dies, later checkouts can
replace it once PostgreSQL is reachable. A request that loses its connection or times
out while waiting for a slot returns the ordinary unavailable error. The pool replaces
connections without replaying SQL operations.

`GET /api/readiness` returns HTTP 200 when the configured process can query its
PostgreSQL migration ledger through the application pool. It returns HTTP 503 if
the process is unconfigured, the ledger query fails, or checkout and query take
more than two seconds together. This probe requires no credentials. Use it for
traffic admission and use `GET /api/health` for process liveness.

PostgreSQL statement and lock limits are 20s and 5s during migration and 1500ms and
500ms on every ordinary session. They apply even when a caller drops its query future.
Host request and job deadlines still apply. If the connection is lost during a commit,
the caller can use the operation's normal revision or idempotency checks when retrying.

The operator app's renewable SDK credential source exchanges into installation
clients with the SDK's public trusted-issuer flow. The runtime shares a redirect-
disabled HTTP pool and caches at most 128 installation Clients. Cache construction,
network/credential resolution and evicted Client destruction stay outside the
short cache lock. It caches connection/token providers, not installation status or
authorization decisions. Producer admission calls real `SpiralInstallationAdmission`
on every request; actual Table writes and Catalog publication enforce current
destination grants through that installation's client.

Intake loads `directory.retained_named(admitted_snapshot.reference)`, requires exact
snapshot equality, and reads the historical signal locator from that revision. The logs
publisher also takes resource-string definitions from that same retained record, verifies
their content-derived processor identity and projects them against the exact opened Table
schema. Current configuration cannot substitute for an already admitted revision's mapping.
Missing locators and mismatched snapshots fail closed. The writer resolves the
configured Project/branch/path and requires the expected stable Table ID before
append, then awaits real Catalog publication. It never reloads current routing,
uses a fake publisher, acknowledges an in-memory handoff or substitutes a broader
operator/user identity. Timeouts and ambiguous commits may cause duplicate delivery
on Collector retry; this is conventional at-least-once behavior.

Interactive routes use `DelegatedAuthenticator`, preserving the original incoming
user credential and active installation intersection. The host controls HTTP request
concurrency. In Cloud Run, the revision's concurrency setting bounds the requests routed
to each instance, and the service's scaling settings bound the number of instances.
API routes enforce a 30-second deadline, a 1 MiB body limit and parsed header limits of
64 values and 16 KiB. These per-request limits use generated contract errors.
Scandal owns native query admission in the shared cell. The local Prometheus evaluator
separately admits two jobs per process and one per installation and sink. It holds each
slot through child reaping and returns `Unavailable` when full.
OTLP keeps its own
16-request/30-second/1-MiB limits and protobuf failures. HTTP and gRPC intake share the
pre-authentication semaphore and full-request deadlines, then a 16 total / 8 per installation /
4 per sink gate after exact producer, installation and enabled-signal checks, before body
buffering or protobuf decoding. These permits cover the intake's durable acceptance step.
Scope pressure
returns retryable HTTP 503 / gRPC Unavailable; the pre-authentication HTTP overload remains 429. Standard gRPC
method paths select the sink with one canonical UUID in `x-o11y-sink-id` metadata;
Authorization carries an exact application-origin token. The selected sink
independently requires its current allowed Workload and matching installation/Organization.
The listener/proxy must support HTTP/2 (h2c on local loopback or TLS/ALPN publicly);
HTTP/protobuf uses `/sinks/{id}/v1/logs`, `/sinks/{id}/v1/traces` and
`/sinks/{id}/v1/metrics`. The standard gRPC MetricsService is enabled with the
logs/traces services through `all_signals_router`. Compression remains
unsupported. The routers merge with one custom fallback.

The listening server/reverse proxy must bound connections, raw header parsing,
HTTP header-read time and TLS; middleware limits apply after headers are parsed.
Configure shutdown in the server owner so in-flight requests can finish. The
example binds loopback by default and uses Ctrl-C shutdown:

```sh
cargo run -p o11y --example configured
```

No Table is automatically created, no cloud fixture is provisioned and no telemetry
is sent by startup. Tests cover configuration absence/partial failure, local DSN
restrictions, private key permissions, exact-revision routing, bounded Client cache
and canonical API limits. They do not claim production TLS, durability, capacity or
production deployment qualification. No GCP deployment is part of this runtime.


## Opt-in configured-runtime qualification

With an explicitly owned fixture from `scripts/spiral_fixture.py`, an existing logs
Table and a running configured server, run:

```sh
# O11Y_DATABASE_URL identifies the same disposable local database as the server.
cargo run -p o11y --example qualify_configured -- \
  /private/run/manifest.json /private/run/app-private.json \
  /private/run/producer-private.json http://127.0.0.1:18080 \
  EXPECTED_TABLE_UUID https://scandal.spiraldb.dev
```

This is an explicit live test, not a startup action. It checks the active exact
installation and actual Table identity/owning Project, then creates only the
fixture's local sink configuration using the committed PostgreSQL state adapter.
An existing identical configuration is reused; a different one is never overwritten.
It obtains a renewable producer credential for the canonical HTTPS application audience,
sends one current-time synthetic OTLP log, requires a complete official success
response, and independently reopens the same Table using a renewable installation
client. The native exact-marker predicate runs before the three-row limit; typed
columns and the official stored LogRecord protobuf must match. It also requires
401 for an invalid producer and for producer access to the generated interactive
`getSink` API. Keys remain in their original private files and errors omit SDK
bodies and credentials. No cloud resource is created or removed by this example.

On 2026-11-07 this passed against the configured local server, actual PostgreSQL
state and deployed Spiral services using public SDK source `effb33017e`. Table
`a8a0c86e-ce1e-4b82-85eb-6ede47a5bd70` published version
`01a1b962-f55c-73d4-8fc1-85c352d928c3`; one request returned OTLP 200 and the
independent exact-marker read returned one matching native/protobuf row. Both
negative checks returned 401. The marker was
`o11y-configured:025df8f4b9bb49478b90db6c1f6df1b1:814679fb-3997-4538-88a2-d23c3db449b3`.
This qualifies the PostgreSQL directory, retained-revision routing and actual
installation-authenticated synchronous publisher composition for that controlled
run. It does not qualify human OAuth, GCP deployment, throughput, crash recovery or
exactly-once delivery. Retrying an ambiguous publication can still create duplicates.


## Trusted host HTTP middleware

Library hosts can call `configured_router_with_http(ClientWithMiddleware)` to supply trusted
middleware for Application startup, producer verification and background installation SDK
clients. The normal binary retains its default transport. Canonical API/auth/ScanDAL origins
remain the configured endpoints: changing an API URL to a test proxy would also change its
capability audience. Supplying HTTP middleware lets an integration host observe or interrupt
an exact publication request while preserving that identity and public TLS.

Interactive delegated clients keep their own authenticator transport and original incoming
credentials. Transport failures retain the normal opaque startup/publication errors and never
fall back to a default client or a broader identity. No fault switch or extra environment
setting is introduced into the product runtime.
