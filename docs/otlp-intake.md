# OTLP HTTP logs intake

`o11y-ingest` supplies `POST /sinks/{sink_id}/v1/logs` as a standard OTLP protocol
handler. This slice supports uncompressed `application/x-protobuf` logs only.
Media-type parameters such as `charset` are rejected; the media type and Bearer
scheme are compared case-insensitively. JSON, gzip, other compression, metrics,
traces and gRPC are unsupported. It is not a
claim of complete OTLP transport conformance. Set the stock Collector's OTLP HTTP
base endpoint to `https://<app-origin>/sinks/<sink-id>` and `compression: none`.
Use Authorization bearer credentials for exactly that sink audience, not browser
sessions, query credentials or query-string tokens.

The host composes the router with the real `ProducerAuthenticator` and an explicit
`LogsPublisher`. There is no default publisher or unauthenticated route. The
existing verifier checks issuer/signature/lifetime and exact producer audience;
its mandatory current installation gate checks current grants and active sink
state. Header credentials are never written to logs or returned in errors.
Missing, denied, inactive and mismatched resources share an opaque 404 response.
Invalid producer credentials return 401. The checked snapshot must include a logs
destination.

The handler reads a bounded body and decodes the official OTLP logs message, then
calls `authenticate_sink` immediately before publication. The authenticator
resolves one immutable sink revision. That same `AuthenticatedSink` and the
`o11y_telemetry::Logs` wrapper go to the publisher; intake never reloads routing.
The wrapper retains original request bytes, while the writer's supported stored
representation is defined by the storage adapter. No claim of preserving unknown
future protobuf fields in Tables follows from this handler.

`LogsPublisher::publish` must return success only after publishing the full
request. Empty exports can complete as an authenticated no-op with nothing to publish.
An adapter can call `SpiralLogsWriter::publish` with the checked snapshot
and decoded logs. This crate does not start background tasks, append to an
in-memory queue, or acknowledge a handoff. Partial publication cannot return
success. The host must supply current renewable installation credentials and
resolve the actual destination through public SDK APIs; a checked producer token
is not publication authority. Checks do not fence a grant change racing external
I/O.

## Bounds and outcomes

Defaults are a 1 MiB body, 16 concurrent requests and a 30-second request deadline.
`IntakeLimits::new` allows positive bounds. The deadline covers body reception,
authentication and awaited publication. New requests are rejected immediately when
all permits are in use. These are process-local bounds, not measured capacity or
per-tenant budgets. The host must also bound connections and headers, configure
TLS, and apply admission budgets appropriate to its deployment.

Success is HTTP 200 with the official `ExportLogsServiceResponse` and no
`partial_success`. Errors use the generated `google.rpc.Status` protobuf type
from `tonic-types`, with bounded static messages and no platform error details.
The narrow protocol behavior follows the [OTLP specification](https://opentelemetry.io/docs/specs/otlp/).

| Condition | HTTP status | Client treatment |
| --- | --- | --- |
| Malformed protobuf or permanent publisher validation failure | 400 | Permanent |
| Invalid producer credential | 401 | Correct credentials |
| Missing/denied sink, installation or destination | 404 | Permanent for this request |
| Unsupported media type or compression | 415 | Correct sender configuration |
| Body above configured limit | 413 | Reduce request size |
| Intake concurrency exhausted | 429 | Retry |
| Body transport failure, auth dependency unavailable, publication unavailable or ambiguous | 503 | Retry |
| Request deadline reached | 504 | Retry; outcome may be unknown |

Retryable responses include `Retry-After: 1`. A deadline drops the local future;
it cannot undo an external commit already in flight. A failure, lost response or
client retry may duplicate records. There is no exactly-once guarantee or durable
application buffer. Publisher implementations must classify ambiguous commits as
retryable failures, never pretend that cancellation proves nothing was committed.
The semaphore bounds active local futures, not remote work continuing after
cancellation. Publication recovery remains the storage adapter's responsibility.

## Validation and release state

`cargo test -p o11y-ingest` exercises actual SDK JWT verification against a local
signed-token/JWKS fixture. Repository, current installation and publisher adapters
in these tests are explicit test doubles. Tests establish exact-sink denial,
current-gate denial, malformed/oversized bodies, unsupported encodings, bounded
concurrency, deadlines, error mapping and waiting for publication. They also check
that the publisher receives the one checked snapshot and original request bytes.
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

The fixture's workload must have the exact audience `<origin>/sinks/<sink_id>`.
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

The composed live qualification is currently gated: the owned fixture's installation
can append and independently read the native Table, but the current admission
adapter's direct `table:write` check against that native Table UUID returns denied.
The same permission check against the owning Project succeeds. The example checks
the live admission provider before starting Collector and stops on denial; it does
not substitute a Project check, weaken grants or use a test publisher. This is a
source/service authorization-boundary mismatch, not a successful end-to-end result.
