# Bounded reference metric evaluation

The configured app can evaluate a single raw OTLP metric through the official Prometheus
3.16.0 evaluator (`prometheus-v0.316.0`). The app owns no second PromQL grammar, rate kernel
or name translator. Native customer Tables remain authoritative; the private Go process has
no TSDB, WAL, credentials, network client or platform callbacks.

Set `O11Y_PROMETHEUS_WORKER` to an absolute executable path on the backend host. In the
provided backend image the executable is `/usr/local/bin/o11y-prometheus`. This is an
optional explicit runtime setting; it has no default. Missing configuration leaves raw
metric exploration available and evaluated requests unavailable. Invalid/relative/missing
configured paths stop startup. Configuring only this variable still requires the ordinary
Application/database runtime settings. The operator owns this trusted executable and its
filesystem integrity; clearing the child's environment is credential hygiene, not an OS sandbox.

## Generated APIs

Both app-owned endpoints use the generated contract/client and the incoming delegated user
credential. Every enabled sink destination must remain visible under user ∩ installation;
missing or denied resources have the same public 404 before feature configuration is exposed.
There is no installation-credential fallback.

| Endpoint | Request | Result |
| --- | --- | --- |
| `POST /api/sinks/{id}/metrics/definition` | Exact raw `metricName` | Complete bounded descriptor metadata, official sorted aliases and source version |
| `POST /api/sinks/{id}/metrics/query/range` | Exact raw `metricName`, PromQL `query`, decimal-string `startTimeUnixMillis`, `endTimeUnixMillis`, `stepMillis` | Typed labels/samples, warnings/infos, engine/mapping and source version |

Range start/end are inclusive nonnegative Unix milliseconds, step is positive, range is at
most seven days and output at most 10,000 steps. Raw OTLP queries continue to use nanoseconds
and exact int64/double distinctions. Evaluation uses Prometheus binary64/ms semantics;
integers beyond binary64 precision can round. Result samples encode binary64 as decimal-string
IEEE bits, including nonfinite values and negative zero. No raw-precision claim is implied.

Optional `serviceName` on definition/range requests selects the exact native resource
`service.name` universe before input limits and in empty-window metadata. This is separate
from PromQL label matching; see [native discovery and selection](metrics-discovery.md).

The definition endpoint uses the official translator's aliases; clients do not guess unit or
`_total`/histogram suffixes. A definition and a later query can observe different immutable
versions; each response names its own exact source. Definition lookup exhausts a separately
bounded metadata scan for that raw name. It is not an indexed or unbounded metric catalog.

## Execution and limits

One long-lived shared host admits at most two evaluations/definition reads globally and one
per installation and sink. Clones share the same gate; changing the sink or user cannot bypass
the installation cap. Saturation immediately returns `Unavailable`, without queueing or
starting a worker. This host gate is separate from API admission and remains held through
source reads and worker cancellation/reaping. Each request has
a maximum 20-second host deadline, including admission, source reads and child work. Range
execution asks the official planner for the source window, including lookback, offsets,
subqueries and `@`; then it opens one immutable Table version with the same delegated SDK
Project. Native sink/name/time predicates run before limits. The reader consumes the complete
matching source or fails. If no points match, complete bounded metadata from the same version
preserves the distinction between a known empty metric and an absent/unsupported definition.

The host lowers input to 20,000 points/metadata rows and 8 MiB encoded input/context. The
worker separately bounds expanded context, converted series/samples, source window, buckets,
query size and output. Scans request 128-row columnar batches. Public SDK batches lack a byte
cap, so these are input/accounting bounds, not hard RSS or storage-scan-byte ceilings.
Mathematical results are complete within these limits or fail with `QueryBudgetExceeded`;
they are never truncated successful answers. Final generated JSON is limited to 4 MiB.

The worker receives only official OTLP protobuf plus explicit CLI options. Stdout/stderr are
bounded; errors expose static typed categories rather than query, credentials, child output or
SDK bodies. Cancellation/deadline kills and asynchronously reaps the child while retaining its
admission permit. Client cancellation does not establish immediate upstream scan cancellation;
request/host deadlines and admission still bound outstanding work. No recurring evaluation,
result cache, disk cache or scheduler is created.

## Supported boundary

The first supported mapping is `otlp-underscore-suffix-v1`: gauges, cumulative sums and
classic explicit cumulative histograms. Every selector must use an exact official name alias
of the one chosen raw metric; other label matchers use the upstream engine. Multi-metric and
name-regex selection, delta, exponential histogram and legacy summary evaluation are explicit
`UnsupportedQuery` responses. All five families remain stored and readable through raw APIs.
Equivalent repeated observations collapse for evaluation; conflicting samples, millisecond
collisions and ambiguous translations are explicit nonretryable `UnsupportedQuery` failures. Delta retries are never blindly added. Normal
warnings/infos are preserved for clients. Raw duplicate observations remain in customer Tables.

[Worker semantics and pinned dependencies](../adapters/prometheus/README.md),
[complete input](metrics-input.md), and [host lifecycle checks](../crates/o11y-query/README.md)
describe exact bounds, tested behavior and remaining conformance. This is a qualified subset,
not unrestricted Prometheus HTTP API/Grafana compatibility, a performance claim or a release gate
waiver. Sustained load, optimized public layouts and broader conformance remain separate work.

## Instant execution prerequisite for rules

The Rust `QueryHost::execute_instant` library method now uses the pinned official worker's
instant evaluator with the same complete immutable input, source identity, admission,
deadline and child cleanup as ranges. It returns a bounded complete vector with exact
millisecond timestamps, Prometheus float strings, full labels and source provenance.
Zero/negative-zero/NaN/infinity samples remain present; empty vectors are successful empty
results, while failed or incomplete input cannot become an empty success. Scalar/string/
matrix instant results are unsupported by this vector path.

There is no instant HTTP endpoint, rule worker or alert state implied by this primitive.
[Task #15](https://github.com/spiraldb/o11y.spiral.build/issues/15) owns durable definitions,
pending/firing/resolved state, health, recording rules, silences and notification delivery.
The existing range API/UI stays unchanged. Four real credentialless CLI tests include three
instant cases and the existing range control; source/protocol tests are separate from a live
SDK/delegated-human instant workflow, which has not been qualified.
