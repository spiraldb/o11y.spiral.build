# OTLP protobuf intake

`o11y-ingest::all_signals_router` supplies uncompressed OTLP HTTP/protobuf at
`POST /sinks/{sink_id}/v1/logs`, `POST /sinks/{sink_id}/v1/traces` and
`POST /sinks/{sink_id}/v1/metrics`, plus the standard
fixed gRPC LogsService, TraceService and MetricsService Export methods. The
configured runtime mounts all three; each signal must be enabled in the checked sink.
The compatibility `router` remains HTTP logs-only and `signals_router` serves
HTTP/gRPC logs and traces. See the [crate protocol reference](../crates/o11y-ingest/README.md)
for the complete transport/status matrix and stock Collector settings.

Media-type parameters such as `charset` are rejected; the media type and Bearer
scheme are compared case-insensitively. JSON, gzip and other compression are not
implemented. Set the stock Collector's HTTP base endpoint to
`https://<app-origin>/sinks/<sink-id>` and `compression: none`. gRPC uses the
public host with TLS/HTTP2/ALPN and fixed standard method paths, deriving the sink
from one canonical UUID in `x-o11y-sink-id` metadata. The selected sink still
requires its current Workload, installation and Organization grant.
Use Authorization bearer credentials for the exact canonical application origin, never browser
sessions, query credentials or query-string tokens. This is not a claim of complete
OTLP transport/encoding conformance.

The host composes the router with the real `ProducerAuthenticator` and explicit
`LogsPublisher`, `TracesPublisher` and `MetricsPublisher` implementations. There is
no default publisher or unauthenticated route. The existing verifier checks issuer/signature/lifetime and exact producer audience;
its mandatory current installation gate checks fresh active installation metadata
and the app/Organization binding. The authenticator checks active sink state and its
producer allowlist. The real installation-authenticated SDK write enforces current
destination grants before effects. The synchronous path waits for Catalog publication.
Header credentials are never written to logs or returned in errors.

`o11y-ingest::intake_router`, which the configured runtime mounts, adds Project sinks at
`POST /projects/{project}/workloads/{workload}/v1/{signal}` (a platform token the intake
exchanges for the Workload) and `POST /projects/{project}/v1/{signal}` (a Spiral token used
unchanged), or over gRPC with `x-o11y-project` and, for a platform token, `x-o11y-workload`.
Each request is written with its own credential to the Project's Table on `main` and answered
after commit; see [Project sinks](collector-credentials.md#project-sinks).
Missing, denied, inactive and mismatched resources share an opaque 404 response.
Invalid producer credentials return 401. The checked snapshot must include the requested
signal destination; requesting a disabled signal cannot publish.

HTTP validates static protocol headers, calls `authenticate_sink`, checks the enabled
signal and acquires a process-local scope permit before reading or decoding the body.
The gRPC middleware uses explicit sink metadata and the registered service path
with `authenticate_sink`, checks the enabled signal and acquires the same gate
before application body polling or invoking tonic decoding. It transfers only
the trusted `AuthenticatedSink` through request extensions, rather than re-authenticating
or constructing scope keys from unverified token claims. The authenticator resolves one
immutable sink revision. That same checked snapshot and signal-specific
`o11y_telemetry` wrapper go to the publisher; intake never reloads routing. Admission
occurs before upload, so it does not fence sink/allowlist revocation racing an already
admitted body or publication. Actual SDK writes still enforce destination authority.
HTTP wrappers retain original request bytes; standard tonic decoding normalizes gRPC to
known fields. The storage adapter defines the writer's supported stored representation.
No claim of preserving unknown future protobuf fields in Tables follows from intake.

Empty exports complete as an authenticated no-op. Each nonempty export waits for
durable acceptance of the full request. The synchronous path awaits Catalog
publication. For a Table on `main` with a recorded fold, the SDK confirms durable
segment acceptance. A platform fold later publishes the rows for search.
See [buffered ingestion](runtime.md#buffered-ingestion).

## Bounds and outcomes

Defaults are a 1 MiB body, 256 global front-door requests and a 30-second full-request
deadline. The existing pre-auth global semaphore is shared across protocols and signals.
A second, shared post-auth gate bounds body decoding/normalization and awaited publication:
256 global, 256 per verified installation and 256 per verified sink. A single sink can
use the full default request budget. For custom global `N`,
`IntakeLimits::new` defaults installation capacity to `ceil(N/2)` and sink capacity to
`ceil(installation/2)`. These constructor-derived caps reserve capacity for other
installations at `N >= 2`. `with_scope_limits(per_installation, per_sink)` accepts positive caps
ordered sink <= installation <= global; `None` disables only the sink dimension.

A shared token-bucket gate also bounds fully buffered input attempts: 32 MiB/s globally,
8 MiB/s per installation and 4 MiB/s per sink, with matching one-second bursts by default.
It charges after current authority and body reception, before protobuf decoding/publication.
HTTP counts actual protobuf body bytes; gRPC counts the complete body including its five-byte
frame prefix. A malformed fully buffered message, failed publication, timeout or cancellation
keeps its charge. Failed/oversized body reads are uncharged here and remain subject to the
existing body/concurrency/deadline bounds. Zero-byte HTTP requests cost no byte credit;
this is not a request-rate limiter.

`with_byte_rate_limits` configures positive ordered rates/bursts and bounded key registries.
Every active burst must fit a maximum legal message plus gRPC framing; `new` grows default
bursts if a larger custom message limit needs it. Default registries retain at most 1,024
installations and 4,096 sinks. Atomic rejection spends no partial scope credit. Only fully
replenished idle keys can be removed under registry pressure; an exhausted registry rejects
new keys rather than forgetting debt. There is no waiting or refund. Separate routers,
processes and restarts have independent full bursts. These attempted input bytes are not
published rows, authoritative usage, a bill or a cluster-wide quota. See the operator
[rate setting](runtime.md#input-byte-rate-policy).

Pressure is rejected immediately with static messages; no waiting queue or scope counts
are exposed. New scope pressure returns HTTP 503 with `Retry-After: 1`, or gRPC
`Unavailable`. Existing front-door pressure retains HTTP 429 / gRPC `Unavailable`.
The scope permit remains held through body reception, decoding and awaited publication,
and is released when that future completes, fails, times out or is cancelled. Tonic
client cancellation is tested through the actual HTTP/2 generated client.

The full deadline includes authentication, body reception and publication. These are
process-local request/work bounds, not cluster-wide quotas, resource reservations,
pre-auth connection fairness or hard RSS limits. One installation can still occupy the
front door while credentials or uploads are being checked. The host must separately
bound connections and headers and configure public TLS. Unit adapters plus signed JWTs
qualify protocol admission/cancellation behavior here; they do not qualify live SDK writes.

Success is HTTP 200 with the corresponding official Export response and no
`partial_success`. gRPC returns the corresponding official unary response. Errors use the generated `google.rpc.Status` protobuf type
from `tonic-types`, with bounded static messages and no platform error details.
The narrow protocol behavior follows the [OTLP specification](https://opentelemetry.io/docs/specs/otlp/).

| Condition | HTTP status | Client treatment |
| --- | --- | --- |
| Malformed protobuf or permanent publisher validation failure | 400 | Permanent |
| Invalid producer credential | 401 | Correct credentials |
| Verified installation/sink work cap exhausted | 503 with Retry-After | Retry |
| Missing/denied sink, installation or destination | 404 | Permanent for this request |
| Unsupported media type or compression | 415 | Correct sender configuration |
| Body above configured limit | 413 | Reduce request size |
| Intake concurrency exhausted | 429 | Retry |
| Body transport failure, auth dependency unavailable, publication unavailable or ambiguous | 503 | Retry |
| Request deadline reached | 504 | Retry; outcome may be unknown |

Retryable HTTP responses include `Retry-After: 1`. gRPC uses standard status codes without
`Retry-After` or a `RetryInfo` detail. A deadline drops the local future;
it cannot undo an external commit already in flight. A failure, lost response or
client retry may duplicate records. An unavailable or unconfirmed segment write
is retryable. The existing intake permits bound concurrent requests on both paths.

## Validation and release state

`cargo test -p o11y-ingest` exercises actual SDK JWT verification against a local
signed-token/JWKS fixture. Repository, current installation and publisher adapters
in these tests are explicit test doubles. Tests establish exact-sink denial,
current-gate denial, malformed/oversized bodies, unsupported encodings, bounded
concurrency, deadlines, error mapping and waiting for publication. They also check
that the publisher receives the one checked snapshot. HTTP wrappers retain the original
request bytes; tonic gRPC wrappers contain the normalized known-field message.
They do not establish actual Spiral publication, storage permissions, end-to-end
Collector behavior, cloud deployment or production durability.

Run scoped clippy with `cargo clippy -p o11y-ingest --all-targets -- -D warnings`.
The router installs protobuf 404 and 405 fallbacks. When composing it with another
router that already has a custom fallback, the host must choose one shared fallback
rather than merge two conflicting fallbacks; otherwise Axum rejects composition.

The pinned upstream workspace needs `CARGO_UNSTABLE_BINDEPS=true cargo fmt --all`
for formatting because some upstream manifests use nightly artifact dependencies.
No GCP deployment is authorized before 2026-11-09 and renewed user login.

## Opt-in real Collector qualification

`qualify_spiral_logs` composes this router with the real `ProducerAuthenticator`,
`SpiralInstallationAdmission` and `SpiralLogsWriter`. It requires an explicitly
provisioned disposable fixture manifest, the fixture Application and producer
private JWK files, a remote ScanDAL endpoint, and the existing owned logs Table ID:

```sh
cargo run -p o11y-ingest --example qualify_spiral_logs -- \
  /private/fixture/manifest.json /private/keys/application-private.jwk.json \
  /private/keys/producer-private.jwk.json https://scandal.example \
  EXISTING_TABLE_UUID
```

The fixture requests the application origin, which intake still accepts beside the assigned `<stack API>/apps/<app_id>` audience.
Application and producer credentials use public private-key JWT providers; the
installation connection renews through the registered Application's assertion
provider. No ambient credentials or static production-token fallback are used.
The sink directory is an explicit in-memory fixture. Current installation state,
permission checks, producer signatures, Table writes and Catalog publication are
real platform operations. The existing Table must be bound at
`main:logs_qualification` within the fixture Project; this example creates no
Project, installation or Table and changes no grants.

The example serves intake on loopback, starts stock Collector 0.139.0 through the
existing `integration.py` ownership helpers, sends two distinct official protobuf
logs through its loopback OTLP receiver, and reads the same stable Table through
an independent SDK connection. It verifies native body/service fields and the
stored typed log record, including an integer above JavaScript's exact range.
This is a small owned-fixture scan, not a production search implementation.

The printed Collector recovery directory is private (0700), with private (0600)
files. It holds a short-lived exact-sink producer bearer only in the mounted
Collector configuration, never Docker environment values or console output.
The local Collector runs as root so it can read that private bind mount. Its
export queue and upstream batching are disabled: its HTTP success waits for the
real intake's awaited publication. This profile is for qualification, not a
production collector identity-renewal or durability configuration. The producer
bearer is issued for this bounded exercise and is not renewed inside Collector.

Resources remain for the fixture owner's coordinated cleanup. Stop the owned
Collector using the exact printed recovery path:

```sh
python3 scripts/integration.py cleanup /exact/printed/collector/state
python3 scripts/integration.py cleanup /exact/printed/collector/state --execute
```

Remove the private state directory after inspecting it and completing Docker
cleanup; its configuration contains a credential. Spiral resources belong to the
shared fixture owner's cleanup. Never prune Docker or delete unrelated resources.
A passing run establishes only the recorded source/service/Collector combination,
not released-package, multi-zone, cloud-deployment or production-load qualification.

The real composed path passed on the owned fixture with stock Collector 0.139.0,
Docker 29.8.2 arm64, and public Spiral SDK source
`effb33017ee6039e2b0a69528200df81ec61e19d`. The source example was `95e1def` with
the admission change from `9b81199`: fresh active installation/app/Organization
metadata is checked, and the actual installation-authenticated write enforces
current destination permissions. Generic authorization permission checks are not
used as a substitute for native Table service authorization.

The recorded command was the example invocation above, with the owned fixture's
existing Table UUID and real `https://scandal.spiraldb.dev` endpoint. Two distinctive
logs passed Collector Bearer export, exact-sink producer verification, live
installation admission, Table append and Catalog publication. An independent SDK
connection found both in the same stable Table and checked native body/service
fields plus exact typed log-record protobuf, including integer `9007199254740993`.
No test publisher, allow-all admission provider, Project permission fallback or
expanded grant was used. The owned Collector container/network were removed through
the ownership helpers; final status was empty and its private credential config
was removed. The shared Spiral fixture followed its owner's separate cleanup.

This establishes the narrow deployed API/ScanDAL combination exercised by the run;
the deployed services did not report immutable build revisions. It does not qualify
human OAuth queries, PostgreSQL sink-directory composition, restart durability,
production load, standalone released SDK packages or a cloud deployment.
