# metrics (planned)

The metrics app will be a separate Spiral Application with its own tables, writer, query
service and UI. It shares only the convention in `packages/otel_schema` with the logs app:
the OpenTelemetry resource column block, `trace_id` and `span_id` (on exemplars) as the
cross-signal keys, the day-table naming, and deep links between apps.

What differs is the storage model. Metrics are series of points identified by a metric
name and attribute set, queried by time-bucketed aggregation rather than row scans. It
waits on series append and rollups in the Spiral platform, so it is built last.
