# Application self tracing

Set `O11Y_SELF_TRACE_ENDPOINT=http://127.0.0.1:4318/v1/traces` to export traces to a
local stock Collector; unset it to disable. Requests use Tower TraceLayer and ordinary
tracing spans for authorization, admission, destination, batch/schema work and SDK acceptance.
Only fixed span names and numeric HTTP status are exported, never bodies, credentials or
telemetry attributes. W3C traceparent/tracestate propagate normally; baggage is excluded.
Trace/metrics intake and downstream work are suppressed. The dynamic OTel layer excludes
events and automatic client spans, including exporter diagnostics and outbound requests.

The standard SDK batch exporter defaults to 2,048 queued spans, 512-span batches and a
five-second delay (`OTEL_BSP_*` overrides apply). HTTP timeout is one second; overflow and
export failure lose diagnostics without failing intake. Shutdown waits up to three seconds
after request draining. The Collector owns retries; duplicate diagnostic spans are possible.

For rollout, create a dedicated trace-enabled sink and Workload with the exact app-origin
audience and sink producer grant. Use its generated stock Collector 0.165.0 configuration
and RSA PEM mount ([credentials](collector-credentials.md)); keep only the traces pipeline.
Use a separate loopback receiver, `sending_queue: {enabled: true, queue_size: 64}` and
`retry_on_failure: {max_elapsed_time: 10s}` on its exporter. No production changes are included.
The earlier local Collector loopback proof passed at `d8fe81c`; its Docker harness is removed.
The retained regression covers request/export feedback and queue failure, not real Spiral
storage qualification, production overhead or capacity.
