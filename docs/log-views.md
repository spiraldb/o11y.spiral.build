# Portable log views

Open **Save or load view** in Explore logs. **Export view** downloads a version 2 JSON file (version 3 when it uses OTLP attributes) containing the selected sink ID and the current draft search settings. Invalid draft filters prevent download. **Import view** accepts a file for the currently selected sink, fills its form and clears/cancels previous query results. Review the settings and press **Search logs** to run them. Import never searches automatically or selects a different sink.

Relative windows save the preset duration (15 minutes, one hour, six hours or one day). A later search evaluates that duration against the current time. Fixed windows, including trace/span correlation, save the exact inclusive-start and exclusive-end decimal nanosecond bounds and current trace/span/service filters. Import does not preserve returned-span completeness notes or establish a complete trace. Exact empty service names remain distinct from no service constraint; whitespace remains significant.

## Resource column filters and values

Each resource filter selects a configured native column and an exact string value. All filters must match. An active empty value matches the stored empty string, not null; remove the filter to make it unconstrained. Case and whitespace are preserved. Up to 16 unique column names are allowed, each with a value of at most 1,024 UTF-8 bytes. Every imported filter remains visible and editable, including filters whose column is not in the last search response. Unknown/unconfigured columns are rejected by the service rather than silently ignored.

Column choices come from the last successful log-search response. Editing or importing retires results but retains those choices as editing hints within the current sink/session. They grant no authority and are checked again on Search logs; there is no automatic configuration/schema request. Changing sink/session replaces the editor and its hints.

**Native resource values** in each record show stored strings in quotes and native null as `null`. Empty and whitespace strings remain distinguishable. A missing returned field is labelled separately from null. Null can represent missing/non-string source data, an earlier revision or an unfilled column. It does not prove backfill coverage or the absence of the original resource attribute. A compatible column adopted for future writes can contain older values unrelated to its current mapping. Record details show the original row's exact sink revision; snapshot details identify the selected configuration revision/definitions and immutable native Table/version.

### Resource columns on the hosted collector

A sink on the hosted collector maps a resource attribute by column name: a nullable string
column named `resource.<attribute key>` on its `logs` Table, such as
`resource.k8s.namespace.name`, holds that attribute's string value. Add one under **Resource
columns** in the sink's **Manage** view; the column is added to the Table with your own
authority, and rows written before it hold null. A sink maps at most 16. The collector writes
no logs while any `resource.` column is misconfigured: not a nullable string, an empty key, a
key longer than 1,024 bytes or holding a control character, a repeated name, or a 17th column.
The **Manage** and **Logs** views then name the first such column and why; fix or drop it. The
editor adds nothing to such a Table.

## Zoom the time window

The volume chart above the results is a wall-clock axis. A cursor follows the pointer and
shows its UTC time and the number of logs in the bar under it. Drag across the chart to
search exactly the selected range, rounded outward to the second (to the millisecond in
windows shorter than two minutes); the readout shows the range and its length while
dragging, and Escape cancels. Double-click the chart to zoom out to the window you zoomed
in from, back to the original preset. With no zoom to return to, such as after changing
the window another way, double-click doubles the span around its center without reaching
past the current time. From the keyboard, Enter on a focused bar zooms to that bar's
bucket. A zoom is a fixed window, saved with exact bounds; choose a preset in
**Time window** to return to a relative one.

## Inspect a record

Select a log row to open its details. The panel loads the row's stored OTLP payload and
shows, in order, its **Attributes**, **Details** (the body, clocks as UTC readings with
their exact nanoseconds beside them, severity, trace and span IDs, flags and the admitting
sink revision), the **Resource** that produced it and the instrumentation **Scope** that
emitted it. Each heading shows its row count. A section appears only when it has content;
while the payload loads, a placeholder holds the Attributes section if loading takes more
than a moment. Time, service and message are table columns, so the panel does not repeat
them above the attributes. **OTLP JSON** at the bottom keeps its code hidden until
**Show** and holds the panel's only **Copy** action. Drag the panel's left edge, or focus
it and use the arrow keys, to resize it; this browser remembers the width. The read uses
the exact selected row and snapshot, and is cancelled when the selection changes.
[Detail API and limits](control-api.md#inspecting-a-logs-otlp-payload)

## Attribute columns and filters

A log record, resource or scope attribute can be added to the table with **+** and
removed with **−**, or with **×** in its column header. The filter icon opens a draft
condition in the query field with the value filled in. Choose an operator, edit the
value, then press Enter to apply it or Escape to discard it. Strings and booleans offer
`=` and `≠`; integers and doubles also offer `<`, `≤`, `>` and `≥`. Comparisons are
typed: the integer `200` does not match the string `"200"`, and an absent key never
matches, even for `≠`. Click a token to edit it the same way. On the record's trace and
span IDs, the filter icon drafts the search's own trace and span filters, and the trace
ID also has **Open trace**. Each change runs the search again and keeps the inspected
record open when it is still in the results.

The service reads these values from the stored protobuf payloads. Filters run inside the
scan before the row limit, alongside the native filters. Only the requested attributes
are decoded. When a key repeats, columns and filters use its first occurrence, and the
panel marks later ones as duplicates without controls. A cell shows `—` when the record
has no such key, and `nested` when its value is an array, key/value list or empty value.
Cells show a type tag only when a column mixes value types. A search allows at most 16
attribute columns and 8 attribute filters, with keys and string values of at most 1,024
UTF-8 bytes. Attribute filters also apply to the volume summary.

Attribute access depends on the `spql.proto.get` and `spql.proto.decode` query
functions. A query service that predates them rejects any search that uses attributes.
[Storage details](storage-adapter.md#otlp-attribute-columns-and-filters)

## Version 3 format and earlier versions

The UI owns this local file format; it is not an application API contract. Its top-level fields are exactly:

- `schemaVersion`: integer `3` when attribute columns or filters are present, otherwise `2`.
- `sinkId`: a nonzero lowercase UUID matching the selected sink.
- `filters`: required integer `minimumSeverity` (0, 1, 5, 9, 13, 17 or 21) and `limit` (1–2,000); optional `serviceName`, `bodyContains`, `traceId`, `spanId` and `resourceFilters`; version 3 adds optional `attributeColumns` and `attributeFilters`.
- `time`: either `{"kind":"relative","minutes":60}` using a supported preset, or `{"kind":"fixed","startTimeUnixNano":"0","endTimeUnixNano":"1"}`.

`resourceFilters` is an array of at most 16 objects with exactly `columnName` and `value` string fields. Names match `attr_[a-z][a-z0-9_]*`, are unique and at most 64 bytes; values may be empty but are at most 1,024 UTF-8 bytes. No attribute mapping, returned value or credential is stored beside a filter.

`attributeColumns` is an array of at most 16 unique `{"source","key"}` objects, where
`source` is `record`, `resource` or `scope` and `key` is a nonempty string of at most 1,024 UTF-8
bytes. `attributeFilters` is an array of at most 8 objects with exactly `attribute` (the
same shape), `operator` and `value`. `value` is `{"type":"string","string":"…"}`,
`{"type":"int","int":"200"}` with a canonical decimal int64,
`{"type":"double","double":"1.5"}` with finite decimal text, or
`{"type":"bool","bool":true}`. `operator` is `eq`, `neq`, `lt`, `lte`, `gt` or `gte`, and
strings and booleans allow only `eq` and `neq`. No returned attribute value is stored.

Fixed bounds are canonical unsigned decimal strings within uint64 and must satisfy start < end. IDs are nonzero lowercase hexadecimal strings of 32 trace or 16 span characters; a span requires its trace. Service strings, including empty, and nonempty body filters are limited to 1,024 UTF-8 bytes each. Unknown fields, redundant relative/fixed fields, duplicate filter names, unsupported versions and wrong types are rejected rather than ignored.

Files larger than 128 KiB are rejected before reading, and the UTF-8 encoded JSON is checked against that cap too. This bounded version 2 cap accommodates all sixteen filter values even when JSON escaping expands them. Version 1 remains readable with its original fields, no resource filters and a 16 KiB encoded-size limit checked after reading. Version 1 and 2 files carrying newer fields are rejected; older applications reject newer versions instead of silently losing their filters.

## Authority and lifecycle

The file contains no account, installation or session authority, runtime endpoint URL, token, credential or returned record. It cannot grant access. The selected sink must currently be available under the delegated session, and the generated search client/backend recheck authority when Search logs runs. File-read completions are ignored after a newer import, form edit, search, sink change or session unmount. Losing access and reopening the sink does not restore an imported draft. There is no localStorage view persistence.

The format contains filter text supplied by the user. It stores no query response, immutable snapshot/version or replay promise; a later search can return different data and remains bounded by current search limits.

Policy and DOM tests cover exact fixed bounds, relative reevaluation, empty/whitespace service and resource values, explicit null display, all-filter version 2 roundtrips, version 1 compatibility, allowlisted export contents, no download for invalid drafts, no query on import, cancellation, size/malformed/version/field/sink rejection and asynchronous file-read races. These tests validate browser-facing logic with transport fixtures, not browser pixels, a live human OAuth journey or deployed native query execution.
