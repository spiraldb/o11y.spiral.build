# RunsOn OTLP forwarder

One Rust Cloudflare Worker can forward OTLP from multiple RunsOn stacks to
different [o11y Project sinks](../../docs/collector-credentials.md#project-sinks).
Each exporter token authorizes a single destination.

The settings endpoint is proposed. Local tests simulate its responses.
Without settings the Worker cannot authorize exports.

## Forwarding contract

The Worker accepts OTLP/HTTP POSTs to `/v1/logs`, `/v1/traces` and `/v1/metrics`
with `Content-Type: application/x-protobuf`. Identity and gzip bodies are limited
to 1 MiB on the wire and after decompression. The default rate limit is 100
authenticated requests per 10 seconds per Project and sink across the three signals at each Cloudflare
location.

Each exporter sends an `x-ingest-key` header. The Worker verifies the token
locally using the approved Workload public keys from o11y. A token cannot
select a different Project, Table or Workload through other request headers,
query parameters or OTLP attributes. Invalid credentials receive 401 and
disallowed signals receive 403.

RunsOn jobs can read exporter headers. Jobs with the same token all have the same
write access. A stack-wide token cannot distinguish repositories or jobs. Use
separately authenticated exporters for independent destinations. Treat all
telemetry as untrusted. [RunsOn telemetry](https://runs-on.com/docs/observability/opentelemetry/)
includes bootstrap and agent logs and data sent to the local Collector.
Full GitHub step output requires separate capture and masking.

The Worker strips caller credentials and sends uncompressed protobuf with a
Cloudflare OIDC bearer token to
`https://o11y.spiral.build/projects/{PROJECT_ID}/sinks/{SINK_TAG}/workloads/{WORKLOAD_ID}/v1/{signal}`.
The o11y intake exchanges that token with Spiral. The Worker waits for the
intake response, refuses redirects and passes back protobuf responses and
`Retry-After`. The exporter owns retries. A lost response can cause duplicate
delivery. Oversized batches receive 413 and must be reduced at the source.

## Exporter authentication

Configure RunsOn with a pre-signed compact JWT as the literal `x-ingest-key`
header. Sign it outside CI with a dedicated P-256 private key held by the
Workload owner. The header is a replayable bearer credential for telemetry.
Keep the private key out of RunsOn, the Worker and o11y. Registering that key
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
| `iat`, `exp` | Integer Unix seconds, maximum lifetime 30 days in this prototype |

The token is scoped to the forwarder and cannot serve as a Spiral sign-in
assertion. Rotate it in RunsOn before expiry. Revoking an approved public key
invalidates all the tokens it signed after the settings cache expires. There
is no per-token revocation in this design.

## Proposed o11y settings API

`GET https://o11y.spiral.build/api/otlp-forwarder/settings` accepts a
Cloudflare OIDC assertion from the separate `O11Y_SETTINGS_OIDC` binding.
The app must verify signature, lifetime, exact account issuer, Worker subject,
deployed execution and audience equal to that URL. Scope the response to
the approved installations and sinks for that Worker. Use the app's authorized
Workload view to list current public keys and include only explicitly approved
signing key IDs. Do not accept a caller-selected Workload or key URL.
Return JSON with `Cache-Control: private, no-store`. The example omits real
coordinates. Each coordinate is 32 bytes encoded with unpadded base64url.

```json
{
  "routes": [{
    "project": "proj_A",
    "sink": "a0bc",
    "workload": "work_A",
    "signals": ["logs"],
    "keys": [{
      "kid": "export-1", "kty": "EC", "crv": "P-256", "alg": "ES256",
      "x": "<public x>", "y": "<public y>"
    }]
  }]
}
```

One Workload maps to one Project and sink. The app can approve overlapping
keys for rotation. Omit revoked or suspended routes. The Worker accepts an
empty route list and rejects ambiguous bindings, duplicate key IDs within a
Workload, private fields and invalid keys. A request must match the signed
claims and current route. The app resolves the Table by name, for example
`o11y_logs_a0bc` on main. This does not pin a Table UUID.

Each Worker isolate caches a successful response in memory for five minutes.
Cold starts and expiry trigger a lookup. Invalid signatures and unknown key
IDs cannot force a refresh during this window. A failed refresh returns 503,
with a five-second retry interval. Requests arriving during a refresh may
also receive 503. Expired settings cannot authorize writes. Cache size is
bounded to 256 KiB of JSON. The exporter token and payload never go to the
settings API. Intake requests still require their own OIDC assertion.

## Downstream identity

Give each Workload its own [OIDC binding](https://developers.cloudflare.com/workers/configuration/federated-credentials/oidc-tokens/)
named `SPIRAL_OIDC_<workload-id>`, with the ID including its `work_` prefix.
Set its fixed audience and the corresponding [Spiral trust policy](https://docs.spiraldb.com/docs/services/workloads/platform-identity)
audience to `https://auth.spiraldb.com/workloads/<workload-id>`. Require the
account issuer `https://oidc.cloudflare.com/accounts/<ACCOUNT_ID>`, the exact
[Worker subject](https://developers.cloudflare.com/workers/configuration/federated-credentials/oidc-identity/)
`worker:<WORKER_ID>` and `execution=deployed`. Avoid additional policies that
would accept a shared audience. Keep each Workload's grants limited to its sink.

The Worker obtains a short-lived OIDC assertion from the matching binding.
The o11y Workload endpoint performs the RFC 7523 JWT-bearer grant for that
Workload, requesting the stack API and ScanDAL resources. No Spiral token is
stored in the Worker. A missing binding fails with 503.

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
just ci-runson-worker
```

The recipe runs native tests, checks the Wasm target, installs the locked Node
tools, builds the Worker with Wrangler in dry-run mode and runs the bundle in
local workerd. The smoke test substitutes the OIDC signer and outbound HTTP
service and uses a local rate limiter. No Cloudflare or Spiral account is needed.
