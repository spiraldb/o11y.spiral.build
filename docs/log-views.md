# Portable log views

Open **Save or load view** in Explore logs. **Export view** downloads a JSON file containing the selected sink ID and the current draft search settings. Invalid draft filters prevent download. **Import view** accepts a file for the currently selected sink, fills its form and clears/cancels previous query results. Review the settings and press **Search logs** to run them. Import never searches automatically or selects a different sink.

Relative windows save the preset duration (15 minutes, one hour, six hours or one day). A later search evaluates that duration against the current time. Fixed windows, including trace/span correlation, save the exact inclusive-start and exclusive-end decimal nanosecond bounds and current trace/span/service filters. Import does not preserve returned-span completeness notes or establish a complete trace. Exact empty service names remain distinct from no service constraint; whitespace remains significant.

The file contains no account, installation or session authority, runtime endpoint URL, token, credential or returned record. It cannot grant access. The selected sink must currently be available under the delegated session, and the generated search client/backend recheck authority when Search logs runs. File-read completions are ignored after a newer import, form edit, search, sink change or session unmount. Losing access and reopening the sink does not restore an imported draft. There is no localStorage view persistence.

## Version 1 format

The UI owns this local file format; it is not an application API contract. Its top-level fields are exactly:

- `schemaVersion`: integer `1`.
- `sinkId`: a nonzero lowercase UUID matching the selected sink.
- `filters`: required integer `minimumSeverity` (0, 1, 5, 9, 13, 17 or 21) and `limit` (1–1,000); optional `serviceName`, `bodyContains`, `traceId` and `spanId`.
- `time`: either `{"kind":"relative","minutes":60}` using a supported preset, or `{"kind":"fixed","startTimeUnixNano":"0","endTimeUnixNano":"1"}`.

Fixed bounds are canonical unsigned decimal strings within uint64 and must satisfy start < end. IDs are nonzero lowercase hexadecimal strings of 32 trace or 16 span characters; a span requires its trace. Service strings, including empty, and nonempty body filters are limited to 1,024 UTF-8 bytes each. Unknown fields, redundant relative/fixed fields, unsupported versions and wrong types are rejected rather than ignored. Imports are limited to 16 KiB before reading and after UTF-8 encoding; an oversized file is not read.

The format contains filter text supplied by the user. It stores no query response, immutable snapshot/version or replay promise; a later search can return different data and remains bounded by current search limits.

Policy and DOM tests cover exact fixed bounds, relative reevaluation, empty/whitespace service, allowlisted export contents, no download for invalid drafts, no query on import, cancellation, size/malformed/version/field/sink rejection and asynchronous file-read races. These tests validate browser-facing logic with transport fixtures, not browser pixels or a live human OAuth journey.
