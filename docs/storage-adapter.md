# Synchronous logs storage

`o11y-storage` provides public-SDK writers for logs, spans and metric points, plus bounded
native query adapters. Writers open the checked Project branch/Table, prepare an immutable
append version and return success only after Catalog publication succeeds. All writers
adapt to supported nullable schema additions. Logs can project configured resource strings
into native columns; the app control API owns schema changes and retained definitions.
The following sections describe the logs path and shared publication boundaries.

## Authority and target resolution

The host constructs `SpiralLogsWriter` with an already resolved authorized Project,
branch, Table path, stable Table ID and installation scope. These are internal
resolved inputs, not parent IDs accepted from an HTTP request or stored beside the
sink's Table ID. Use public authorized setup/resource reads to establish ownership.
Configure the Project client with renewable installation credentials and a remote
ScanDAL endpoint (`Client::builder().scandal_url(...)`); enable SDK `tables` and
`ring`, not `embedded`. This writer initializes no embedded engine or disk cache.

For every call the host supplies the snapshot from current producer authentication,
after exact audience, producer allowlist, active sink and current installation/grant
checks. Storage is not authentication. `validate_snapshot` checks the installation
and logs destination against the resolved target before I/O. `publish` freshly pins
the branch and reopens the path, then checks that the resolved Table ID still matches.
A rename/rebinding never silently sends telemetry into a different Table. There is
no owner/latest lookup from a bare Table ID implemented here; the host resolves the
operational target and must refresh it when configuration changes.

Resource denials/missing resources map to opaque `NotFound`; transport/dependency
failures map to `Unavailable`. SDK messages, payloads and credentials are not logged
or returned. The host bounds request concurrency and wraps the full publish future
in its deadline; cancellation or timeout must never be reported as success. Conflicts
are retryable availability failures, so concurrent writers cannot silently overwrite
each other's published logs.

## Initial V1 schema

`logs_schema()` supplies the fixed V1 Arrow schema for authorized setup to create an
empty stable Table before a Table ID exists. No fake sink configuration is needed.
Each log is one row. Native Arrow columns support event/observed/ingest nanoseconds,
severity number/text, service name, string body, event name, trace/span IDs and flags.
Timestamps remain unsigned 64-bit nanoseconds, including zero (OTLP unknown time).
No float or JSON conversion rounds large integers. A non-string body has a null
`body_text`. A missing, non-string or duplicate `service.name` has null `service_name`;
the original resource attributes remain available in their official representation.
Both context schema URLs, sink ID/revision and schema/processor UUIDs are retained.

`log_record_proto`, nullable `resource_proto` and nullable `scope_proto` contain the
official per-record `LogRecord`, `Resource` and `InstrumentationScope` protobuf
encodings. They preserve standard typed bodies/attributes, nested arrays/maps, binary
values, dropped counts and metadata through the official decoder. Absent context is
null; present empty context is a non-null empty protobuf. Every row is self-contained:
retaining/deleting another row cannot orphan its metadata. Known floating-point NaN
bits and integer extrema are tested. These columns are not arbitrary JSON.

This deliberately small projection does not make arbitrary attributes directly
searchable. Future typed promotions can use native schema evolution/column appends.
Unknown future protobuf fields, byte-identical source exports and export framing are
outside this V1 contract: prost decoding does not retain unknown fields. No raw export
is stored on a special first row. This scope replaces earlier architectural intent
to retain every export bit for the initial synchronous logs slice.

The adapter accepts at most 10,000 log records and 16 MiB of input. It also checks
summed per-record/context protobuf sizes and schema URL sizes before serialization,
rejecting amplification from a large Resource repeated across many records. These are
admission/projection bounds, not a claim of an exact process memory ceiling. The host
must additionally bound decompression, concurrency, transport and execution time.
An authenticated empty export is a successful no-op with no Table append/commit.

## Delivery and qualification

An intake must await `publish` before replying with OTLP success. It can return a
retryable failure when append, publication or transport fails, letting a stock
Collector retry. `Ambiguous` means publication might already have happened; returning
failure and retrying the request may duplicate records. The adapter does not retry
or rebuild changes inside an ambiguous call. It makes no deduplication, exactly-once,
local durable-queue or stronger no-loss guarantee. Unpublished prepared versions are
left to platform storage/reachability policy; the app does not delete object paths.

Local projection/target tests cover native searchable columns, official typed-value
roundtrips, uint64/int64 extrema, nested/non-string values, absent versus empty
contexts, fixed schemas, target/scope mismatches, record limits and repeated-context
amplification. They do not qualify actual service writes. The next integration step
is a stock Collector → real authenticated intake → real local Spiral stable Table →
independent SDK read, including a second batch and retryable failures.

```sh
cargo test -p o11y-storage
cargo clippy -p o11y-storage --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc -p o11y-storage --no-deps
```

Development uses public SDK source pinned in [`toolchains/spiral-source.json`](../toolchains/spiral-source.json).
Its schema read requests zero rows; a supporting execution host skips split enumeration
and stored-statistics merging.
Older hosts still perform that planning, and cold exact-version metadata loading still
grows with fragmentation. [Platform PR #9834](https://github.com/spiraldb/spiraldb/pull/9834)
contains the reviewed source fix. No runtime rollout, cloud deployment or released-package
qualification is established here. Earlier service proofs retain their exact older source pins.

## Opt-in real service qualification

The `qualify_logs` example writes only to an explicitly provisioned, disposable
`o11y-fixture-*` Project named in a private fixture manifest. It uses the registered
App's private JWK to obtain renewable installation credentials through the public
SDK; it never discovers personal credentials or accepts a static bearer token.
The manifest contains version/run ID, Organization, API/auth URLs, sink ID,
`resources.{project_id,application_id,installation_id}` and `provisioned: true`.
Keep the JWK file and its parent private; never put it in the manifest or repository.

```sh
cargo run -p o11y-storage --example qualify_logs -- \
  /private/path/owned-fixture/manifest.json \
  /private/path/application-private.jwk.json \
  https://scandal.spiraldb.dev
```

The example creates and publishes one empty `logs_qualification` Table binding on
`main`, or reuses that binding within the same owned fixture Project. It appends
two distinctive one-record batches with `SpiralLogsWriter`. A separately constructed
renewable SDK connection reopens the same Table ID and scans at most 100 rows,
checking native body/service/time/severity and official LogRecord/Resource/Scope
protobuf decoding, including an integer above JavaScript's exact integer range.
Each run adds two records. The overall service deadline is 120 seconds; expiry
or failure never establishes that a remote commit did not happen. Errors identify
only the failed stage and never print keys, tokens, payloads or raw SDK errors.
It leaves fixture resources intact for a shared integration run; their owner must
coordinate Project/App/Workload cleanup. Never use this fixture scan as a production
search implementation or run it on an unrelated/customer Project.

This path passed against the authorized Organization's existing development API,
`https://api.spiraldb.dev`, authorization service `https://auth.spiraldb.com`, and
remote ScanDAL `https://scandal.spiraldb.dev` on 2026-11-07 (America/New_York), using
the historically documented SDK source `60ab1a75bc127431fae15b66634251327e83536c`.
This predates the composite aggregate source pin below. The first run created one Table; the final assertion
rerun reused it. This is evidence for real SDK writes/commits and independent reads
on that service pair, not Collector/HTTP intake, performance, failover, ambiguous
response fault injection or production qualification. It performs no GCP deployment.

## Explorer summary pipelines

The Explorer issues one bounded projected search and one composite summary scan. The summary
uses the public `spiral.composite` aggregate over one native projected struct; volume/severity,
service and all configured resource facets share its physical source pass. Adding up to sixteen
resource columns adds independent aggregate state, rather than additional Table scans. There
is no fallback to separate facet scans if the selected service lacks the aggregate.

The common source filter retains sink identity, the effective-clock window, literal body text,
trace/span correlation and typed attribute filters. Each summary child applies its own native
selection mask. In Explorer mode the volume/severity child omits only minimum severity, the
service child omits only service selection, and each resource child omits only its own resource
selection. Other selected facets remain constraints. API callers that do not request
`excludeOwnFacetFilter` retain every selection in every child.

Volume has enough groups for every requested bucket/severity pair (at most 240 × 7). Each string
facet independently tracks at most 1,024 groups, including stored null as a distinct group, lists
ten values by descending count and value tie-break, and folds unlisted values into `otherCount`.
Overflow marks only that facet incomplete; an overflow from one facet never consumes another's
group budget. Counts use checked UInt64 arithmetic. Native aggregation and partial merging
belong to Spiral/Vortex; the app maps their results into observability counts.

Each operation resolves and authorizes an immutable Table version with current delegated user
∩ installation authority. The separate search and summary HTTP requests can resolve different
versions during concurrent ingestion; their returned `versionId` values identify that boundary.
This change does not introduce a shared cross-request snapshot or change stored-order results.
The source pin advances from `5425e63bc12982d96b2d7fa340746e25294f890f` to
`e60f5d185165ec94cdd44ab28c1d67ebb76a0b89`, using the source SDK `0.0.0+dev`
and Vortex `d92f4674b68b0b562e17f93c4cb0c364f0bf4544`. It includes the composite aggregate
and native computed projection support; this does not establish a released SDK or runtime rollout.
Local fixture qualification counts physical source fragments over the exact app-generated
plans; it does not qualify a deployed service or establish latency/capacity claims.

To repeat the local native qualification with the prepared pinned source checkout:

```sh
export CARGO_UNSTABLE_OHM_PROC_MACRO_TRUST=all
export CARGO_UNSTABLE_OHM_NATIVE_TOOL_TRUST=all
O11Y_EXPLORER_PLAN_OUT=/tmp/o11y-explorer-plans.json cargo +ohm test -p o11y-storage export_explorer_pipeline_fixture
cd .upstream/spiraldb
O11Y_EXPLORER_PLAN_IN=/tmp/o11y-explorer-plans.json cargo +ohm test -p spiral-scandal-runtime --lib native_explorer_export_uses_two_physical_passes -- --ignored --nocapture
```

The fixture exports the live app plans for zero, one and sixteen promoted columns. The native
consumer writes one- and two-fragment native Arbor Tables, executes the exact plans against
an immutable version, counts actual physical source passes and compares bucket/severity and
facet values with an independent expected oracle, including null and empty strings. The
2026-11-13 local run observed exactly two source passes for each one-fragment case (zero,
one and sixteen promotions), and four passes for the two-fragment case: one projected search
and one composite aggregate per fragment. Exact child count maps matched the oracle, including
partial-state merging across fragments. These are local native source checks, not hosted
service or production qualification. The fixture files contain synthetic rows and expressions;
they contain no customer data or credentials.

## Bounded delegated log search

`SpiralLogsSearcher` reads the native V1 columns and configured resource-string columns
through one public `Table::scan`.
Construct it with a host-resolved Project/branch/path, installation and stable Table
ID. The Project's client **must use the current delegated user's authority intersected
with the installation**. The host establishes that authority and current grants before
every call; this Rust handle cannot inspect or prove the principal behind an arbitrary
SDK client. Never supply the background writer's installation client or a producer
credential as a fallback. No credentials, anonymous query route, cache or alternate
identity path are supplied by this module.

`SearchLogsRequest` is an internal domain struct, not an HTTP DTO. It requires an exact
unsigned nanosecond interval `[start_time_unix_nanos, end_time_unix_nanos)`, row and
response budgets and an absolute monotonic deadline. The window uses nonzero event time,
otherwise nonzero observed time, otherwise nonzero app ingestion time. Event/observed priority
follows the [OpenTelemetry log model](https://opentelemetry.io/docs/specs/otel/logs/data-model/#field-observedtimestamp);
ingestion fallback is the app's policy. All-zero times are unknown and cannot match a window.
Three guarded native branches implement this priority before result limits: a higher-priority
time outside the window cannot fall back to a lower-priority one inside it. No stored timestamp,
protobuf, schema or response field is rewritten. Optional `service_name` is exact
and case-sensitive: `None` is unconstrained, while `Some("")` matches only present empty
service names, preserving the distinction from null. `minimum_severity` is inclusive
(standard OTLP values 0–24); `body_contains` is a literal case-sensitive substring of string
bodies. Non-string or absent bodies have null `body_text` and do not match a body filter.
Over-1024-byte filters, empty body filters, empty/reversed intervals and invalid budgets
are rejected before I/O. Optional fixed-width binary trace/span IDs are nonzero; a span ID
requires its trace ID. Their native equality predicates run before the same N+1 limit.

`resource_filters` accepts at most sixteen distinct configured native column names and
exact string values of at most 1,024 UTF-8 bytes. Empty and whitespace-only strings remain
literal values; null does not match equality. Pass definitions from the same retained
`NamedSink` as the snapshot using `with_resource_promotions`. Membership is checked only
after the current delegated Table read and stable identity check, so an unknown name cannot
disclose an inaccessible sink. Valid unknown names return 400 only for a visible resource.

All configured native columns are projected, even when no resource filter is set. The scan's
returned schema must contain each as nullable UTF8 before streaming; missing or incompatible
columns return unavailable, including empty scans. There is no additional schema RPC and no
unfiltered fallback. Native resource predicates precede N+1 like the canonical predicates.
Prepared typed Arrow arrays stay borrowed per batch; row JSON strings are copied only after
checked conservative byte accounting includes dynamic names, null markers and escaped values.
The host also reserves the actual serialized definition metadata and checks the complete wire
response against 4 MiB. The 128-row batch setting does not establish a byte-bounded scan or RSS.

The response includes the retained configuration revision and its native-column definitions,
plus the exact Table/version. Each row retains its original admitting `sinkRevision` and a
`resourceValues` map containing every configured column, with explicit nulls. A row's revision
can differ from the response revision. These are stored native values: null does not prove
attribute absence or historical backfill coverage, and adopting a compatible existing column
does not establish how its older values were produced.

The adapter serializes public Vortex `col`, `lit`, `gt_eq`, `lt`, `eq` and `and`
expressions with SDK `Expression::new`. Body filtering uses the public
`Expression::call("spql.str.contains", [field, literal])`, whose documented default is
literal substring matching (`regex=false`). The optional third argument is omitted
for compatibility with deployed services exposing the established two-argument
overload.
Values remain literal expression arguments; there is no SQL or regex parser. The
public Vortex dependency is pinned to the same revision as the public SDK. No query
engine or private SPQL implementation is linked. Unsupported predicates fail through
the SDK; the adapter never falls back to filtering an already-limited result.

Every search freshly pins the delegated Project branch, resolves the path, verifies
its Table ID against the sink and resolved target, and records the exact immutable
Table `VersionId`. A native `sink_id` predicate also restricts rows to the checked snapshot's Sink ID,
including when multiple sinks share one Table. All predicates are in
`ScanOptions.filter`, followed by a native
`max_rows + 1` limit. Returned rows are in **stored order**, not latest-first or global
event-time order. The extra matching row distinguishes an exactly-full complete result
from row truncation. A successful result with `truncation: None` means the matching
scan completed at that Table version; it does not establish event-time completeness,
latest freshness or completeness across other resources.

Bounds are at most 2,000 rows and 4 MiB of conservative response budget. Each row's
budget is checked using borrowed Arrow fields before allocating owned strings/IDs.
The estimate reserves 4096 bytes for result metadata, 1024 fixed bytes per row and six
bytes per UTF-8/ID byte for worst-case JSON escaping or common ID encodings. The HTTP
host must additionally cap its final serialized wire response. `Rows` or
`ResponseBytes` explicitly identifies why matching output was truncated; a single
oversized matching row can produce zero returned rows with `ResponseBytes`. Rows are
never skipped to fit later smaller rows. Protobuf context/body bytes remain in the
Table and are not included in the response; only requested attribute values are decoded.

The full asynchronous read is wrapped by its absolute deadline, with additional
checks while materializing rows. Deadline expiry returns `DomainError::DeadlineExceeded`
and drops the scan future/stream. Missing/denied resources remain opaque `NotFound`;
transient SDK dependencies map to `Unavailable`. These controls bound returned output
and elapsed work; the public scan options expose no hard scan-byte ceiling. Do not
claim one or treat result limits as scan-cost limits. The SDK may fetch a batch before
the result-byte check; these are not exact process-memory or pre-I/O byte guarantees.

Local tests execute actual public Vortex kernels for time/service/severity predicates,
check literal body-filter serialization, and exercise validation, row lookahead,
byte-budget truncation and nullable string bodies using real Arrow batches. They do
not substitute a fake engine or establish live delegated-user/grant qualification.
That remains the next opt-in integration step; no cursor, tail, SQL surface or HTTP
endpoint is implemented by this library.


## OTLP attribute columns and filters

`SearchLogsRequest.attribute_columns` and `attribute_filters` read exact OTLP attribute
keys from `log_record_proto` (`LogRecord.attributes`), `resource_proto`
(`Resource.attributes`) or `scope_proto` (`InstrumentationScope.attributes`). They use the public SPQL functions `spql.proto.decode` and
`spql.proto.get`, passed the `FileDescriptorSet` in `crates/o11y-storage/proto/otlp-logs.fds`
as a literal. `scripts/otlp_descriptor.py` compiles it from the `.proto` files of the locked
`opentelemetry-proto` crate, and `--check` fails when it is out of date.

When columns are requested the scan switches from column selection to a projection. It
keeps the native columns and adds one `spql.proto.decode` per payload column. For each
attribute the decode asks for the matched `key` and the five scalar `AnyValue` arms
through the selector `attributes[key="…"]`. A null key means the key is absent; a key
with no scalar arm means an array, key/value list or empty value. Only the requested
paths are decoded. The selector takes the first element whose key matches, in wire
order, so a repeated key reads its first occurrence even when that has no scalar value.

Each filter is `spql.<op>(spql.proto.get(payload, …, "attributes[key=…].value.<arm>"), literal)`
where `<op>` is `eq`, `neq`, `lt`, `lte`, `gt` or `gte`, with a string, int64, finite
double or bool literal. Strings and booleans allow only `eq` and `neq`. Filters are part of
`ScanOptions.filter` with the native predicates, so they apply before the `max_rows + 1`
limit. Comparisons are typed: a value of another type, an absent key or an absent message
extracts null, and null never matches, including for `neq`. Requests allow at most 16
unique columns and 8 filters, with keys and string literals of at most 1,024 bytes.
Decoded values count toward the response byte budget like
other row fields. `SummarizeLogsRequest` accepts the same filters.

These functions first appear in spiraldb `5425e63`. A query service built before that
rejects scans that use them; searches without attributes are unaffected.

## Real filtered-search qualification

The opt-in `qualify_logs` example also publishes 300 bounded noise/sparse records and
queries the stable Table through the public SDK. A match after more than 300 earlier
rows is returned with a one-row limit; service, severity, exact time and sink predicates
remain in the native scan. A `.*` body search returns no rows, proving literal matching,
and a broader one-row search reports row truncation. Independent reads select each run's
unique markers before their bound, so retained earlier test rows do not break reruns.

This passed against the development service using renewable installation credentials.
It qualifies remote predicate execution, not human delegated-user authority. The deployed
host accepted the documented two-argument literal substring overload; the optional third
argument available in the pinned source was rejected by that deployed host. No client-side
residual scan or regex substitution was introduced. The temporary Project/identities were
removed and generated private keys destroyed after testing; this is not a physical-GC claim.

## Raw metrics points

`metrics_schema()` defines one stable customer-owned points Table across metric names,
series and all five official point families. `SpiralMetricsWriter` uses the same
host-resolved, installation-scoped append → head commit update → publish boundary as
logs and spans. It rechecks the authenticated immutable Metrics destination against
the resolved stable Table ID before every write. An authenticated empty export is a
successful no-op. The host still owns current admission, renewable credentials,
concurrency and the complete request deadline. An ambiguous publish can duplicate points.

Native columns include name, unit, description, service, family, start/observation/ingest
nanoseconds, flags, temporality, monotonicity, distinct nullable `value_int: Int64` and
`value_double: Float64`, and nullable `count: UInt64` / sum / min / max. Explicit histograms
have `List<UInt64>` counts and `List<Float64>` bounds. Exponential histograms have Int32
scale/offsets, UInt64 zero count, Float64 zero threshold and separate positive/negative
count lists. Summaries retain ordered Float64 quantile/value lists. A null list belongs
to a different family or absent exponential side; an empty present list remains distinct.
These are ordinary Arrow columns accepted by the public SDK's write-input API. Tests
round-trip the projection through the pinned public Vortex Arrow conversion, preserving nullable
list parents, empty lists, UInt64 counts, quantile order and nonfinite numeric payload bits. Native lists enable
later columnar evaluation/compression, but do not imply top-level scalar zone statistics
or qualified physical pruning for their children.

Each row also contains versioned canonical `series_identity` / `descriptor_identity` bytes,
the exact known official point protobuf, an official Metric descriptor with an empty point
list, nullable Resource/InstrumentationScope protobufs and both schema URLs. This preserves
known typed attributes, exemplars, buckets and summary quantiles without JSON coercion or
converting large integers into doubles. Gauge/sum rows share the NumberDataPoint message;
the family column disambiguates them. Unknown future protobuf fields and original export
framing are outside this projection. No Table is created per name, series or day; physical
layout and future reusable Vortex encodings/statistics remain platform concerns.

Projection accepts at most 10,000 points, 16 MiB received protobuf and 16 MiB accounted
projection payload, including repeated descriptors, contexts, identity bytes and native
list children. Accounting happens before Arrow/protobuf output allocation. Invalid/missing
families, unspecified/unknown temporality, missing numeric/exemplar values in recorded points,
missing observation times, reversed non-gauge intervals, ambiguous attribute identities, inconsistent
recorded histogram shapes/counts,
overflowing counts and invalid summary quantiles fail closed with an opaque error. Nonfinite
numeric payloads, exact float bits, unknown/reserved point flag bits, negative exponential
scales, and out-of-order or duplicate deliveries remain preserved. Hosts must represent
nonfinite doubles and int64 explicitly in any future wire contract, without coercing them.

`SpiralMetricsSearcher` requires the same delegated USER ∩ installation Project client as
other interactive search adapters. Native sink, name or canonical series key, optional exact
service, and observation-time `[start,end)` predicates precede the `max_points + 1` scan
limit. A name selects all matching series and families; it does not reconcile descriptor
conflicts. Results carry exact Table/version identity, source stored order and explicit point
or response-byte truncation. Limits are 1–1000 points, 4 KiB–4 MiB conservative response
budget, a caller deadline, 1024-byte name/service selectors, and a 64 KiB series selector.
The HTTP host must also bound its actual serialized wire size. Initial domain results expose
native common scalar fields and official point/context/descriptor bytes; distribution lists
remain available as Table columns and through the official point decoder. There is no latest-first,
complete-stream, hard scan-byte, global-cardinality, or speed claim.

These APIs store and select **raw points**, not evaluated metrics. Before any future delta,
histogram or summary accumulation, query semantics must resolve duplicate and conflicting
points, temporality, resets, stale/no-recorded values and source intervals. Blindly adding
retried deltas/counts or averaging percentiles is incorrect. This raw-point adapter does not evaluate PromQL, maintain rollups, build a series catalog/index,
write derived sketches or keep a publication journal. It makes no exactly-once guarantee.
The separate [complete-input reader](metrics-input.md) and
[reference evaluator worker](../adapters/prometheus/README.md) now compose the
[bounded generated evaluation APIs](metrics-evaluation.md), with complete input and explicit
unsupported/budget errors. Delta/exponential-histogram/summary evaluation, exemplar navigation,
rollups and measured global cardinality/layout optimizations remain later work. Official-fixture/Arrow/public-expression tests are complemented
by the [real SDK storage proof](metrics-storage-qualification.md) and
[stock Collector/runtime proof](metrics-runtime-qualification.md). These qualify scoped raw
writes/reads; they do not qualify metric evaluation or performance.

The official [no-recorded-value rule](https://opentelemetry.io/docs/specs/otel/metrics/data-model/#no-recorded-value)
marks a valid stale/missing point: its payload is retained but not validated as a recorded
measurement. Both native numeric values may therefore be null. Attributes, observation time,
non-gauge windows, descriptor validity and budgets are still checked. The pinned Gauge proto
explicitly ignores start time, so a gauge start later than its observation is preserved rather
than rejected. Raw search exposes flags and never turns a stale marker into a zero or performs
series evaluation; chart/evaluator hosts must treat it as missing data and apply staleness semantics.

Idle summary quantile values may be NaN: the
[OpenMetrics summary rule](https://github.com/prometheus/OpenMetrics/blob/v1.0.0/specification/OpenMetrics.md#summary)
requires that representation when no recent events exist. Their native Float64 list children
and official protobuf retain the bits; they are not converted into a missing/stale point.
Quantile ranks still require ordered values in [0,1], and negative quantile values are rejected.

The [configured metric evaluation APIs](metrics-evaluation.md) now compose the complete
reader with the official worker and delegated user client. Their 20,000-point/8-MiB input
bounds fail rather than approximating mathematical results.

## Appending after nullable schema additions

All three synchronous writers resolve `Table::schema()` on the exact immutable Table handle
opened for that append. Every canonical V1 field must retain its name, native type,
nullability and field metadata. Fields may be reordered. Additional nullable fields receive
typed all-null arrays; canonical arrays and known protobuf payloads are reused without casts.
The resulting batch uses the destination's field order and schema metadata. A null supplied
for an additional field is an unfilled value, not evidence that an enrichment ran.

Schema adaptation accepts ordinary numeric/Boolean/null, binary/UTF8, list and struct types.
Fixed-size lists, dictionaries, unions, maps, extensions and other unsupported layouts fail
safely. Validation permits at most 256 field nodes, eight nested levels and 64 KiB of field
names/schema metadata, with a checked conservative 16 MiB bound on additional null buffers.
Missing or changed canonical fields, nonnullable additions, duplicate names and exceeded
bounds return the opaque temporary storage/configuration failure. Schema authorization
failures retain the concealed not-found mapping. A schema lookup failure never falls back to
writing the old schema. Schema lookup, append and publication remain under the host's existing
request deadline, with normal concurrent-publication conflict behavior.

Authenticated zero-row exports keep their existing successful no-I/O behavior: they do not
validate the current destination schema. Nonempty exports fetch and validate it before any
append. Native Arrow tests and generated public-service HTTP fixtures cover all three writers,
exact-version schema lookup, ordering, null filling, failure/denial handling and write counts.
This is local schema-aware append qualification, not remote schema-evolution qualification.
Historical promotion backfills, additional-Table aligned enrichment and Table-policy
integration remain separate work; this adapter neither alters schemas nor rewrites raw files.

## Configured resource-string log columns

`ResourceStringPromotion` definitions belong to the retained immutable `NamedSink` revision.
The host must pass `log_resource_columns` from the same retained revision as the checked
snapshot into `SpiralLogsWriter::with_resource_promotions`. The writer verifies its
content-stable processor UUID and requires each configured destination field to exist as
nullable Utf8 on the exact opened Table version. It does not create fields or consult field
metadata. Arbitrary Arrow metadata is not retained by the pinned Table storage schema.

At most 16 definitions map unique exact resource attribute keys to unique names matching
`attr_[a-z][a-z0-9_]*` (at most 64 UTF-8 bytes). Keys are nonempty, at most 1024 UTF-8 bytes,
and never trimmed or case-folded. Missing resources/keys, absent values and non-string values
produce null; present empty strings stay empty. Dictionary-indexed keys/values are not
resolved by this projection. Duplicate occurrences of a selected textual key reject the
batch rather than selecting the first or last value. This follows the OTLP requirement for
unique exported attribute keys; the SDK SetAttribute overwrite recommendation does not
specify a receiver-side duplicate policy. See the
[OTel attribute collection contract](https://opentelemetry.io/docs/specs/otel/common/#attribute-collections).
Unconfigured additive fields remain null and original known protobufs/canonical arrays
remain intact.

Extraction borrows each Resource's selected strings once, then fills native Arrow buffers in
resource/scope/record order. Checked sizing limits promoted value/offset/validity buffers to
16 MiB before allocation; the existing record, context and target-schema bounds still apply.
There is no coercion or bulk protobuf decode/row-object path. Promotion definitions are hashed
in sorted order with domain-separated, length-prefixed SHA-256 into RFC UUIDv8 processor IDs;
the empty set retains the initial logs processor UUID. This qualifies synchronous processing
under a checked revision, not frozen asynchronous routing or a configuration backfill.

`resource_string_column`, `validate_log_resource_columns` and `project_logs_for_schema` expose
field construction, bounded target validation and standalone projection for authorized hosts.
They confer no grants. Native Arrow and generated public SDK fixtures qualify this local
projection/writer behavior; remote schema changes, historical backfill, aligned additional-Table
enrichment and Table-policy integration remain separately gated.
