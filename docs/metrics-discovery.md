# Native metric discovery and service selection

Metric discovery reads the customer's existing points Table through the current delegated
user ∩ installation credential. It projects five native descriptor columns: metric name,
unit, family, aggregation temporality and monotonicity. It does not decode point/context
protobufs, read histogram arrays, invoke the Prometheus worker or maintain a separate catalog.

`POST /api/sinks/{id}/metrics/names/search` is defined in the app contract with generated
Rust and TypeScript clients. Supply decimal-string nanosecond `startTimeUnixNano` and
`endTimeUnixNano` for a nonempty inclusive-start/exclusive-end window of at most seven days.
Optional `namePrefix` is literal and case sensitive, including `%`, `_`, backslash and Unicode.
Optional `serviceName` is the exact native resource `service.name`. Nonempty strings retain
whitespace; empty means omit the optional filter. Both strings are limited to 1,024 UTF-8 bytes.

Native sink/time/prefix/service predicates run before the 100,000-candidate bound. The reader
opens one immutable Table version and requests 128-row columnar batches. It retains at most
200 distinct identifying tuples (default API limit 50) with a conservative 1 MiB response bound.
Descriptions and repeated observations do not create new definitions; actual unit/family/
temporality/monotonicity variants remain distinct. Results sort the observed subset only.

The response includes Table/version IDs, `inspectedRows`, definitions and optional truncation:

- `rows`: another post-filter candidate exists beyond the inspected-row bound.
- `definitions`: another distinct tuple would exceed the result bound.
- `response_bytes`: another tuple would exceed the byte bound.

`inspectedRows` counts decoded candidates, including a tuple refused by a definition/byte bound,
and excludes the undecoded extra row used to detect the row bound. It is not a total or a
physical scan counter. Truncation means other definitions may exist; narrow the filters/window.
Without truncation the matching scan was exhausted at that immutable version. This establishes
observed definitions for that selection, not a persistent/global catalog, globally first names,
cursor pagination or complete input for mathematical evaluation. SDK Arrow batches lack a
byte allocation cap; request/accounting bounds do not establish hard RSS or physical scan bytes.

The UI's **Find metrics** panel runs explicitly, displays limits and snapshot metadata, and
prepares the chosen name, exact resource service and time window in raw or evaluated exploration.
Selection does not execute a query. Each explicit operation fetches afresh; retired query entries
are discarded. Editing filters retires/cancels old requests and results. Focus/reconnect/retry
cannot silently repeat metric discovery, raw search or evaluation. Authorization and source
versions are rechecked on each backend request. Browser cancellation does not undo already
admitted server work; backend deadlines/admission remain applicable.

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
