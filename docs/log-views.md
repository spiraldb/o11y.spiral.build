# Portable log views

Open **Save or load view** in Explore logs. **Export view** downloads a version 2 JSON file (version 3 when it uses OTLP attributes) containing the selected sink ID and the current draft search settings. Invalid draft filters prevent download. **Import view** accepts a file for the currently selected sink, fills its form and clears/cancels previous query results. Review the settings and press **Search logs** to run them. Import never searches automatically or selects a different sink.

Relative windows save the preset duration (15 minutes, one hour, six hours or one day). A later search evaluates that duration against the current time. Fixed windows, including trace/span correlation, save the exact inclusive-start and exclusive-end decimal nanosecond bounds and current trace/span/service filters. Import does not preserve returned-span completeness notes or establish a complete trace. Exact empty service names remain distinct from no service constraint; whitespace remains significant.

## Resource column filters and values

Each resource filter selects a configured native column and an exact string value. All filters must match. An active empty value matches the stored empty string, not null; remove the filter to make it unconstrained. Case and whitespace are preserved. Up to 16 unique column names are allowed, each with a value of at most 1,024 UTF-8 bytes. Every imported filter remains visible and editable, including filters whose column is not in the last search response. Unknown/unconfigured columns are rejected by the service rather than silently ignored.

Column choices come from the last successful log-search response. Editing or importing retires results but retains those choices as editing hints within the current sink/session. They grant no authority and are checked again on Search logs; there is no automatic configuration/schema request. Changing sink/session replaces the editor and its hints.

**Native resource values** in each record show stored strings in quotes and native null as `null`. Empty and whitespace strings remain distinguishable. A missing returned field is labelled separately from null. Null can represent missing/non-string source data, an earlier revision or an unfilled column. It does not prove backfill coverage or the absence of the original resource attribute. A compatible column adopted for future writes can contain older values unrelated to its current mapping. Record details show the original row's exact sink revision; snapshot details identify the selected configuration revision/definitions and immutable native Table/version.

## Inspect the stored OTLP record

Select a log row and open **OTLP** to load its body, attributes, resource, scope and
record metadata. Expand a section to inspect its typed values and schema URLs, or use
**Copy JSON** for the decoded record and context. The details read uses the exact
selected row and snapshot. The search results carry only native fields and row identity.
[Detail API and limits](control-api.md#inspecting-a-logs-otlp-payload)

## Attribute columns and filters

In the OTLP tab, a log record or resource attribute with a value can be added to the
table with **+** and removed with **−**. The **=** control filters to its exact value.
Equality is supported for string, integer and boolean values, and it is typed: the
integer `200` does not match the string `"200"`. Each change runs the search again
immediately and keeps the inspected record open when it is still in the results.
Remove a column with **×** in its header and a filter with its token.

The service reads these values from the stored protobuf payloads. Filters run inside the
scan before the row limit, alongside the native filters. Only the requested attributes
are decoded. When a key repeats, columns and filters use its first occurrence, and the
inspector marks later ones as duplicates without controls. A cell shows `—` when the
record has no such key, and `nested` when its value is an array, key/value list or empty
value; open the OTLP tab to see those. A search allows at most 16 attribute columns and
8 attribute filters, with keys and string values of at most 1,024 UTF-8 bytes. A new
filter on an attribute replaces its earlier filter, since two equalities on one attribute
can never both match. Attribute filters also apply to the volume summary.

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
`source` is `record` or `resource` and `key` is a nonempty string of at most 1,024 UTF-8
bytes. `attributeFilters` is an array of at most 8 objects with exactly `attribute` (the
same shape) and `value`. `value` is `{"type":"string","string":"…"}`,
`{"type":"int","int":"200"}` with a canonical decimal int64, or
`{"type":"bool","bool":true}`. No returned attribute value is stored.

Fixed bounds are canonical unsigned decimal strings within uint64 and must satisfy start < end. IDs are nonzero lowercase hexadecimal strings of 32 trace or 16 span characters; a span requires its trace. Service strings, including empty, and nonempty body filters are limited to 1,024 UTF-8 bytes each. Unknown fields, redundant relative/fixed fields, duplicate filter names, unsupported versions and wrong types are rejected rather than ignored.

Files larger than 128 KiB are rejected before reading, and the UTF-8 encoded JSON is checked against that cap too. This bounded version 2 cap accommodates all sixteen filter values even when JSON escaping expands them. Version 1 remains readable with its original fields, no resource filters and a 16 KiB encoded-size limit checked after reading. Version 1 and 2 files carrying newer fields are rejected; older applications reject newer versions instead of silently losing their filters.

## Authority and lifecycle

The file contains no account, installation or session authority, runtime endpoint URL, token, credential or returned record. It cannot grant access. The selected sink must currently be available under the delegated session, and the generated search client/backend recheck authority when Search logs runs. File-read completions are ignored after a newer import, form edit, search, sink change or session unmount. Losing access and reopening the sink does not restore an imported draft. There is no localStorage view persistence.

The format contains filter text supplied by the user. It stores no query response, immutable snapshot/version or replay promise; a later search can return different data and remains bounded by current search limits.

Policy and DOM tests cover exact fixed bounds, relative reevaluation, empty/whitespace service and resource values, explicit null display, all-filter version 2 roundtrips, version 1 compatibility, allowlisted export contents, no download for invalid drafts, no query on import, cancellation, size/malformed/version/field/sink rejection and asynchronous file-read races. These tests validate browser-facing logic with transport fixtures, not browser pixels, a live human OAuth journey or deployed native query execution.
