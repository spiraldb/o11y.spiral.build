# traces (planned)

The traces app will be a separate Spiral Application with its own day tables
(`o11y-traces-YYYY-MM-DD`), writer, query service and UI. It shares only the convention in
`packages/otel_schema` with the logs app: the OpenTelemetry resource column block, `trace_id`
and `span_id` as lowercase hex strings for cross-signal joins, the day-table naming, and
deep links between apps.

What differs: one row per span rather than per log record, with span kind, status, start
and end time and duration, and a query path built around trace-id lookup and assembling a
trace from its spans rather than Loki-style log selection. It follows the same pipeline
shape as logs (Collector, Pub/Sub, a single writer per target project).
