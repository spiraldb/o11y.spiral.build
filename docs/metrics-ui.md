# Metric exploration

Enable metrics on a sink to create its stable customer-owned points Table. The **Metrics** page is
the Explorer: it charts metrics with tag filters, group-by and time/space aggregations, from values
ScanDAL aggregates server-side by series and time bucket. See
[time-bucketed metrics](metrics-timeseries.md) for the aggregation semantics and bounds. The
metrics and chart code stay behind the lazy, metrics-enabled workspace boundary.

Hovering or focusing Metrics preloads the explorer and metric names. The explorer shares
name and tag queries within the active user and installation scope. Choices stay fresh for
one minute and unused entries expire after five minutes. Opening a filter starts its
value search. Restoring a saved query with several closed filters avoids a search per chip.

Each query row (`a` to `f`) chooses a metric, tag filters, a space aggregation, group-by tags and
a time aggregation; formulas combine rows by letter with `+ − × ÷`, numbers and parentheses, per
bucket in the browser. Grouped queries join on identical group tag values and an ungrouped query
applies to every group. Every query shares the time range and one interval, which the browser
resolves with the server's automatic rule and sends explicitly, so buckets line up. The chart
draws at most 50 lines, has one tooltip, and zooms to a dragged range with a history entry. The
[web app README](../apps/web/README.md) lists the details and limits.

Raw-point search and PromQL range evaluation remain server routes (the
[alert editor](alert-rules.md) previews rules through the evaluation route); the workspace no
longer offers them as separate Metrics views.

## Validation scope

DOM tests use generated client transports and real published components with explicit test
responses and auth states. The public chart surface is canvas-only; JSDOM has zero layout, so
observer/media shims let the accessible components mount without drawing pixels. Browser and
pixel review are outside these tests.
