# Spiral platform integration

The application implementation is owned by
[Epic #1](https://github.com/spiraldb/o11y.spiral.build/issues/1).
The old [prototype epic](https://github.com/spiraldb/spiraldb/issues/9790) is superseded.
This page identifies reusable platform ownership; current status and acceptance belong to the
linked native issues, not a duplicate roadmap in this repository.

## Existing capability and qualification

Schema evolution and cheap column appends were delivered through
[#8673](https://github.com/spiraldb/spiraldb/issues/8673). Integrate the public SDK's schema
changes and column-write/attachment paths; do not reinvent them. Installed-SDK qualification
is owned by [#9528](https://github.com/spiraldb/spiraldb/issues/9528).

Installation grants, delegated authorization, app-audience Workload tokens and SDK verification
provide the identity foundation. Source merges, released packages and deployed services are
different facts; the app's integration tests must verify its selected SDK/server pair.

Manual resource maintenance exists. The target is Table-owned policies; at planning time,
[PR #9788](https://github.com/spiraldb/spiraldb/pull/9788) is draft/open under
[#8621](https://github.com/spiraldb/spiraldb/issues/8621) and
[#9524](https://github.com/spiraldb/spiraldb/issues/9524). Do not substitute an app maintenance
scheduler or claim the draft contract is deployed.

## Platform owners

| Capability | Existing issue ownership |
| --- | --- |
| Installation-associated configuration | [#9825](https://github.com/spiraldb/spiraldb/issues/9825) |
| Guided privileged Project/Workload setup | [#9826](https://github.com/spiraldb/spiraldb/issues/9826) |
| Public Table layout and write ordering | [#9780](https://github.com/spiraldb/spiraldb/issues/9780) |
| App-proposed Table ingest Automations (Actions) | [#11661](https://github.com/spiraldb/spiraldb/pull/11661) |
| Durable ingestion/publication | [#8637](https://github.com/spiraldb/spiraldb/issues/8637), [#8638](https://github.com/spiraldb/spiraldb/issues/8638), [#9718](https://github.com/spiraldb/spiraldb/issues/9718), [#9719](https://github.com/spiraldb/spiraldb/issues/9719) |
| Safe physical reclamation | [#9547](https://github.com/spiraldb/spiraldb/issues/9547), [#9720](https://github.com/spiraldb/spiraldb/issues/9720), [#9721](https://github.com/spiraldb/spiraldb/issues/9721) |
| Additional-Table enrichment contract/lifecycle/maintenance | [#8739](https://github.com/spiraldb/spiraldb/issues/8739), [#9531](https://github.com/spiraldb/spiraldb/issues/9531), [#8740](https://github.com/spiraldb/spiraldb/issues/8740), [#8741](https://github.com/spiraldb/spiraldb/issues/8741) |
| Durable authenticated usage | [#9525](https://github.com/spiraldb/spiraldb/issues/9525), [#9534](https://github.com/spiraldb/spiraldb/issues/9534), [#9535](https://github.com/spiraldb/spiraldb/issues/9535) |
| External contract compiler/server transport packaging | [#9828](https://github.com/spiraldb/spiraldb/issues/9828) |
| Native evaluation nullability correctness | [#9827](https://github.com/spiraldb/spiraldb/issues/9827) |

The user's latest direction makes enrichments additional-Table-backed aligned column appends.
Older private-Enrichment APIs are not automatically the final public representation.
The app integration task [#14](https://github.com/spiraldb/o11y.spiral.build/issues/14) qualifies
coverage, row identity, old snapshots and maintenance without rewriting raw telemetry.

## Schema, backfill and policy boundaries

At the pinned `effb33017e`, the public Rust SDK's
[`Table::alter_schema`](https://github.com/spiraldb/spiraldb/blob/effb33017ee6039e2b0a69528200df81ec61e19d/lang/rust/spiral-sdk/src/table_edit.rs)
and [column writers](https://github.com/spiraldb/spiraldb/blob/effb33017ee6039e2b0a69528200df81ec61e19d/lang/rust/spiral-sdk/src/column_write.rs)
can create schema successors and attach or patch additional column data. Unwritten old
fragments read null for nullable additions; new incoming batches must still match the exact
destination dtype. Nullable schema evolution does not automatically adapt a fixed input batch.
Backfill streams Arrow values and writes additional files; avoiding a raw-column rewrite does
not mean zero I/O. Ordinary commits publish the successor, with conflicts qualified separately.

Eligible added native scalar columns receive Arbor's default statistics policies. Native lists
retain columnar types but do not automatically receive scalar pruning. No custom aggregate or
private metadata reader is needed to obtain ordinary nullable column behavior.

The pinned public scan options do not expose exact-version additional-Table aligned
composition and its coverage/freshness states. The older Enrichment API is not a substitute
for that representation decision. Table-owned maintenance policy read/set and Project defaults
were audited on draft PR #9788 head `55adb02`; they are absent from this pin and cached develop
`8a35cf7`. Do not call the pin's first-party Tasks maintenance path from this app. These source
facts establish integration boundaries, not a deployed schema/backfill/policy qualification.

Arbitrary Arrow field metadata is not a durable configuration surface at this pin. AddColumn
converts a field into native Vortex DType, whose ordinary struct fields retain name/type/
nullability rather than arbitrary metadata; public schemas are reconstructed from that dtype.
Promotion mappings therefore live once in retained app revisions. Native Table columns remain
the typed data destination. This source boundary is distinct from codec/compressor or
aggregate-statistics extension support.

## Vortex extension boundaries

The 2026-11-08 source audit uses Spiral `effb33017e` and Vortex `7d003295`, as pinned by
this app. These findings describe source/public interfaces, not a deployed-service revision
or a measured performance result.

| Mechanism | Existing source boundary | App consequence |
| --- | --- | --- |
| Ordered Arrow input | Public Rust SDK `WriteInput` and `WriteProperties.ordering` attach validated per-stream ordering | A candidate for bounded sorted batches; not global order across streams/fragments. Deployed ordering qualification is separate. |
| Persistent sort/partition layout | Arbor transactions have setters; public Table setters remain a gap under [#9780](https://github.com/spiraldb/spiraldb/issues/9780) | Do not edit manifests or use private transaction APIs from the app. |
| Encoding/compressor/layout strategies | Vortex file strategies and compressor plugins support platform choices | Public Table codec/layout selection is not currently an app option. Measure existing strategies before requesting new controls. |
| Zone/footer aggregate statistics | Vortex supports mergeable aggregate partials; Arbor currently consumes trusted built-in typed scalar statistics | Arbitrary opaque histogram/sketch partials are not app-ready metadata acceleration. Reusable registration, compatibility and evaluation belong in the platform. |

The SDK boundary is in
[`arrow_input.rs`](https://github.com/spiraldb/spiraldb/blob/effb33017ee6039e2b0a69528200df81ec61e19d/lang/rust/spiral-sdk/src/arrow_input.rs).
Arbor's [pruning reader](https://github.com/spiraldb/spiraldb/blob/effb33017ee6039e2b0a69528200df81ec61e19d/arbor/arbor-table/src/scan_pruning.rs)
returns absent for unsupported statistic representations instead of treating them as a negative
match. Its default scalar statistics include minimum, maximum, null and NaN counts; string and
floating-point bounds have conservative applicability rules.

Vortex FSST also has a
[compressed-code LIKE kernel](https://github.com/vortex-data/vortex/blob/7d003295d19d3ba14cbf22e3cc556f656851c2a4/encodings/fsst/src/compute/like.rs)
for eligible constant, case-sensitive patterns. The app's literal body predicate is a useful
experiment for that capability before building a separate text index. A successful body filter
does not establish which encoding or kernel a deployed query used.

The metrics storage slice in development exposes typed numeric values and distribution arrays
alongside official OTLP protobufs. Lists can benefit from columnar encoding but do not automatically gain scalar pruning
statistics. Preserve unsigned OTLP nanoseconds; an existing signed temporal partition transform
must not silently reinterpret them.

Performance qualification belongs to [Task #20](https://github.com/spiraldb/o11y.spiral.build/issues/20).
Use the platform's `benchmarks-website/README.md` procedure and `scripts/run-local.sh` for one
suite/lane, with answer verification, same-machine back-to-back runs and scale 10 or larger for
per-query claims. Existing same-engine Parquet/Vortex lanes provide a format control; Arbor/SDK
lanes compare platform changes against themselves. An observability suite and work counters
must be defined before claiming the reported 10x advantage. No benchmark was run by this audit.

## Temporary adapters and release boundary

PostgreSQL is the initial app configuration store; browser sessions use the public SDK. Publication-state machinery is optional
for later asynchronous ingestion, not a prerequisite for synchronous publish-before-ack. The standard
collection path remains OTel SDKs and the stock Collector, including its persistent export queue.
The NATS JetStream harness qualifies an optional backend-buffer candidate; no broker-specific
app adapter is selected. Prefer managed Spiral ingestion for durable backend acceptance when
available. Until then, acknowledgments require qualified Spiral publication or qualified backend
append. Collection retry queues and regional durable acceptance have different failure models.

Local Cargo/uv paths are authorized during development. Pin the selected source and record
actual tested versions. Generic contract tooling and Axum transport must become independently
consumable before claiming a standalone released app. Linux images require explicit Linux
source/artifact inputs, not a host symlink or macOS wheel.

No GCP deployment before Monday, 2026-11-09, and renewed login. Local Orb tests and bounded
Spiral Organization fixtures are authorized. Do not infer production durability, pricing or
physical-retention convergence from local query success.

The first answer-checked native metrics workload is now in
[platform PR #9831](https://github.com/spiraldb/spiraldb/pull/9831). It adds no app dependency
or source-pin change. [Local baseline evidence](docs/native-metrics-workloads.md) separates
same-engine Vortex/Parquet files, public SDK/native reads and untimed direct-Arbor diagnostics.
Results are workload-specific; SDK array/grouping overhead and default physical layout deserve
measurement before custom codecs/statistics or broad Vortex speed/compression claims.

## Exact schema reads

[Task #9156](https://github.com/spiraldb/spiraldb/issues/9156) and
[draft PR #9834](https://github.com/spiraldb/spiraldb/pull/9834) own the generic zero-limit
schema fix in the current source pin `60ab1a75bc127431fae15b66634251327e83536c`.
The SDK requests zero rows; a supporting runtime returns the validated schema before
fragment enumeration/statistics, avoiding the schema-read 16,384-split ceiling. Existing
exact-version resolution, authority and expression validation remain required. Cold metadata
loading still grows with fragmentation. Updating the SDK alone does not accelerate an older
host; runtime rollout remains a deployment gate. The earlier source links above retain the
revision at which those capability audits were made. No GCP deployment is implied.
