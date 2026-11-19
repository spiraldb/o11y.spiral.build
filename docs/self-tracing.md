# Application self tracing

Set `O11Y_SELF_TRACE_ENDPOINT=http://127.0.0.1:4318/v1/traces` to export traces to a
local stock Collector; unset it to disable. Requests use Tower TraceLayer and ordinary
tracing spans for authorization, admission, destination, batch/schema work and SDK acceptance.
Only fixed span names and numeric HTTP status are exported, never bodies, credentials or
telemetry attributes. W3C traceparent/tracestate propagate; baggage is excluded. AlwaysOn sampling retains
self traces even when an upstream parent is unsampled.
Trace/metrics intake and downstream work are suppressed. The dynamic OTel layer excludes
events and automatic client spans, including exporter diagnostics and outbound requests.

The standard SDK batch exporter defaults to 2,048 queued spans, 512-span batches and a
five-second delay (`OTEL_BSP_*` overrides apply). HTTP timeout is one second; overflow and
export failure lose diagnostics without failing intake. Shutdown waits up to three seconds
after request draining. The Collector owns retries; duplicate diagnostic spans are possible.

The `gcp` deployment environment enables the pinned official Collector 0.165.0 sidecar via
`O11Y_TRACE_COLLECTOR_IMAGE`, `O11Y_TRACE_CONFIG_SECRET` and `O11Y_TRACE_KEY_SECRET`.
[Its config](../deploy/gcp/self-traces-collector.yaml) targets dedicated sink
`cd080e8d-d761-42ea-a1c1-a20d87194a08`, Workload `work_U3BDRXFyygEH`, exact audience
`https://o11y.spiral.build`; the RSA PEM exists only in Secret Manager. Both secret refs
are pinned to version 1. The release adds loopback export, Collector startup dependency
and always-allocated CPU for background export; existing scaling limits remain unchanged.
This changes Cloud Run billing to instance-based; no cost or capacity claim is established.

Preparation verified the current production initializer → stock Collector/RSA OAuth →
real dedicated Trace Table `c31a1e5e-381f-480e-b8ad-675ace24a935`: human SDK read found
canary trace `764dace06995a1ca8bf41835213b5f9d`. The retained regression verifies actual
request suppression/queue failure. This assembled proof does not qualify the deployed new
backend or real log-storage stage timings. No serving traffic was changed during preparation.

Changing the three deployment variables supports enable, pinned image/config/key rotation
and disable on the next deployment, including a manual workflow run for the same source.
Unset all three to remove the sidecar, its volumes and backend endpoint/dependency.
Disable preserves the existing CPU billing policy; it does not guess the prior setting.
Request status currently records HTTP status; gRPC trailer status is not inspected.

`group_queue` measures each request until it observes selection for a segment. The existing
`sdk_acceptance` includes that wait and the shared write; it is not pure network time.
`segment_ingest` records the public SDK call once per physical group, under its first
traced request, with links to the others (at most 63) and a bounded request count.
It includes SDK/control-plane/remote work; it cannot identify object-store time by itself.
The public SDK client propagates W3C trace context through stock reqwest middleware,
without exporting client spans or baggage; suppressed requests do not propagate it.
Remote phase attribution additionally requires server instrumentation and configured export.
