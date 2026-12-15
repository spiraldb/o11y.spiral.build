# Native metric discovery and service selection

Metric discovery reads the customer's existing points Table through the current delegated
user ∩ installation credential and lists the metric names observed in a window. It does not
decode point/context protobufs, invoke the Prometheus worker or maintain a separate catalog.
A name's units, families and temporalities come from the series search once a metric is chosen.

`POST /api/sinks/{id}/metrics/names/search` is defined in the app contract with generated
Rust and TypeScript clients. The web UI runs the same scan in the browser with the user's own credential
([browser reads](delegated-auth.md#browser-reads)). Supply decimal-string nanosecond `startTimeUnixNano` and
`endTimeUnixNano` for a nonempty inclusive-start/exclusive-end window of at most seven days.
Optional `namePrefix` is literal and case sensitive, including `%`, `_`, backslash and Unicode.
Optional `serviceName` is the exact native resource `service.name`. Nonempty strings retain
whitespace; empty means omit the optional filter. Both strings are limited to 1,024 UTF-8 bytes.

The sink/time/prefix/service predicates and the grouping run in ScanDAL: one aggregate scan of
an immutable Table version groups matching points by `metric_name` and returns each distinct
name once, never the points themselves. The aggregate keeps up to 10,000 names; the response
lists at most 200 (default API limit 50), sorted, within a conservative 1 MiB bound.

The response includes Table/version IDs, names and optional truncation:

- `names`: more names matched than the response lists, or than the aggregate keeps.
- `response_bytes`: another name would exceed the byte bound.

Without truncation every matching name at that immutable version is listed. With `names`
truncation from the response limit, the listed ones are the first in sorted order; narrow the
prefix, service or window to see others. This lists names for that selection, not a
persistent/global catalog, cursor pagination or complete input for mathematical evaluation.

The Metrics explorer's metric picker lists discovered names for the chosen time range, loading
them in the background when the page opens. Authorization and source versions are rechecked on
each backend request. Browser cancellation does not undo already admitted server work; backend
deadlines/admission remain applicable.

## Evaluator source universe

Optional `serviceName` on `describeMetric` and `queryMetricRange` applies to both complete point
reads and empty-window metadata fallback before their input limits. It is an explicit native
resource filter, separate from PromQL label matching. The official translator can derive or
resolve label names differently, so the app does not infer this filter from a `service_name`
matcher and does not rewrite the query. Returned native service values must agree with known
Resource protobufs, including absence; inconsistent projections fail closed.

A selected service with no descriptor does not borrow metadata from another service to
fabricate a known-empty result. Its definition is unsupported/absent in that selected universe.
The UI can discover observed names in that service/window first. Raw all-family data stays
available; supported evaluation families and complete-input semantics are documented in
[metric evaluation](metrics-evaluation.md).

[Live native selection qualification](native-metrics-selection-qualification.md) records exact
143-row SDK oracle, literal filter, sparse selection, truncation, metadata isolation and actual
worker evidence. It qualifies installation-fixture execution mechanics separately from the
generated delegated API/PostgreSQL tests and DOM tests. Human OAuth, browser pixels, physical
scan/pruning costs and performance remain independent qualifications.
