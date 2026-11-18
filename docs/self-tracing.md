# Opt-in application self tracing

Set `O11Y_SELF_TRACE_ENDPOINT=http://127.0.0.1:14318/v1/traces` to enable the
Rust host's standard OTLP HTTP/protobuf trace exporter. Leave it unset to disable.
The full endpoint must end in `/v1/traces`; do not put credentials or query parameters in it.
Use the dedicated stock Collector receiver in
[`deploy/collector/self-traces.yaml`](../deploy/collector/self-traces.yaml).
This change prepares rollout configuration; it does not enable production tracing.

Logs requests use the ready-made `tower_http::trace::TraceLayer`, as Spiral does,
to manage `o11y.logs.request` server spans for HTTP and gRPC, including response
body polling. Small callbacks select fixed fields, extract the parent and record
status; raw URI/header defaults are not used. Child
stages measure authorization, scope admission, destination resolution, batch
projection, branch/Table/schema resolution, column alignment, SDK acceptance and Catalog publication.
The SDK acceptance span wraps native segment ingestion when configured; otherwise
it wraps the existing append call. Catalog publication spans exist only for the
existing synchronous append-and-publish path. No acknowledgment or writer semantics
change. Empty batches and failed early stages do not execute later stages.

Span attributes are fixed route/method/protocol names and numeric HTTP response status.
A valid gRPC status header is recorded when available; successful tonic responses
can carry gRPC status in trailers, which this middleware does not inspect.
There are no sink/Table/user IDs, payloads, telemetry attributes, error bodies,
credentials or secret values. The resource contains only `service.name=o11y` and
the app package version. W3C `traceparent` is accepted for logs; baggage and
tracestate are excluded. The SDK's default parent-based sampler respects an
unsampled incoming parent and samples new roots. No trace header is required.

## Feedback and failure boundaries

HTTP trace intake and gRPC `TraceService.Export` run with OTel suppression across
every future poll, including authorization, decoding, SDK calls and publication.
Metrics intake is suppressed too. A small outer suppression middleware wraps
non-log routes before the ready tracing layer, which creates no span for them. A sampled incoming parent cannot re-enable these
paths. The host uses ordinary `tracing` spans through a `tracing_opentelemetry` layer,
following Spiral's existing pattern. Its dynamic per-layer filter exports only spans
with the explicit `o11y::self_trace` target when OTel suppression is absent. It
excludes every event and all automatic SDK/client span targets, avoiding payloads
and credentials from unrelated instrumentation. Dynamic callsite interest ensures
the same stage can be traced for logs and suppressed for trace intake. Preserve
these tests when changing instrumentation or upgrading the OTel pair.

Pinned OpenTelemetry API/exporter 0.32.0, SDK 0.32.1 and tracing-opentelemetry
0.33.0 use the standard batch processor on its dedicated thread with a blocking
HTTP client. The worker enters OTel suppression before export. The queue is fixed
at 2,048 completed spans plus an export batch of at most 128; overflow drops
only diagnostics. Exports run every second with a one-second HTTP timeout.
The SDK exporter attempts each batch once; the stock Collector owns retries.
Collector forwarding has bounded queue/retry limits. Ambiguous forwarding can
duplicate spans. Diagnostic traces are not a durable record of every accepted log.

The small initializer returns the SDK provider. After request draining, the host
explicitly waits up to three seconds for its shutdown.
Unflushed diagnostics can be lost; a final export may still be finishing on the
SDK worker when the host exits. Initialization errors fail startup with opaque
text. Exporter failures do not fail or delay a logs publication. Shutdown failure
prints a fixed message to stderr, which this dedicated trace pipeline never reads.
No HTTP compression feature is enabled in this build; setting a compression
environment variable fails initialization rather than changing the wire encoding.
Standard `OTEL_EXPORTER_OTLP_*` headers may configure transport headers; keep them
unset for the local credentialless receiver. Explicit programmatic queue, resource,
endpoint and timeout settings take precedence over the corresponding defaults.

## Prepared rollout

1. Create a dedicated diagnostics sink in an approved Project and enable traces.
   Create a dedicated producer Workload, register its RSA public key and permit
   the exact canonical application origin as its audience. Allow that Workload
   only on the diagnostic sink. Do not reuse the live logs producer or grant query
   access. The installation's normal write authority must cover the trace Table.
2. Run stock Collector Contrib **0.165.0** with `self-traces.yaml`. Set
   `O11Y_SELF_TRACE_SINK_ENDPOINT` to the complete HTTPS diagnostic trace endpoint
   (`https://APP_HOST/sinks/SINK_UUID/v1/traces`), `O11Y_APP_AUDIENCE` to
   `https://APP_HOST`, and the `SPIRAL_AUTH_TOKEN_URL`, `SPIRAL_WORKLOAD_ID` and
   `SPIRAL_WORKLOAD_KEY_ID` values described in
   [Collector credentials](collector-credentials.md). Mount its private RSA PEM
   read-only at `/etc/otelcol/collector.pem`. Stock `oauth2client` exchanges and
   renews the Workload token; no installation or human token enters the Collector.
3. Keep the diagnostic receiver on loopback, separate from the production log
   receiver. For separate containers, bind its intended container interface and
   expose it only on the intended private interface. The file has only a traces
   pipeline, no diagnostic logs pipeline, and uses uncompressed forwarding as
   required by current intake. Its volatile forwarding queue holds 64 requests,
   with one consumer, a three-second timeout and ten-second retry horizon.
4. Point one candidate app instance at this receiver. Send one uniquely identifiable
   test log, inspect its request stages in the diagnostic sink, then verify that
   trace intake does not produce another export generation. Stop the Collector
   briefly and verify ordinary log acceptance before expanding the rollout.
5. Disable by removing `O11Y_SELF_TRACE_ENDPOINT` and draining the app instance.
   Stop only the diagnostic Collector after its bounded queue drains; revoke only
   the dedicated Workload if retiring it. Do not modify the live mirror's sink,
   Collector, grants, Table or concurrency configuration.

## Local evidence and limits

The tests use source `70ddb13fe1c7982c7b3c6ed413c7a679aed34d61` plus this change,
pinned Spiral source `0c1905673ef3e71080ed85b0821f63eeb49e730a`, and the OTel
versions above. The Collector image is `otel/opentelemetry-collector-contrib:0.165.0`
(manifest digest `sha256:e40d61f10c9a617cca1ffd1be4d7e2b3a4b0f0001798ff07e58cabe82e618cea`).

Run with the repository's shared target directory:

```sh
export CARGO_TARGET_DIR=/Users/blaginin/Documents/o11y.spiral.build/target
cargo test -p o11y-ingest self_traces_propagate --offline
cargo test -p o11y-ingest collector_loopback --offline -- --ignored
cargo test -p o11y self_trace::tests --offline
```

The first test verifies successful signed-fixture logs, sampled parent/child
relationships, HTTP/gRPC trace suppression through awaited downstream work,
and successful log publication within a one-second deadline while an exporter
is held unavailable and more than 2,048 spans overflow its queue. The real
Collector test forwards the request's three spans back into the app's authenticated
HTTP trace intake and checks exactly one export after more than two batch intervals.
Its unique container/configuration are cleaned up on success and failure.
The production exporter test uses ordinary tracing spans through the actual layer
and verifies real protobuf POSTs, one attempt on receiver failure, absence of
failure-generated exports and bounded shutdown against a stalled receiver.

The fixture publisher records request acceptance; it is not real Spiral storage.
Destination and storage-stage changes are scoped wrappers around existing public
SDK calls, validated by compilation and storage unit tests. This proof does not
qualify live SDK durability, provision a real diagnostic sink/Workload, measure
production overhead or establish cloud capacity. No production deployment or
configuration mutation is part of this work.

To repeat with an owned real-service fixture, the existing configured-runtime
example also honors `O11Y_SELF_TRACE_ENDPOINT`. Start a local diagnostic receiver
first, use the fixture/database prerequisites in `qualify_configured`, then run:

```sh
O11Y_SELF_TRACE_ENDPOINT=http://127.0.0.1:14318/v1/traces \
  cargo run -p o11y --example qualify_configured -- \
  OWNED_MANIFEST PRIVATE_APP_JWK PRIVATE_PRODUCER_JWK \
  LOOPBACK_RUNTIME_ORIGIN EXPECTED_TABLE_ID SCANDAL_URL
```

This measures the actual configured destination and writer stages; enable native
segment ingestion through the runtime's existing configuration only when the
owned fixture supports it. This real-service tracing run has not been performed
as part of the local Collector proof above.
