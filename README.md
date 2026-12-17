# o11y.spiral.build

One observability application installed into a Spiral Organization, with customer-owned
telemetry, configurable sinks and a native operating experience.

[Open Observability](https://o11y.spiral.build) or read the
[user guide](https://o11y.spiral.build/docs) to install the Application, create a logs sink,
connect a stock OpenTelemetry Collector, and explore committed logs.

Only the production build at `https://o11y.spiral.build` loads [Plausible](https://plausible.io/data-policy)
to measure page views and engagement, including the public guide. It reports fixed screen paths
without sink IDs, queries, fragments, referrers or telemetry content. Local and self-hosted
copies do not load the tracker. [Spiral privacy policy](https://spiraldb.com/privacy)

The clean-sheet implementation is tracked in
[Epic #1](https://github.com/spiraldb/o11y.spiral.build/issues/1).
It replaces [the prototype epic](https://github.com/spiraldb/spiraldb/issues/9790).
The accepted architecture is in [DESIGN.md](DESIGN.md); reusable platform ownership is in
[UPSTREAM.md](UPSTREAM.md).

## Current implementation

The configured Rust service exposes delegated sink create/read/update/list, opt-in signal
configuration, bounded log/trace search, raw metric-point selection and optional reference
Prometheus metric evaluation. Workload-authorized
OTLP HTTP/protobuf and standard gRPC intake accept logs, traces and metrics. It uses PostgreSQL
configuration and renewable installation credentials to publish to stable customer-owned
Tables through the public SDK. Without runtime configuration, only liveness is usable and
tenant operations fail closed. The separate web app needs a registered Application to sign in.
Authenticated intake also shares configurable process-local input byte-rate budgets across
signals/transports; attempted bytes and retryable pressure are separate from billable usage.

The browser signs in through the Rust OAuth callback and uses same-origin HttpOnly cookies.
It uses the public `@spiraldb/sdk` and `@spiraldb/react` components for installation setup, sink management, log/trace exploration and
raw metric observations. The raw chart uses the public ScatterPlot; evaluated ranges use
TimeSeriesView/Plot. Metrics views load only for an enabled metrics sink. App-owned requests use the generated `@o11y/api` client and the same delegated user credential.
Interactive data queries use only delegated user authority.

To set up a sink, name it and choose its Project in Studio. The app proposes a
`createProject` Action with `allowExisting` enabled. After approval, confirm the
destination in o11y to create the sink. Studio also shows the proposed ingest schedule
for approval. New Tables publish every minute and compact hourly once scheduled.

Trace-ID lookup includes a [bounded waterfall](docs/trace-ui.md) alongside the stored-order
span table, with exact timing details, retained duplicate rows and incomplete-parent states.
Trace and span links open matching logs with exact IDs and a visible bounded time window.
Log search and display use event time, then observed time, then ingestion time while keeping
all original timestamps. [Portable log views](docs/log-views.md) export only explicit filters
and time settings; import fills the matching sink form without running a query. [Mixed-publication qualification](docs/mixed-publication-qualification.md)
records real retry, retained-queue restart, publication-failure and commit-response-loss checks.
The [configured Linux proof](deploy/container/configured-linux.md) separately records actual
stock Collector publication, credential renewal and backend restart through public SDK reads.

Real-service checks cover stock Collector -> authenticated intake -> Table publication ->
independent SDK reads, plus native time/service/severity/sink and literal text filters before
limits. A sparse record beyond 300 earlier rows is returned with a one-row limit. These checks
use an explicit installation fixture. A separate hosted test verified browser sign-in,
delegated sink creation, and signed-in search for a log sent by a stock Collector.
[Hosted smoke and release evidence](https://github.com/spiraldb/o11y.spiral.build/issues/22)

New signal Tables group rows by UTC day and sort each fragment by time, with metric
name and series or trace ID first where applicable. Existing destinations keep their
paths and layout. See [sink creation](docs/control-api.md) for the required Spiral
runtime upgrade and the behavior of legacy Tables.

A sink's **Set up ingest** button proposes its Tables' fold and maintenance Automations as a
Spiral Action, which the user approves in Studio. Once a Table's fold is recorded, the intake
acknowledges logs, traces and metrics after Spiral durably accepts the batch through
`Table::ingest`. Search sees the rows after `spiral.table.fold@1` publishes them on `main`.
Concurrent requests share bounded segments through the same writer for all three signals.
Tables without a recorded fold publish each request synchronously. See
[buffered ingestion](docs/runtime.md#buffered-ingestion).

The sink's [resource string column editor](docs/log-resource-columns-ui.md) configures exact
resource attributes as native nullable columns for future accepted log requests. Definitions
live in retained immutable app revisions; missing/non-string values become null and originals
remain retained. Existing data is not automatically backfilled. Configuration uses delegated
Table write authority, public schema changes and explicit conflict refresh. The log explorer
returns these native values and supports up to sixteen exact resource filters before result
limits, including empty strings. Expandable values distinguish nulls from quoted strings and
show each row's admitting revision beside the selected mapping revision. These source-level
checks are complemented by the [configured resource data-path proof](docs/resource-runtime-qualification.md):
seeded mappings pass stock Collector publication and independent installation reads/search.
The resource-column editor's delegated browser flow remains a separate qualification.

Writers [adapt to supported nullable column additions](docs/storage-adapter.md#appending-after-nullable-schema-additions)
on the exact destination Table version, retaining existing native arrays and filling new
columns with typed nulls. Incompatible changes fail before append. Promotion configuration,
backfills and aligned enrichment remain separate capabilities.

Each sink starts with logs. Add metrics in General settings. New Tables use
[readable names and signal-specific ordering](docs/control-api.md#creation-changes-and-retries).
The UI offers traces only for sinks that already have a spans Table. New trace setup
awaits end-to-end validation. Trace-ID and service/time searches return bounded committed spans, including explicit
limits and missing-parent relationships. Native predicates precede result limits; no indexed
lookup latency or physical scan-cost guarantee is claimed. The app's Collector setup uses
stock Contrib 0.165.0 and its JWT bearer grant to obtain and renew a Workload token for
the Spiral-assigned app audience, with independent per-sink Workload grants. The [historical trace publication proof](docs/traces-runtime-qualification.md)
records renewal with the earlier token-file fixture and independent SDK reads of new exports
after the original credential expired.

Enabling metrics adds one stable points Table for all names, series and five OTLP point
families. Native fields include exact numeric types, timestamps, identity and typed histogram
arrays beside known OTLP protobuf data. Generated raw-point APIs preserve int64 strings and
binary64 bit patterns; missing-value markers are gaps, never zero. The raw UI plots one selected
series without rates, accumulation or percentile computation. [Native metric discovery](docs/metrics-discovery.md)
finds observed definitions and preserves resource/time context into raw or evaluated exploration. A separate live
[metrics storage proof](docs/metrics-storage-qualification.md) and
[Collector/runtime proof](docs/metrics-runtime-qualification.md) verify exact values and arrays
through real services. These installation-fixture reads do not replace delegated-user queries.

Optional [bounded metric evaluation](docs/metrics-evaluation.md) now connects the pinned official
[Prometheus evaluator](adapters/prometheus/README.md) to a [complete immutable native reader](docs/metrics-input.md),
generated delegated APIs and the public Spiral time-series UI. It supports one explicit raw
metric with gauge/cumulative sum/classic histogram semantics; unsupported data and exceeded
budgets fail explicitly. Raw all-family exploration remains available. Rollups, wider Prometheus
compatibility, tail/pagination, and sustained operating limits remain under the epic's tasks.

[Metric alert rules](docs/alert-rules.md) add revisioned definitions, delegated instant previews,
durable pending/firing/resolved state and a separate bounded installation-authorized worker.
Errors preserve last-success state; edits deliberately reset it. Notification delivery, silences
and recording writes remain open work. A firing condition does not imply a notification.
The [real worker proof](docs/rules-runtime-qualification.md) separately verifies pending across
restart, firing, grant denial/recovery, resolution and disable behavior from two stock-Collector
gauge exports. It uses seeded configuration and installation authority; human API/browser and
capacity qualification remain separate.

The existing `apps/logs/`, `packages/otel_schema/` and `infra/` directories contain the historical
Python/GCP prototype. Its scripts are not the new app's startup or deployment procedure.
The reviewed prototype work is preserved separately on
`archive/prototype-review-20261107` at `c755dc8`.

## Development

Read [AGENTS.md](AGENTS.md) for task ownership and validation boundaries. Bootstrap and run
commands are in [the development reference](docs/development.md). Configure the service using
[the runtime guide](docs/runtime.md), [metric alert rules](docs/alert-rules.md) and browser settings
in [the web guide](apps/web/README.md).

The web preview and its checks run with public npm dependencies, and the Rust backend builds
from the published Spiral crates on crates.io. Contract generation still needs the pinned Spiral
checkout linked through `.upstream/spiraldb`. Portable Linux source-build Dockerfiles and
health/static smoke commands are in [the container guide](deploy/container/README.md).

Orb Docker is available for integration testing. The platform's temporary local stack is
started from the selected Spiral source checkout with `./spiraldb/local_up.sh --local`.
New app integration orchestration belongs under `deploy/local/`.

The hosted service uses the [Cloud Run release workflow](deploy/gcp/README.md).

## Backend development references

- [Domain contracts](docs/domain-contracts.md): sink revisions, authority, buffer ownership,
  public SDK recovery, query budgets and source-aligned enrichment boundaries.
- [Telemetry representation](docs/telemetry-model.md): official OTLP types, canonical metric
  identity, lossless fixtures and the columnar storage boundary.
- [Standard Collector qualification](deploy/local/collector-qualification.md): stock OTLP
  receivers, persistent export queues, overflow backpressure and exact acknowledged-request
  replay after restart. No broker is required.
- [Control API](docs/control-api.md) and [delegated authentication](docs/delegated-auth.md):
  resource-scoped sink operations and user-authorized queries.
- [Signal intake](docs/otlp-intake.md) and [Table writer/search](docs/storage-adapter.md): bounded
  synchronous HTTP/protobuf and gRPC signal publication, conventional retries and searchable native fields.
- [Operational schema/backfill qualification](docs/schema-backfill-qualification.md): public
  nullable schema changes, real RowID patches, retained snapshots and conflict recovery.
  Its source-specific direct-writer proof is separate from configured promotions and physical
  raw-file preservation.
- [Collector authentication](docs/collector-credentials.md) covers the stock JWT bearer grant
  and renewal.
- [Trace storage/search](docs/traces-storage.md): stable spans, typed protocol data and bounded
  native trace-ID or service/time predicates.
- [Metrics storage](docs/storage-adapter.md#raw-metrics-points) and
  [runtime qualification](docs/metrics-runtime-qualification.md): canonical points, native
  distribution arrays, exact numeric wire types and bounded raw observation selection.
- [Metric series and time buckets](docs/metrics-timeseries.md): series tags decoded from
  canonical keys, ScanDAL-aggregated buckets, time and space aggregation, and their bounds.
- [Sink state](docs/state-adapter.md) and [producer authentication](docs/auth-adapter.md):
  immutable PostgreSQL revisions, public SDK credential verification, and admission based on the
  Workload allowlist, matching Organization, and current installation grant. Spiral enforces
  write authorization when the app uses its installation credential.
- [Owned Spiral fixtures](docs/spiral-fixture.md): opt-in real-service provisioning, ownership
  checks and cleanup limited to the run.
- [Optional backend experiments](docs/local-integration.md): isolated PostgreSQL/JetStream,
  real restart/capacity checks and ownership-checked cleanup.

[Bounded reference metric evaluation](docs/metrics-evaluation.md) uses complete native reads
from one immutable version and an explicitly configured credentialless official evaluator.

## License

Copyright 2026 Spiral

Spiral licenses the source code in this repository under the [Apache License 2.0](LICENSE.md).
Dependencies, including the published Spiral crates, and the separately obtained Spiral source
retain their own licenses.
