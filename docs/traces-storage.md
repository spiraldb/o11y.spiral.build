# Stable spans storage and bounded reads

The trace adapter in `o11y-storage` provides `traces_schema`, `project_traces`,
`SpiralTracesWriter` and `SpiralTracesSearcher`. It uses a stable customer-owned spans
Table selected by the sink's `Signal::Traces` destination. A sink can also retain its
separate logs destination. The host owns approved target resolution, installation
lifecycle and current platform authorization; no extra index or trace-summary state
is introduced by this baseline.

## Projection and synchronous publication

`traces_schema()` supplies the fixed nullable V1 Arrow schema for creating an empty
stable Table. `project_traces(&Traces, &SinkSnapshot, ingested_at_nanos)` produces one
row per received span, with native binary trace/span/parent IDs, unsigned start/end/
ingest nanoseconds, name, kind, service, nullable status code/message and flags.
Context schema URLs and sink/config/schema/processor revision identities are retained.
A missing, duplicate or non-string `service.name` projects as null without changing
the original Resource. Missing status is distinct from a present empty Status.

Each row also carries the official `Span` protobuf and nullable `Resource` and
`InstrumentationScope` protobufs. These retain known typed attributes, events, links,
trace state, dropped counts, unknown numeric enum values and source metadata through
the official decoder. Every row is self-contained; deleting another row cannot orphan
its context. Absent context is null and present empty context is a non-null empty
protobuf. Original export framing and unknown future protobuf fields are outside this
V1 contract, matching the initial logs projection's scope.

The projection preserves duplicates, invalid source relationships and exact timestamp
values instead of assembling a tree, inferring missing parents or computing a duration.
Intake owns semantic validation policy. Storage neither drops late children nor merges
repeated span IDs. Negative/unknown duration interpretation belongs to the reader;
the unsigned end/start values are never subtracted into an underflowing stored value.

Bounds are 10,000 spans and 16 MiB of input per export. Summed per-row Span/Resource/
Scope encoding sizes and repeated schema URLs are checked before serialization to
reject repeated-context amplification. These are admission/projection bounds, not an
exact process-memory limit. The host also bounds decompression, concurrency and request
execution. Tests use real Arrow arrays and the official protobuf implementation.

`SpiralTracesWriter::new(Project, branch, path, InstallationScope, TableId)` takes
trusted host-resolved inputs and a client with current renewable installation authority.
`publish(&snapshot, &traces)` checks that scope and traces destination match, reopens a
fresh branch/path and verifies the stable Table ID, appends an immutable Table version,
then awaits `Commit::update_table` and Catalog publication. An authenticated empty
export is a successful no-op without network or commit. Only successful publication
permits an intake success response. The host supplies the overall deadline.

The shared opaque storage errors distinguish invalid telemetry, hidden/missing resources,
unavailable dependencies and ambiguous publication. Ambiguous failures and Collector
retries can duplicate spans. This is conventional at-least-once ingestion, with no
broker, publication journal, deduplication or stronger delivery promise. No customer
Table or object path is deleted by this adapter.

## Trace ID lookup and service/time search

A `SpiralTracesSearcher` takes the same target inputs with a Project client carrying the
current delegated **user intersected with installation** authority. The host must verify
that authority and current grants for every request. It must not substitute the writer's
installation credential or a producer token. The library does not authenticate callers,
discover credentials, cache results or initialize an embedded engine/disk cache.

`SearchTracesRequest` contains one `TraceSelection`, maximum spans/response bytes and
an absolute monotonic deadline:

- `TraceId([u8; 16])` selects that exact nonzero binary trace ID, without a service/time
  filter that could accidentally hide another service's or a late span.
- `Window { start_time_unix_nanos, end_time_unix_nanos, service_name }` selects span
  **start** time in the inclusive/exclusive interval `[start, end)`, optionally matching
  one exact case-sensitive service. This is not a duration-overlap query.

Every scan includes a native Sink ID predicate and all selection predicates before a
native `max_spans + 1` limit. Binary trace equality uses public SDK `Expression::new`
and Vortex `eq(col("trace_id"), lit(id.as_slice()))`; the byte slice is a Binary scalar,
not a list or string. Window predicates use native `gt_eq`, `lt` and `eq`. No SQL/parser
or private engine API is used. Actual public Vortex kernels test these predicate semantics.

`SearchTracesResult` identifies the exact immutable Table version and returns stored-order
`SpanRow` values, including official proto/context bytes. Bounds are 1–1000 spans and
4096 bytes–4 MiB of conservative response budget. The estimate reserves metadata/fixed
row space and six bytes per source string/binary byte for JSON escaping/common binary
encodings. Borrowed Arrow values are checked before allocating owned result rows; the
HTTP host must also cap its actual serialized wire response. An oversized matching span
can produce zero rows with `ResponseBytes` truncation; it is never skipped to return
later smaller rows. Native lookahead distinguishes span-limit truncation from an exactly
full exhausted result. Deadline expiry drops the read future/stream and returns an error.

`truncation: None` means matching scan exhaustion at that Table version only. It is not
proof that a trace is complete, no children will arrive later, all parents exist or span
IDs are unique. The adapter performs no tree assembly/deduplication. A UI must preserve
and label duplicate/orphan spans and late data without inventing strict completion.
Stored ordering is not newest-first order or trace-tree order.

Native predicate pushdown is implemented; physical pruning, trace-ID selectivity, speed
and latency are **unmeasured**. This baseline has no derived trace-ID index. The public
scan API exposes no hard scan-byte ceiling; result/deadline bounds must not be described
as scan-cost bounds. The SDK can read a batch before response budgeting, so these bounds
also do not establish exact process-memory or pre-I/O byte limits.

## Qualification

```sh
cargo test -p o11y-storage
cargo clippy -p o11y-storage --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc -p o11y-storage --no-deps
```

Scoped tests cover known Span/event/link/context roundtrips, typed IDs/time/status,
duplicates and missing parents, absent/empty status/context, request/expansion limits,
empty publication, target validation, real public binary/window predicate kernels,
response truncation and invalid lookup/deadline validation. They do not establish live
trace writes/queries, Collector delivery, browser presentation, pruning, performance,
production durability or complete traces. Development uses the repository's pinned
public Spiral SDK source; no cloud resources or GCP deployment are created by these tests.
