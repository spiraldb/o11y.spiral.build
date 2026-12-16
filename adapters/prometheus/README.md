# Credentialless Prometheus execution worker

This focused Go module embeds the **official** Prometheus parser, OTLP converter and
PromQL evaluator over a bounded in-memory `storage.Queryable`. It opens no TSDB/WAL,
starts no HTTP server, discovers no credentials and calls no Spiral/control-plane service.
The Rust execution host retains authority, resolves and pins the customer Table, supplies
complete input, and attaches immutable source provenance to the result. The control/config
service does not initialize this evaluator. No deployed integration is claimed by this module.

Frozen versions:

- `github.com/prometheus/prometheus v0.316.0`, source commit
  `e2e28adeee2c5883d000fc82aca6008cfbf7e96d` (Prometheus 3.16.0).
- Official name translator `github.com/prometheus/otlptranslator v1.0.0`.
- Official OTLP protobuf `go.opentelemetry.io/proto/otlp v1.11.0` and Collector pdata
  `v1.69.0`. Input is the ordinary uncompressed `ExportMetricsServiceRequest` protobuf.
- Go language minimum 1.26.7, toolchain recommendation pinned to `go1.27.5`; exact
  dependencies and checksums are committed in `go.mod` and `go.sum`.

```sh
cd adapters/prometheus
go build -o /private/run/o11y-prometheus .
go test ./...
go test -race ./...
go vet ./...
go mod verify
```

The official converter imports Prometheus configuration packages, which carry a sizable
transitive Go module graph. Those packages do not cause this worker to instantiate their
network clients, discovery services or credential providers. There is no app fork of the
parser, histogram arithmetic, rate/reset functions or query evaluator.

## CLI protocol V1

One process handles exactly one `plan`, `describe` or `eval` command and exits. Successful stdout contains **one JSON
value and a newline**, with no logging or input/query echo. Failed commands exit 1, leave
stdout empty, and write one static error code to stderr. No upstream error bodies, payloads,
credentials or stack traces are intentionally printed. The host must drain stdout/stderr,
close stdin, cancel/kill and reap its child on cancellation or deadline. No process pool or
cross-request cache is implemented here. Request query strings are CLI arguments; deployment
must restrict process inspection to its trusted execution host. No bearer credential is passed.

Plan uses no stdin:

```sh
/private/run/o11y-prometheus plan \
  --query 'sum(rate(requests_total[5m]))' --time-ms 1700000000000

/private/run/o11y-prometheus plan \
  --query 'temperature_celsius{region=~"west|east"}' \
  --start-ms 1700000000000 --end-ms 1700000300000 --step-ms 30000
```

The versioned **internal CLI** plan object is separate from app HTTP contract types:

```json
{
  "version": 1,
  "engine": "prometheus-v0.316.0",
  "translation": "otlp-underscore-suffix-v1",
  "query_sha256": "3512d97b21551e716cb58af8e0b84e82ab23f1034b0250af75bcda81fb28bfff",
  "kind": "instant",
  "time_ms": 1700000000000,
  "source_min_ms": 1699999700001,
  "source_max_ms": 1700000000000,
  "selectors": [[{"name":"__name__","type":"=","value":"requests_total"}]]
}
```

Range plans have `kind: "range"` and `start_ms`, `end_ms`, `step_ms`; zero-valued time
fields are omitted. Match types are `=`, `!=`, `=~`, `!~`. Selectors and inclusive storage
bounds come from the official prepared `EvalStmt`, `FindMinMaxTime` and `ExtractSelectors`,
including ranges, offsets, subqueries and `@` modifiers. Defaults are five-minute lookback,
60-second unspecified subquery steps, and enabled start-timestamp reset handling. Planning
requires one explicit positive equality on `__name__` in every vector selector; name regex
alone and implicit `info()` selection are outside V1. Additional label matchers use official
Prometheus semantics, including absent labels matching the empty string.

The host must pin one public SDK `Table`/`TableSession` through both metadata and point reads,
check its stable ID against the authenticated Metrics destination, apply native sink/raw-name/time
predicates and read **all** candidates within its bounds. Convert the returned inclusive
millisecond bounds into a conservative native half-open nanosecond window:
`[min_ms * 1_000_000, (max_ms + 1) * 1_000_000)`, safely clamped to the stored timestamp domain.
Do not use a truncated raw-points search result as evaluator input. A candidate/input budget
failure is an error even if only a few points would match later label filters.

Eval consumes official OTLP protobuf on stdin:

```sh
/private/run/o11y-prometheus eval --raw-metric-name requests --complete-input \
  --query 'sum(rate(requests_total[5m]))' --time-ms 1700000000000 \
  < /private/run/complete-metrics.pb
```

Use the **same query, time options and protocol/engine/translation version** as the plan;
compare the query SHA-256 when pairing requests. `--complete-input` is a mandatory host
assertion, not something the worker can prove from protobuf alone. The worker gets no Table
ID or authority; the host owns scope/provenance and must recheck current delegated admission.

All supplied Metric names must equal `--raw-metric-name`. At least one supported descriptor
must be present even for a zero-point window. Repeated identical descriptors across resource/
scope groups are accepted. Descriptors must agree on unit, family, temporality and monotonicity;
description/metadata are annotations. For an empty window, the host may retrieve a matching
empty-point descriptor from the **same immutable source**, with an explicit metadata budget.
No known descriptor means `missing_descriptor`, not a fabricated successful query.

The official translator derives the allowed aliases from that descriptor. Every selector's
exact `__name__` must be one of those aliases; unrelated/multi-name queries fail rather than
silently executing over partial input. Constant/scalar expressions are allowed with a valid
descriptor. Success stdout uses the standard Prometheus shape:
`{"status":"success","data":{"resultType":"vector","result":[...]}}`, including official
value JSON serializers and optional evaluator `warnings`/`infos`. Scalar, vector and matrix
results are preserved. Warnings are result annotations, not logs or input echoes. Output
limits fail the command; they never return an unmarked partial aggregate/matrix.

## Descriptor discovery

`describe` accepts bounded **complete metadata** in official OTLP protobuf, with one or more
matching zero-point Metric descriptors. It shares eval's supported-family, descriptor agreement,
name translation, typed context, byte/descriptor/context and output checks. It performs no
query planning/evaluation and rejects every actual point, including a no-recorded-value point.
No query or time flags are accepted. Missing, ambiguous or unsupported definitions fail with
existing static codes; input/result truncation is never success.

```sh
/private/run/o11y-prometheus describe --raw-metric-name latency --complete-input \
  < /private/run/complete-empty-point-descriptors.pb
```

The versioned internal response for a cumulative explicit histogram is exactly:

```json
{"version":1,"engine":"prometheus-v0.316.0","translation":"otlp-underscore-suffix-v1","raw_metric_name":"latency","unit":"s","family":"histogram","aggregation_temporality":"cumulative","aliases":["latency_seconds_bucket","latency_seconds_count","latency_seconds_sum"]}
```

`raw_metric_name`, `unit`, `family` and sorted `aliases` are always present. A gauge has
`family: "gauge"` and omits temporality/monotonicity. A cumulative sum has `family: "sum"`,
`aggregation_temporality: "cumulative"` and `is_monotonic` as an explicit boolean, including
false. Histograms omit `is_monotonic`. Names come from the same official translator used for
evaluation; UI/host code should use this discovery response instead of duplicating the mapper.
The Rust API/IPC/runtime integration for planning, discovery and evaluation remains pending.

## Mapping and supported scope

The frozen official translation policy is underscore escaping **with unit/type suffixes**,
UTF-8 escaping enabled, scope metadata promoted, all resource attributes promoted, and
`target_info` generation disabled. The worker does not implement a second name translator:
`MetricNamer.Build(TranslatorMetricFromOtelMetric(...))` defines names. Examples:

| Raw descriptor | Allowed selector aliases |
|---|---|
| Gauge `temperature`, unit `Cel` | `temperature_celsius` |
| Cumulative monotonic Sum `requests`, unit `1` | `requests_total` |
| Cumulative non-monotonic Sum `active`, unit `1` | `active` |
| Cumulative explicit Histogram `latency`, unit `s` | `latency_seconds_bucket`, `latency_seconds_count`, `latency_seconds_sum` |

Optional histogram sum means `_sum` may have no samples. Point attributes become labels under
the official converter, resource service identity produces `job`/`instance`, configured
resource promotion and `otel_scope_*` labels retain context. Arrays/maps/typed attribute values
use official string conversion. A conversion warning (including sanitized-label collisions)
fails rather than merging or dropping data. Distinct typed source series that collapse to the
same converted label set also fail. Exponential histograms, legacy summaries and delta sums/
histograms are explicitly unsupported in V1; they remain available in exact raw Spiral storage.
The official converter's exponential zero-threshold/scale boundaries need separate qualification.
There is no delta-to-cumulative processor, rollup or PromQL approximation in this worker.

Raw storage keeps int64, binary64 bits and nanoseconds. Prometheus evaluation uses **float64
and milliseconds**: integers above 2^53 may round, nonfinite values use official strings, and
NaN payloads are not a query-level fidelity guarantee. Distinct source observation nanoseconds
falling in one millisecond fail with `timestamp_collision`. Observation timestamps and non-gauge
start timestamps above signed int64 nanoseconds are unsupported because the pinned converter
casts before dividing. Gauge start timestamps are ignored completely, including `u64::MAX`,
and cleared before conversion. An unflagged
number/sum with Prometheus's reserved stale-NaN payload is rejected rather than silently
becoming a gap; other NaNs and infinities follow the official evaluator.

Before conversion the worker normalizes attribute-map order using official protobuf messages,
then groups by typed resource attributes, scope name/version/attributes/schema URL, descriptor
and point attributes. This is an ephemeral equality fingerprint, not a stored series codec or
catalog. It preserves type distinctions and float bits and rejects duplicate attribute keys or
unresolved profiling string indexes. Resource dropped counts/schema URLs and metric annotations
do not identify a measurement. Scope schema URL participates because the frozen policy makes
it a label. First-seen equivalent context annotations are used only for conversion.

Within a source group, equivalent observations collapse before conversion. Equality ignores
attribute ordering, exemplars and ignored gauge start time; it retains actual non-gauge start
windows and exact typed measurement payloads. Conflicting same-time payloads fail instead of
last-write-wins or blind summation. Out-of-order points are sorted for the official iterators.
Start timestamps are passed through the public iterator API so cumulative resets need not
rely only on decreasing values. Unsupported or inconsistent recorded histogram shapes/counts
fail before conversion; no app arithmetic evaluates histogram quantities.

`NoRecordedValue` is valid with absent/ignored payload. Its timestamp/identity remain checked;
the official converter emits stale NaNs. Classic histogram stale markers fan out to all
bucket/count/sum components generated for that source group, including finite bounds omitted
by a stale point. Such markers are not numeric zeros. Exemplars are retained in raw storage
but intentionally omitted from this query worker's measurement equality/evaluation input.
No metric arithmetic or duplicate reconciliation is written back to Spiral.

## Bounds and failures

Ceilings are fixed; `--timeout` may lower the deadline but cannot exceed 20 seconds.

| Bound | Ceiling |
|---|---:|
| OTLP stdin | 8 MiB |
| Accounted repeated context, identity and point payload | 16 MiB |
| Input points / descriptor records | 20,000 each |
| Source groups / converted series | 1,000 each |
| Converted samples / engine MaxSamples | 100,000 each |
| Encoded result or plan | 4 MiB |
| Query text / attribute key / string or bytes attribute value | 16 KiB / 1 KiB / 4 KiB |
| Attributes per map / value depth | 128 / 64 |
| Explicit histogram bounds or counts per point | 4,096 |
| Range result steps / request duration / source window | 10,000 / 7 days / 31 days |

Returned frames are buffered before stdout, so a failure cannot resemble partial success.
Bounds apply before output copying/conversion where practical; protobuf decoding and JSON
serialization have their own temporary allocations. These are ordinary input/result/deadline
bounds, not a hard process RSS or physical scan-byte guarantee. Host memory/process limits and
hard child termination remain the execution host's responsibility. Cancellation is cooperative
between bounded stages and during official evaluation; a blocked stdin read returns on deadline.

Static stderr codes are `invalid_options`, `invalid_query`, `invalid_input`, `unsupported_metric`,
`unsupported_selector`, `missing_descriptor`, `ambiguous_series`, `conflicting_duplicate`,
`timestamp_collision`, `input_limit`, `output_limit`, `conversion_failed`, `evaluation_failed`,
`deadline_exceeded`, `incomplete_input`, and `internal_error`. No SDK/resource authorization decisions are made
by these codes. The host maps them to its generated API errors and attaches exact source versions.

## Validation and limits of evidence

Tests execute the pinned reference evaluator and converter, covering instant/range/regex and
absent-label semantics, real start-timestamp resets, classic quantiles, stale missing values
and absent-bound histogram fanout, precision, duplicate/conflict policies, converted label
collisions, empty descriptors, malformed/unsupported data, budgets and cancellation. Official
planner golden cases include lookback, offsets, subqueries and `@`. They do not substitute for
Rust IPC/reader authorization tests, live SDK integration or a production deployment.

`govulncheck v1.9.0` found no affected symbols or imported packages on 2026-11-08. It reported
three module-only advisories in unused HTML/OpenPGP packages inherited through the official
module graph: GO-2026-6866, GO-2026-6860 and GO-2026-5932. Those modules were not silently
upgraded away from the frozen upstream dependency selection. Broader dependency/license release
review and platform packaging remain integration-owner work. No performance claim is made.
