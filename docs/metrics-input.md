# Complete bounded metric input

`PinnedMetricsSource` supplies complete raw observations to an evaluator. It is separate from
`SpiralMetricsSearcher`, whose explicitly truncated result is suitable for exploration and
must never be presented to an evaluator as complete input.

A trusted host supplies the **same delegated-user SDK Project** used for the interactive
request, the branch/path, expected installation/sink/stable Table identity, fresh sink snapshot,
and deadline. `open` checks those identities, resolves the public SDK Table once and retains
its exact immutable version. This consistency binding is not an authorization grant. The reader
neither discovers credentials nor substitutes installation authority, initializes an embedded
engine/cache, performs arithmetic, converts metric families, or deduplicates raw points.

`MetricsInputRequest::from_milliseconds` accepts the engine's inclusive source millisecond
bounds and converts them to an inclusive-start/exclusive-end native nanosecond range. Negative
time lies outside OTLP's unsigned domain. Checked conversion rejects unrepresentable endpoints,
including an exclusive end above `u64::MAX`; it never saturates and silently omits the final
millisecond. A wholly negative range becomes empty, allowing matching descriptor discovery.

`MetricsInputRequest.service_name` optionally restricts input to an exact native resource
`service.name` string (nonempty, at most 1,024 UTF-8 bytes). `None`, including the default from
`from_milliseconds`, preserves the full name/sink universe. This is an explicit application
selection, independent of PromQL label translation: a point attribute can translate to a
`service_name` label without being the resource service. A null native service never matches
a nonempty selection; punctuation and case are literal.

Reads push exact metric-name, sink, optional resource-service and observation/end-time
predicates through the public SDK before an N+1 limit. Success requires exhausting every matching point. The output is an official
`ExportMetricsServiceRequest` reconstructed from each row's official point, descriptor,
Resource and InstrumentationScope protobufs and both schema URLs. All five families, context
presence, numeric types/IEEE bits, exemplars, attributes, annotations and raw duplicates survive.
The reader checks native selection/value fields, family/descriptor consistency and canonical
protobuf/series identities. Every returned native service cell is checked against its decoded
Resource, on filtered and unfiltered reads and before metadata deduplication. This detects
inconsistent returned projections; it does not scan filtered-out rows to audit unrelated data. Unknown future/noncanonical stored protobuf bytes fail closed rather
than being silently discarded. This is known-field reconstruction, not an original-export archive.

When a window has no points, the reader completely scans the same name/sink's historical
**metadata on the same pinned Table**, with the same optional exact service predicate before
its separate bounds. No descriptor from another service is substituted. It omits point payloads from that
projection and emits matching zero-point descriptors with exact descriptor/context duplicates
collapsed. Descriptions and metadata remain distinguishable. It does not stop after the first
matching descriptor. If the name has never been recorded, the export is empty; an evaluator must
handle a missing descriptor explicitly. Storage has no separate descriptor catalog here.

## Limits and costs

The public limits can be lowered. Current hard/default ceilings are:

| Budget | Default | Hard ceiling |
| --- | --- | --- |
| Matching points | 100,000 | 100,000 |
| Accounted encoded input | 16 MiB | 16 MiB |
| Repeated context | 8 MiB | 16 MiB |
| Metadata rows visited | 100,000 | 100,000 |
| Metadata bytes inspected | 16 MiB | 16 MiB |
| One protobuf/context cell | 64 KiB | 64 KiB |
| Cumulative decoded capacity accounting | 128 MiB | 128 MiB |
| Columnar rows per SDK batch | 128 | 256 |

The encoded-input check includes repeated context/identity overhead, and also checks the final
serialized request size. Metadata row/byte budgets count every inspected row before deduplication;
repeated historical copies cannot hide an unbounded metadata search. Decoded accounting includes
nested official message vectors, strings, AnyValue containers and reconstruction wrappers. A
capped cell may decode before its owned capacity is known. Valid larger input returns
`BudgetExceeded`, not truncated success or a claim that the data is corrupt.

These are query-input and work limits, **not a hard RSS or storage-scan-byte bound**. Public
`ScanOptions` exposes `batch_rows` but no corresponding byte limit; an Arrow batch/transport can
allocate before the reader inspects cells. Protobuf accounting does not cover SDK transport,
allocator overhead or all transient buffers. A reusable public byte-bounded scan option belongs
to the platform; this reader does not bypass it with a private engine path or row-at-a-time
production default. Predicates may prune data through Vortex, but no amount of pruning is promised.
Empty-window discovery may examine every historical row for a name and can exceed its budget.

The deadline covers open/read network work and is checked while processing rows. Failure is one
of `Invalid`, `NotFound`, `Unavailable`, `Corrupt`, `BudgetExceeded` or `DeadlineExceeded`, with no
upstream credential-bearing error text. Consumers must return an error instead of evaluating
partial input. The credentialless Prometheus worker's stricter ceilings require the host to lower
these limits to at most 20,000 points/metadata rows and 8 MiB encoded input/metadata bytes; the
worker independently checks its own budgets. No rollup, index or app maintenance scheduler is added.

## Qualification

```sh
cargo test -p o11y-storage --lib
cargo clippy -p o11y-storage --all-targets -- -D warnings
RUSTDOCFLAGS='-D warnings' cargo doc -p o11y-storage --no-deps
```

The source checkpoint `7094328f1659c2f6427a3bf66299188ff0c330d6` passed 39 storage tests,
including ten reader tests, scoped clippy and warning-denied rustdoc. Reader tests cover native
name/sink/time kernels before N+1 limits; all-family point/context/descriptor roundtrip;
exact integer, NaN-payload, infinity and negative-zero preservation; missing/stale values;
empty descriptor discovery/deduplication; corruption/nulls; individual budgets; trusted-binding
mismatches; expired deadlines; and millisecond boundary/overflow handling.

The opt-in [read-only SDK example](../crates/o11y-storage/examples/qualify_metrics_input.rs)
expects an explicitly owned, quiescent 174-row fixture and an expected immutable version:

```sh
cargo run --locked -p o11y-storage --example qualify_metrics_input -- \
  /PRIVATE/FIXTURE/manifest.json /PRIVATE/KEYS/app-private.json \
  /PRIVATE/FIXTURE/metrics-binding.json https://scandal.spiraldb.dev EXPECTED_VERSION_UUID
```

On 2026-11-08 it passed against owned Table `20a1f481-3896-4a2d-998c-6771ec47c067`, exact version
`01a1b9b8-5cdf-7617-bde3-256485d9e358`: 174 rows, 23 metric names and all five families. A separate
public SDK scan supplied the oracle. Every reconstructed point, descriptor, resource, scope and
schema-URL byte record matched in order, including duplicates. The same retained Table version
served the empty-window descriptor fallback. Lower point and metadata limits each produced
`BudgetExceeded`, with no partial successful export. No writes, provisioning or cleanup were
performed by this example. The parent run owner controls fixture/key cleanup.

This live proof used the public SDK's renewable Application-to-installation credential provider
with explicit owned-fixture credentials held only in memory. It qualifies SDK/read mechanics,
**not delegated human OAuth**. Production `open` receives the original delegated-user Project.
The SDK source was `effb33017ee6039e2b0a69528200df81ec61e19d` with Vortex `7d003295`; the remote
ScanDAL build revision was not reported. No Prometheus worker evaluation, HTTP app route, browser,
cloud deployment or performance benchmark is qualified by this reader proof.

The exact-service follow-up adds actual public Vortex-kernel tests with 128 preceding noise
rows and a one-point/metadata-row budget. The selected read succeeds while the unfiltered
read fails its budget; empty-window metadata remains service-scoped. Tests also cover null
and empty services, literal punctuation/case, UTF-8 byte limits, and native/Resource mismatch
on repeated metadata. These are local predicate/reader tests, not a new live SDK or physical
pruning measurement. Service selection retains the existing single immutable Table handle
for both scans; no service-specific Table resolution is added.
