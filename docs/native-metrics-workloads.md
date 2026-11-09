# Native metrics workload baseline

[Platform PR #9831](https://github.com/spiraldb/spiraldb/pull/9831) adds an opt-in
observability metrics suite to Spiral's existing answer-checking benchmark runner. The app
continues to use its clean pinned SDK source; it does not acquire a benchmark-only dependency.
The [protocol](https://github.com/spiraldb/spiraldb/blob/agent/observability-metrics-bench-current/benchmarks-website/OBSERVABILITY.md)
and [sanitized evidence](https://github.com/spiraldb/spiraldb/blob/agent/observability-metrics-evidence/benchmarks-website/observability-metrics-qualification-20261108.json)
retain the exact configuration and per-query statuses/timings.

The measured source is `3eb358fb4f` on platform `effb33017e`, Vortex `7d003295`,
DataFusion 55.2.0 and Rust nightly 2026-10-23. It ran locally on an Apple M5 Max,
18 logical CPUs, 128 GiB memory, with native CPU compilation. The fixture has one million
points: 16 services, 32 names, 90% cumulative integer sums and 10% explicit histograms.
It mirrors the app's 40 nullable native columns and known official protobufs. Generated
Arrow data totals 743,675,000 bytes. Independent arithmetic/selection oracles and complete
answer verification passed before timing. All seven queries on all three lanes passed in
both sequential orders; first records were retained.

These are verified executions followed by three timed iterations per query. Process/OS cache
state was uncontrolled and warm; no cold-cache claim is supported. Preparation and reference
generation were outside timing. The file lanes use the same DataFusion engine. Selected
per-query medians from the two orders, in milliseconds:

| Workload | Plain Vortex | Parquet | Public SDK/native Table |
| --- | --- | --- | --- |
| Full integer count/sum | 1.34–1.39 | 3.25–3.29 | 3.43 |
| Exact name/service/time projection | 1.57–1.61 | 1.44–1.51 | 1.08–1.27 |
| Histogram array projection | 1.72–1.74 | 1.78–1.88 | 7.68–7.74 |
| Grouped integer aggregation | 3.59–3.61 | 7.26–7.29 | 20.45–20.68 |

The SDK lane exercises an additional execution path; it is not an isolated file-format
comparison. Its fixture preparation uses the framework's local Arbor writer, so it qualifies
public SDK reads rather than public ingestion, authorization, hosted ScanDAL or PromQL.
That SDK lane uses the local embedded runtime and a C ABI Arrow array export/import bridge;
it is not the remote public transport used by the hosted app. Its overhead cannot be
attributed to HTTP, Arrow IPC or per-row protobuf decoding in the app.
The fixture uses ingestion/time ordering, highly repeated contexts and one native Arbor
fragment. Results differ by query and do not establish a universal speed advantage. The
embedded SDK path's array/grouping overhead warrants profiling against the direct-Arbor lane
with identical native fixture preparation before attributing it to file encoding.

Default physical configurations also differ. Parquet uses Zstd and 4,096-row groups;
Vortex uses the pinned default conversion. Fixture files occupy 21,588,707 bytes for
Parquet and 42,136,528 for plain Vortex; Arbor payloads total 42,081,160 excluding metadata.
These values do not establish a Vortex compression win or production storage cost.

Separate untimed direct-Arbor diagnostics verified the disjoint empty-window query could
prune its one fragment, three files and one range without payload reads. Nonempty queries
reported zero fragment pruning. Those counters belong to the direct-Arbor adapter, not the
SDK lane. Native projection read fewer object bytes than retained-context projection in
that diagnostic, but it does not prove production scan bytes, hard RSS or customer billing.

The benchmark was forward-ported onto current platform `8a35cf7` in PR #9831, preserving
newer runner/ColdFusion/narrow-drain behavior. All 21 scale-1 answers and scoped validation
passed on that forward port. That qualification head is `4535808`; the earlier scale-10 timings are not
measurements of this newer source. Available ordinary core, website and scripts CI pass at
that head; skipped jobs are not qualification. Future layout/encoding/statistics changes need paired
same-host runs with explicit source/configuration/fixture identities and checked answers.
No paid runner, benchmark label, cloud deployment or automatic publication was used.


## Answer-checked SDK diagnostics

Follow-up platform source `808032f` adds opt-in untimed operator diagnostics to the same
standard runner. It enables the SDK-aware planner's public `EXPLAIN ANALYZE` path, executes
its normal-result input once, and verifies those same rows before recording metrics. Records
identify `public_sdk_embedded`, query/statement and phase; timings stay null. SDK operator
counters remain separate from direct-Arbor object-store counters, which are unavailable for
the SDK adapter. Missing or complex numeric metrics are absent/null, not invented zeros.
Operator elapsed times are not CPU or end-to-end latency measurements.

Sequential scale-1 SDK/direct-Arbor diagnostics passed all 14 answers. The SDK grouped query
reported 90,000 native output rows in 11 batches and 464 result groups; the selected histogram
projection reported 22 rows in two batches. The empty-window case reported zero native output
and one fragment/three files pruned. These qualify actual counter collection from checked
execution, not new scale-10 timings, physical storage costs or hosted-app performance.

Earlier whole-process Samply captures at `4535808` also passed all 14 SDK/direct-Arbor answers
with matching fixture payloads. Sparse query samples, preparation/reference phases and merged
idle weights prevent attributing the array/grouping gap to a particular boundary. Arrow
conversion and aggregation paths appeared in stacks; their presence does not establish a
cause or justify a custom encoding. Per-query diagnostics provide a more focused next test.
