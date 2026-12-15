# Trace lookup waterfall

The workspace shows Traces only for sinks with a configured spans Table. Other sinks
redirect trace links to Logs. The API still supports enabling traces for qualification.

A trace-ID lookup shows a bounded waterfall beside the original stored-order span table.
Service/time searches keep their table-only view. The diagram uses only the current lookup
response and its immutable Table version; paging never issues another request. A new lookup
snapshot resets the diagram page. It does not promise a complete trace, newest-first order,
critical path, exclusive time or a sum of overlapping durations.

Every returned row remains distinct, including identical or conflicting duplicate span IDs.
An unambiguous parent in the same trace can establish a display grouping. Missing parents,
multiple matching parent IDs, invalid identifiers, cycles and descendants of cycles are
labeled and detached rather than presented as a valid full tree. Peer groups keep source row
order; the original table always keeps source stored order. Late arrivals, sampling and API
span/response-byte truncation can leave gaps. Explicit truncation remains visible in both views.

Preparation examines at most 1,000 rows with iterative parent/cycle/depth passes. An unexpected
larger response gets an explicit diagram limit notice. Indentation stops at depth 32 with a
visible marker; the rows remain present. The diagram displays 100 rows per page in a scrollable
region. These are client display bounds, not a new server cursor or a physical scan guarantee.

Absolute uint64 timestamps, durations and extent arithmetic use BigInt. Negative, nondecimal,
out-of-range or zero timestamps and end-before-start intervals cannot be positioned and are
counted/labeled. An end equal to a nonzero start is a valid zero-duration observation. Only
relative fixed-point coordinates from 0 to 1,000,000 convert to Number, so even the full uint64
nanosecond range has finite geometry. Positions are quantized; tiny and zero-duration intervals
use disclosed minimum-size markers. Exact start/end nanoseconds remain in span details and
SVG labels, including a one-nanosecond duration near uint64 max. The positioned extent is not
an assertion of total trace duration. Clock skew or child spans outside parent intervals are
not repaired or clamped into their parent.

The public `@spiraldb/react` 0.1.3 EventTrack/TimelineView primitives support canvas intervals
within a Surface timeline, but have no trace identity/tree primitive. Rendering an individual
track per returned span would add up to 1,000 canvas surfaces and Arrow tables. This view uses
one bounded native SVG plus public Button/Callout controls and existing theme tokens. Its
accessible image description points to the exact-value HTML table; each diagram row also has
text labels and an exact-value title. Error status is marked in color and retained as text.

Semantic/DOM tests cover extreme timestamps, one-nanosecond intervals, duplicate IDs, orphans,
ambiguous parents, self/long cycles, depth/row bounds, invalid/zero timing, truncation, paging
without network reads and table-only time-window searches. Typecheck and production bundling
validate the actual module. Browser/CUA is unavailable: no browser CLI/headless substitute or
screenshot/pixel qualification is claimed. Existing delegated request/session behavior remains
in force; this view adds no background queries, credentials or authorization fallback.
