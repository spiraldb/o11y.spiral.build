# Trace and span log correlation

A trace-ID lookup offers **Logs for trace** for the same sink. It fills the exact trace filter and a fixed log-time window covering valid returned span intervals, with one minute of padding. It leaves service unconstrained so logs from different services remain visible. A span's **Logs for span** also fills its exact span ID and its resource service name when present. Existing severity, body and row-limit drafts reset to their defaults.

The fixed window is based on returned spans, not an established complete trace. Sampling, missing timing, late spans and bounded/truncated lookup results can leave related logs outside it. Invalid or zero span timestamps do not contribute invented bounds. Padding clips at zero or the supported uint64 limit with a visible notice. If an observed span end is uint64 MAX, navigation is disabled: the log API's uint64 exclusive end cannot include that timestamp. Timestamp arithmetic uses BigInt; exact nanosecond bounds remain available in details.

Log trace and span filters are editable. They accept nonzero hexadecimal IDs of 32 and 16 characters respectively, normalize hexadecimal case, and require a trace ID when a span ID is supplied. Service filters preserve exact whitespace. A present empty span service remains an exact empty-string filter, visibly labelled; **Use all services** removes that constraint. An empty manually edited service field means all services. **Clear correlation and use presets** resets filters and returns to relative windows; press **Search logs** to fetch them.

Clearing or editing correlation retires its retained parent navigation payload without remounting or silently fetching preset logs. Leaving for another sink or sink creation also retires that payload, so returning cannot restore an old trace/span window.

Each navigation and explicit search uses a fresh invocation. Editing log filters cancels and retires the previous result; stale responses cannot populate the edited view. Trace/log exploration does not retry or refetch on focus or reconnection. Queries remain scoped to the original delegated session and selected sink, use the generated application client, and discard retired cache entries. Existing log-to-trace links and the exact span/log tables remain available.

Validation uses pure boundary tests and DOM tests with generated-client transport fixtures, including precision, incomplete lookups, repeated navigation, empty/whitespace services, cancellation and session changes. These tests do not qualify a live platform query or browser pixels.

## Log time

Log searches and the table use the first nonzero time in this order: event, observed, then ingestion time. Each displayed time identifies its source. All three original decimal nanosecond timestamps remain in Record details, including zero for an unknown source timestamp. Records with all three timestamps zero have unknown time and do not match bounded time-window searches.

The [OpenTelemetry logs data model](https://opentelemetry.io/docs/specs/otel/logs/data-model/#field-observedtimestamp) recommends event time followed by observed time when only one timestamp can be used. The additional ingestion-time fallback is an application choice. It does not turn an unknown event time into a known event timestamp. Correlation still derives its window from returned span event intervals; logs whose available time differs significantly can lie outside that window.
