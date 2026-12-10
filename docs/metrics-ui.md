# Metric exploration

Enable metrics on a sink to create its stable customer-owned points Table. The **Metrics** page is
the Explorer: it charts metrics with tag filters, group-by and time/space aggregations, from values
ScanDAL aggregates server-side by series and time bucket. See
[time-bucketed metrics](metrics-timeseries.md) for the aggregation semantics and bounds. The
metrics and chart code stay behind the lazy, metrics-enabled workspace boundary.

Raw-point search and PromQL range evaluation remain server routes (the
[alert editor](alert-rules.md) previews rules through the evaluation route); the workspace no
longer offers them as separate Metrics views.

## Validation scope

DOM tests use generated client transports and real published components with explicit test
responses and auth states. The public chart surface is canvas-only; JSDOM has zero layout, so
observer/media shims let the accessible components mount without drawing pixels. Browser and
pixel review are outside these tests.
