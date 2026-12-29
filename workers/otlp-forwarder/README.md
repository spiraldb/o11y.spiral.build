# Rust OTLP forwarder

A shared Cloudflare Worker forwards OTLP/HTTP from exporters with static
headers to [o11y Project sinks](../../docs/collector-credentials.md#project-sinks).
Each signed exporter token authorizes one destination. The Worker verifies it
locally and uses a separate OIDC assertion for the destination Workload.

## Forwarding contract

The Worker accepts OTLP/HTTP POSTs to `/v1/logs`, `/v1/traces` and `/v1/metrics`
with `Content-Type: application/x-protobuf`. Identity and gzip bodies are limited
to 1 MiB on the wire and after decompression. The default rate limit is 100
authenticated requests per 10 seconds per Project and sink across all three
signals at each Cloudflare location.

Each exporter sends an `x-ingest-key` header. The Worker verifies the token
locally using the approved Workload public keys from o11y. A token cannot
select a different Project, Table or Workload through other request headers,
query parameters or OTLP attributes. Invalid credentials receive 401 and
disallowed signals receive 403.

Anyone who can read a shared exporter token can submit telemetry to its
destination. Treat all telemetry as untrusted and use distinct credentials for
independent destinations.

The Worker strips caller credentials and sends uncompressed protobuf with a
Cloudflare OIDC bearer token to
`https://o11y.spiral.build/projects/{PROJECT_ID}/sinks/{SINK_TAG}/workloads/{WORKLOAD_ID}/v1/{signal}`.
The o11y intake exchanges that token with Spiral. The Worker waits for the
intake response, refuses redirects and passes back protobuf responses and
`Retry-After`. The exporter owns retries. A lost response can cause duplicate
delivery. Oversized batches receive 413 and must be reduced at the source.

## Exporter authentication

Configure the exporter with a pre-signed compact JWT as the literal `x-ingest-key`
header. Sign it offline with a dedicated P-256 private key held by the
Workload owner. The header is a replayable bearer credential for telemetry.
Keep the private key out of the exporter, the Worker and o11y. Registering that key
with Spiral gives its holder the Workload's full authority. Use a dedicated
producer Workload with minimal grants.

The protected JWT header requires `alg=ES256`, `typ=otlp-ingest+jwt` and the
registered `kid`. The payload has these exact fields.

| Claim | Value |
| --- | --- |
| `iss` | Approved producer Workload ID |
| `aud` | The deployment’s unique `INGEST_AUDIENCE` value |
| `project`, `sink` | Project ID and four-character sink tag |
| `signals` | Allowed signal names, usually just `["logs"]` |
| `iat`, `exp` | Integer Unix seconds, maximum lifetime 30 days |

The token is scoped to the forwarder and cannot serve as a Spiral sign-in
assertion. Rotate it in the exporter before expiry. Revoking an approved public key
invalidates all the tokens it signed after the settings cache expires. There
is no per-token revocation in this design.

## Settings and key rotation

The server reads an optional JSON policy from `O11Y_OTLP_FORWARDER`. Each
route maps a producer Workload to one Project, sink, set of signals and list
of approved public key IDs. This example contains no credentials.

```json
{
  "readerWorkload": "work_reader",
  "routes": [{
    "project": "proj_A",
    "sink": "a0bc",
    "workload": "work_A",
    "signals": ["logs"],
    "keyIds": ["export-1", "export-2"]
  }]
}
```

The Worker requests `GET /api/otlp-forwarder/settings` with an assertion from
`O11Y_SETTINGS_OIDC`. The o11y service exchanges it with Spiral for the
configured reader Workload, with only the stack API as the resource. The
reader's trust policy must require the intended Worker issuer, subject,
deployed execution and the audience
`https://o11y.spiral.build/api/otlp-forwarder/settings`. Give this reader
Workload view permission for the producers it serves. Every identity trusted
by the reader can see the same routes. Keep its authority separate from
the producer Workloads.

On each refresh o11y reads the active producers and their registered public
keys through the Spiral Workloads API. It verifies each Project ID and returns
only explicitly approved P-256 verification keys. A missing producer, revoked
visibility, Project mismatch or removal of the last approved key omits the
route. Removing all routes returns an empty list. Missing configuration or
a failed dependency returns 503. Invalid assertions return 401. Responses
carry `Cache-Control: private, no-store`.

The policy supports up to 64 routes and eight approved key IDs per route.
A producer or Project and sink pair cannot appear twice. Use overlapping
key IDs during rotation. The app resolves the Table by name, for example
`o11y_logs_a0bc` on main. The producer's Spiral grants still govern ingestion.

Each Worker isolate caches a successful response in memory for five minutes.
Cold starts and expiry trigger a lookup. Invalid signatures and unknown key
IDs cannot force a refresh during this window. A failed refresh returns 503,
with a five-second retry interval. Requests arriving during a refresh may
also receive 503. Expired settings cannot authorize writes. Cache size is
bounded to 256 KiB of JSON. The exporter token and payload never go to the
settings API. Intake requests still require their own OIDC assertion.

## Downstream identity

Give each producer Workload its own [OIDC binding](https://developers.cloudflare.com/workers/configuration/federated-credentials/oidc-tokens/)
named `SPIRAL_OIDC_<workload-id>`, with the ID including its `work_` prefix.
Set its fixed audience and the corresponding [Spiral trust policy](https://docs.spiraldb.com/docs/services/workloads/platform-identity)
audience to `https://auth.spiraldb.com/workloads/<workload-id>`. Require the
account issuer `https://oidc.cloudflare.com/accounts/<ACCOUNT_ID>`, the exact
[Worker subject](https://developers.cloudflare.com/workers/configuration/federated-credentials/oidc-identity/)
`worker:<WORKER_ID>` and `execution=deployed`. Avoid additional policies that
would accept a shared audience. Keep each Workload's grants limited to its sink.

The Worker obtains a short-lived OIDC assertion from the matching binding and
caches it per Workload in isolate memory until 60 seconds before its `exp`
claim (capped at five minutes), so repeated batches reuse the same assertion
and keep o11y's token and writer caches warm. Settings refreshes prune cached
assertions for removed routes, and an intake `401` evicts the cached assertion
and retries once with a fresh one. The o11y Workload endpoint performs the RFC
7523 JWT-bearer grant for that Workload, requesting the stack API and ScanDAL
resources. No Spiral token is stored in the Worker. A missing binding fails
with 503.

All bindings share the deployed Worker's subject. Distinct audiences prevent
a token issued for one Workload from being replayed against another with a
different audience. Anyone who can change the Worker can still request tokens
from every binding. Use separate Workers when Projects need independent
deployment owners or compromise isolation.

## Local checks

Use the repository Rust and Node versions and `just`. From the repository root, run

```sh
rustup target add wasm32-unknown-unknown
cargo install --locked worker-build --version 0.9.0
just ci-otlp-forwarder
```

The recipe runs native tests, checks the Wasm target, installs the locked Node
tools, builds the Worker with Wrangler in dry-run mode and runs the bundle in
local workerd. The smoke test substitutes the OIDC signer and outbound HTTP
service and uses a local rate limiter. No Cloudflare or Spiral account is needed.
