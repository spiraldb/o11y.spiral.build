# RunsOn OTLP gateway

This Rust Cloudflare Worker forwards one RunsOn deployment's OTLP/HTTP traffic to a
fixed [o11y Project sink](../../docs/collector-credentials.md#project-sinks). Use a
dedicated Project and producer Workload. RunsOn jobs can read the configured
exporter headers, so anyone running job code can submit arbitrary telemetry to
this sink. Treat record contents and resource attributes as untrusted. Never
configure a Spiral credential in RunsOn.

[RunsOn exports](https://runs-on.com/docs/observability/opentelemetry/) include
runner bootstrap logs, host metrics, traces, control-plane signals and telemetry
sent to the runner's local Collector. Full GitHub step stdout/stderr requires
separate capture and masking. The stack endpoint can serve multiple repositories.
Check the stack's other users and existing exporter before changing it.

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

## Configure one deployment

1. From `workers/runson`, copy `wrangler.toml` to the ignored
   `wrangler.local.toml`. Choose a unique Worker name, rate limiter namespace
   and Cloudflare account. The template has no public routes, disables previews
   and fails closed while the sink settings are placeholders. To obtain the
   immutable Worker ID before sink setup, set a temporary valid audience such
   as `https://auth.spiraldb.com` and run
   `npx wrangler deploy --config wrangler.local.toml` without a public route.
2. Create a Project sink in o11y. In Studio approve its setup with a custom OIDC
   policy for the producer. Set the issuer to
   `https://oidc.cloudflare.com/accounts/<ACCOUNT_ID>`. Require both
   `sub=worker:<WORKER_ID>` and `execution=deployed`. Use the deployed script ID
   from [Cloudflare](https://developers.cloudflare.com/workers/configuration/federated-credentials/oidc-identity/).
   Recreating the Worker changes this ID. Approve the Table fold schedules.
3. Set `PROJECT_ID`, the four-character `SINK_TAG` and `WORKLOAD_ID` from o11y in
   the local config. Set the [OIDC binding](https://developers.cloudflare.com/workers/configuration/federated-credentials/oidc-tokens/)
   audience to exactly the value the approved trust policy expects, for example
   `https://auth.spiraldb.com/workloads/work_01GHI`. If the policy omits an
   audience, Spiral expects `https://auth.spiraldb.com`.
4. Generate a fresh 32-byte random key encoded as 64 hex characters in a secret
   manager. Set it with `npx wrangler secret put INGEST_KEY --config wrangler.local.toml`.
   Keep it out of version control. Set a custom domain at the top level of the
   local config, for example
   `routes = [{ pattern = "ingest.o11y.spiral.build", custom_domain = true }]`.
   Run `npx wrangler deploy --config wrangler.local.toml` again.
5. Canary one trusted job with `extras=s3-cache+otel` on a test stack. Configure
   [RunsOn Flex](https://runs-on.com/docs/maintenance/configuration/flex/cloudformation/)
   with `OtelExporterEndpoint=https://ingest.o11y.spiral.build` and
   `OtelExporterHeaders=x-ingest-key=<hex key>`. Use the origin only. The
   exporter appends the signal path. Send a uniquely marked OTLP log through
   the runner's local Collector and confirm it in o11y after the next fold.
   Verify a request without the key returns 401. Check exporter failures and
   ingestion volume before broadening access.
6. To enable every runner in an approved stack, include `otel` in
   `MandatoryExtras`, preserving existing entries. Explicit job extras override
   shared runner extras. Repeat for each intended region. For rollback restore
   the previous exporter and extras, then disable the Worker route. Rotating
   the key requires updating the Worker and exporters together.

## Delivery and limits

Only POSTs to `/v1/logs`, `/v1/traces` and `/v1/metrics` with
`Content-Type: application/x-protobuf` and `x-ingest-key` are accepted. The
Worker bounds both incoming and uncompressed bodies to 1 MiB. Use identity or
gzip encoding. Oversized batches receive 413 and must be reduced at the source.

The Worker requests a platform token and sends uncompressed protobuf to
`https://o11y.spiral.build/projects/{project}/sinks/{tag}/workloads/{workload}/v1/{signal}`.
The intake exchanges it at Spiral and owns validation and storage. The Worker
passes through protobuf responses including partial success and Retry-After.
It never follows redirects or acknowledges in advance. The upstream fetch
timeout is 35 seconds. A lost response can lead to duplicate delivery.

The example rate limit is 100 authenticated requests per 10 seconds across all
signals per Cloudflare location. Tune it for the sink. The Worker has no queue.
The exporter must retry temporary failures including 429, 502, 503 and 504.
Check sink routing, trust policy and schema on persistent 401, 404 or 422.
