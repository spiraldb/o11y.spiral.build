# Metric series and time-bucketed values

Two routes back the metric explorer. Both read the sink's points Table through the current
delegated user ∩ installation credential, at one immutable Table version, and compute with
ScanDAL aggregate pushdown: ScanDAL returns one row per group, not raw points. Neither uses the
Prometheus evaluator, so neither is limited to its raw-point input bound.

Both take one exact metric name and a nonempty `[startTimeUnixNano, endTimeUnixNano)` window of
at most seven days, an optional exact native `serviceName`, and tag filters. Names, service names
and tag keys are 1 to 1,024 UTF-8 bytes. At most 20 filters with at most 100 values each.

## Tags

Tags other than the native `service_name` column are not stored as columns. Each point row holds
its canonical series key ([metric identity](telemetry-model.md#metric-identity-and-conflicts)),
and `decode_series_identity` in `o11y-telemetry` inverts it into resource attributes, scope,
descriptor and point attributes. A tag is a resource or point attribute; the same key may be
both. Scope attributes are not tags. A tag's value is display text: strings as-is, integers in
decimal, booleans as `true`/`false`, doubles in shortest round-trip form, bytes as lowercase hex,
arrays and maps as compact JSON, and an absent or empty value as the empty string. Distinct
values can share a text (the string `1` and the integer 1); filters compare the text.

A filter keeps series whose tag text is one of its values, or none of them when negated. A
series without the tag, or a filter without values, matches only when negated. Filters combine
with AND.

## Series search

The web UI runs this search in the browser with the user's own credential
([browser reads](delegated-auth.md#browser-reads)).

`POST /api/sinks/{id}/metrics/series/search` groups the window's points by series key in one
aggregate scan, keeping up to 100,000 groups (the SDK's `MAX_GROUPS`). More series fail with
`QueryBudgetExceeded`; the result is never partial. It returns `totalSeries` before tag filters,
`matchedSeries` after them, the distinct descriptors of the matched series, and for every tag key
of the matched series its sorted values, at most 100 per key with `valuesTruncated`.

## Time-bucketed values

`POST /api/sinks/{id}/metrics/timeseries` returns one line per group with sparse buckets.

**Buckets.** Without `intervalNanos` the server picks the smallest of 1m, 2m, 5m, 10m,
15m, 30m, 1h, 2h, 4h, 6h, 12h and 1d giving at most 300 buckets. A requested interval must be at
least 1s and give at most 1,000 buckets. The first bucket starts at the window start rounded
down to a multiple of the interval since the Unix epoch, so refreshes of a moving window keep
the same bucket edges; the response's `startTimeUnixNano` is that aligned start, and bucket `i`
covers `[start + i × interval, + interval)`. The first bucket can include points just before the
requested start.

**Scan.** With tag filters, a series search over the same range and version resolves the
matching keys first. Up to 512 matched keys are pushed into the bucket scan's filter as
equalities while they fit the SDK's expression bounds; otherwise the match set is applied to the
grouped result instead (exact either way,
since the scan groups by series key). No match returns an empty result. The bucket scan reads
`[start − interval, end)` — one extra bucket so counters have a predecessor — groups by
`(series key, bucket)` and aggregates counts, sums, minima and maxima of `value_double` and
`value_int`, and counts, sums and maxima of the distribution `count` and `sum` columns. At most
100,000 groups are kept, so series × (buckets + 1) must fit: at 300 buckets about 330 series.
More fail with `QueryBudgetExceeded`.

**Time aggregation** turns one series' points in a bucket into one value. A point's value is its
double or integer value.

| Aggregation | Gauge, sum | Histogram, exponential histogram, summary |
|---|---|---|
| `avg`, `min`, `max`, `sum`, `count` | of the point values | `avg` is the mean observation (sum ÷ count); `sum` and `count` are the observation sum and count added in the bucket; `min`, `max` unsupported |
| `increase` | monotonic sums only | observation count added in the bucket |
| `rate` | `increase` per second: since the predecessor's bucket when cumulative, over the bucket when delta | the same, for the observation count |

Cumulative series take a bucket's last value as its maximum (ScanDAL has no last-value
aggregate here). The increase is that value less the latest earlier bucket's, or the value
itself after a drop (a reset); a series' first bucket without a predecessor has no increase.
Delta series add their points. Distribution averages skip buckets with no new observations.
Summaries are cumulative. `rate` and `increase` of a gauge, a non-monotonic sum or an unspecified
temporality fail with `UnsupportedQuery`.

Defaults: gauges `avg` in time and `avg` across series; non-monotonic sums `avg` and `sum`;
monotonic sums and distributions `rate` and `sum`. The response echoes the applied pair.

**Space aggregation** groups series by their group-by tag values (at most 10 distinct tags; a
missing tag groups under the empty value) and combines, per bucket, the series that have a value
there with `avg`, `min`, `max` or `sum`. Lines sort by group values. `matchedSeries` and
`seriesCount` count series with points in the output window. Buckets without a value and
non-finite results are absent.

## Not supported

- Percentiles and histogram bucket math: distributions aggregate only their count and sum.
- Series of one name that differ in unit, family, temporality or monotonicity: the request fails
  with `UnsupportedQuery` rather than mixing them. A window with no series of the name is
  `NotFound`, since there is no descriptor to report.
- NaN payloads: NaN poisons ScanDAL's sums and extremes, and non-finite results are dropped.
- An integer sum that overflows `int64` in one bucket yields no value for that bucket.
- Duplicate deliveries are not deduplicated: retried delta points add twice, as in raw search.
