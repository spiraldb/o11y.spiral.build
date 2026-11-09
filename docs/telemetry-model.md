# Telemetry representation

`o11y-telemetry` supplies protocol decoding, borrowed typed views and metric identity
for Task #3. It does not create Tables, publish data, enforce intake policy or execute
queries. One installation can route multiple sinks; these types contain no operator,
Project, installation or Table IDs. The sink/configuration envelope supplies that
ownership boundary. An identical series key in different sinks is not shared authority.

## Protocol source and losslessness

The crate pins the official `opentelemetry-proto` 0.32.0 generated messages with
`gen-tonic`, `logs`, `metrics` and `trace`; `prost` 0.14 supplies protobuf
decoding. No app-owned OTLP wire structs or JSON string substitutions are involved.
The generated oneofs are the typed signal schemas. Logs and spans have borrowed
record iterators; metrics retain the separate Gauge, Sum, Histogram,
ExponentialHistogram and legacy Summary families under their source descriptor.

`Request<T>` retains immutable exact input bytes beside the generated message. This
preserves unknown fields, wire ordering, duplicate occurrences and noncanonical wire
encodings for unchanged payload replay. Prost decode/re-encode drops unknown fields
and can canonicalize the wire: it is not a byte-exact archive. Known float fields retain
IEEE binary64 values, including nonfinite values; identity uses the exact float bits.
No float arithmetic or JSON conversion occurs. AnyValue preserves strings versus
bytes, exact i64, booleans, nested arrays/maps, empty AnyValue and absent messages.
Duplicate attribute keys remain in source order in decoded messages.

**The caller must supply policy-admitted bytes for persistence.** Retention here does
not authorize storing an original pre-redaction payload. If policy transforms data,
the admitted transformed message becomes a new payload, with explicitly recorded
processing provenance; blindly archiving the original would bypass that policy.
Unknown-field retention across transformation requires an explicit policy and is not
implemented by this crate.

Resource and instrumentation scope, both schema URLs, dropped counts, integer enum
values, flags, event/observed/start/end times, IDs, status, events and links remain
available directly. Metric point timestamps, integer/double number oneofs, temporality,
monotonicity, flags, explicit buckets/bounds, exponential scale/offset/positive/negative
buckets/zero threshold, optional sum/min/max, exemplars and quantile summaries are
retained. Optional absent sums are distinct from present zero. Event time zero remains
zero; intake/commit time must be supplied separately, never substituted into source time.

## Metric identity and conflicts

`series_identity` emits canonical **bytes**, not a digest, with the domain prefix
`o11y/otel-series/v1\0`. It includes resource attributes, scope name/version/attributes,
metric name/unit/point family, aggregation temporality and Sum monotonicity, followed
by point attributes. Map keys are sorted by Rust string ordering; every variable field
is length framed, collections carry counts, and values carry explicit type tags.
Nested map order is insignificant; array order is significant. Integer 1, double 1,
string `1`, bytes `1`, true, absent AnyValue and empty AnyValue are distinct.
Negative zero and positive zero are distinct; NaN payload bits are not collapsed.

Missing resource/scope and the corresponding empty identity are equivalent. Schema
URLs and dropped counts remain provenance, outside the identity. This function does
not perform schema translation: callers comparing different schema versions must
resolve semantic convention changes before treating them as one stream.

Description and metric metadata are non-identifying in the
[OTel metric model](https://opentelemetry.io/docs/specs/otel/metrics/data-model/#opentelemetry-protocol-data-model).
`annotations_identity` separately frames them under `o11y/otel-annotations/v1\0`.
A changed annotation is not an identity conflict and does not split the series; callers
may retain annotation history or apply an explicit display policy. This crate chooses
no winning annotation. `descriptor_identity` fingerprints only unit, point family,
temporality and Sum monotonicity. Compare descriptors for the same resource/scope/name
to report incompatible stream declarations; the caller owns that registry and conflict
policy. A changed identifying property also generates a distinct series key.
Integer versus double number points do not split series. Neither histogram bounds
nor exponential histogram scale split series. Different point intervals and retries
remain separate observations, including identical repeated deltas: no summation,
deduplication, overlap resolution, staleness inference or reset calculation occurs.
Legacy summaries are retained, with no percentile aggregation claim.

Identity rejects duplicate keys at every map level instead of selecting first/last.
Annotation encoding likewise rejects duplicate metric metadata keys. An error does not discard source bytes. Attribute
recursion is bounded at 64 levels. Generated profiles string-table key/value references
are retained but rejected by identity because logs/metrics/traces have no resolution
dictionary here. Unknown future protobuf fields remain raw only and cannot yet
participate in canonical identity; qualification must precede enabling new semantics.

## Projection and Table boundary

The generated signal families are the source schema, not a frozen public Table schema.
A writer should batch columnar projections of the distinct metric families, with source
row identity and the envelope's immutable sink/config/processing versions. Typed
attributes and supported known per-record/context protobuf values remain available in the
current storage projection; it is not an archive of the original request wire bytes.
HTTP request wrappers retain their original bytes, while tonic gRPC normalizes messages and
discards unknown fields. Promoted attribute columns are additional nullable columns. A missing promotion is null, never an invented zero
or empty string. Promotion/backfill must not replace raw fields or change cardinality.

Use stable customer-owned Tables governed by ownership, schema and retention policy;
never create a Table per day, host or series. Schema evolution and cheap column appends
must use qualified public SDK APIs. Additional source-aligned Tables hold enrichment
columns and coverage with source frontier and definition version. Fresh-null, missing,
stale and unavailable are distinct. Existing snapshots and unfilled fragments must
retain correct nulls. This crate intentionally declares no storage layout, engine
array type, private enrichment API or speculative SDK signature. Public SDK write,
append/alignment, maintenance and independent-read qualification belong to their
integration owners, and are not established by protocol unit tests.

## Compatibility fixtures and qualification

`fixtures/otel/*.textproto` are independently authored official-spec messages, converted
with Google's pinned `protoc` 36.2 against OpenTelemetry protobuf **v1.9.0**, commit
`a8951735f7801e8adfaec5c0ace9262771cfec6e`. Checked-in `.pb` files are consumed directly
by Rust tests. Regenerate using `sh fixtures/otel/generate.sh /path/to/official/proto`;
set `PROTOC` or pass an optional second argument to select the compiler binary.
The generator checks the exact compiler version and clean official schema revision
before touching outputs, and stages all three encodes before replacing any `.pb`.
No machine-specific compiler path is committed and no app decoder/encoder participates.

Logs include nested map/array body, i64 endpoints, binary NUL/0xff, string NUL,
positive/negative infinity, NaN, booleans, empty values, duplicate keys and correlated IDs.
Traces include parent/correlation IDs, event attributes, links/flags, status, times and
dropped counts. Metrics include a nonfinite/stale gauge, exact large-integer delta
counter, reordered labels, a repeated interval and late point, cumulative histogram
with reset and missing sum, exponential histogram with negative scale and both bucket
signs, correlated exemplars and legacy summary quantiles. Tests assert independent
expected values and message roundtrips, with a synthetic unknown field showing the
raw-versus-reencoded boundary. They establish local protocol semantics only, not
collector interoperability, resource validation, storage durability or query correctness.

Malformed protobuf is rejected. Structurally decodable but semantically invalid OTLP
(e.g. ID length, histogram consistency, enum values, missing time/value) remains typed
and lossless; admission validation and partial-success policy are not implemented in this
decoder crate. [Intake](otlp-intake.md) and [storage projection](storage-adapter.md) supply
their own supported validation and bounded publication behavior.
HTTP/gRPC transports, JSON OTLP, compression, admission byte/cardinality/depth budgets,
redaction, PromQL, rollups and storage are outside this crate. Prost's decode recursion
limit applies before identity's own nesting limit. The selected dependency is pinned
rather than a claim that all current/future OTel extensions are supported.
