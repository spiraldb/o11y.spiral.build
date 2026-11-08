# o11y.spiral.build: design

Observability apps (logs, traces, metrics) built on the Spiral platform. This document is
the source of truth for the repository's structure and the decisions behind it. Keep it
current when a decision changes. Sections describing sinks, their gateway and installation UI
are target behavior. The current implementation and review evidence are called out below;
a design decision or merged platform PR does not mean the app implements it.

## Thesis

Spiral should provide primitives good enough that a product like Datadog can be built on
top of it as a thin application. Everything in this repository is either (a) a thin app
(schema, OTLP flattening, query translation, UI) or (b) infrastructure that stands in for a
platform primitive that does not exist yet. Each stand-in is marked with the platform
feature that will replace it so it can be deleted later.

## Three apps, one convention

Logs, traces and metrics are separate Spiral Applications with separate tables, query
translators and UIs. They share only a convention: the OpenTelemetry semantic-convention
resource columns every table carries, `trace_id` and `span_id` as the cross-signal keys,
and deep links between apps. The shared package `packages/otel_schema` holds that
convention and nothing else.

Order of work: logs first (this bootstrap), traces second (same shape plus a trace-id
lookup and assembly), metrics last (a different storage model, needs series append and
rollups in the platform).

## Spiral project model

- **Owner project** `o11y-142819` (prefix `o11y`) holds the Application registrations for
  the three apps and nothing else: no telemetry and no customer configuration.
- **GCP project** `spiral-o11y` (Production folder, region `us-east4`, next to hosted
  ScanDAL) hosts the ingest gateway, Pub/Sub, the writer and the query service.
- **Sinks.** An installation configures any number of sinks. A sink is one destination
  table in one of the customer's Projects (on its own Volume), with its retention in days,
  promoted attribute keys, and exactly one fleet Workload that may write to it. The Table
  belongs to the customer's Project. OTLP payloads also pass through the app's GCP Pub/Sub
  buffer and the Collector debug exporter; this is not a customer-only storage guarantee.
  The word follows
  GCP's Log Router, whose sink routes logs to a destination; Datadog's index and
  CloudWatch's log group are the same unit. "Pipeline" is reserved for the Collector's
  processor chains.
- **Sink definitions are app state.** They live in the app's own store in GCP, keyed by
  installation, because the app needs a routing index across every installation and the
  owner project holds no customer data. Installation-scoped app storage is an upstream
  request (UPSTREAM.md).
- **v0 configuration** is environment variables on the deployed services
  (`O11Y_TARGET_PROJECT`, `O11Y_RETENTION_DAYS`, `O11Y_PROMOTED_ATTRIBUTES`), which
  describe exactly one sink. The sink store and setup page replace them.
- **Identity.** The deployed services run as the Application's installation, through the
  `o11y-logs` service account's Google identity. The app registration carries a
  `jwtBearerIssuers` entry for that identity; the services exchange its Google ID token for an
  app token and that for the installation's token, and renew it before it expires, so no
  secret is stored. There is one installation per customer Organization, and its approved
  project selection bounds where sinks may point. `SPIRAL_TOKEN` (from `spiral login`) is
  for local development only. Users sign in to the app's own UI through the Application's
  OAuth PKCE flow. Agents authenticate with Spiral tokens whose audience is the sink's URL
  (ADR 077, with app audiences matched by prefix). Platform support merged in #9784;
  the app has not adopted it. The v0 gateway accepts Google invoker tokens and Grafana
  talks to the query service with a static bearer token.

## Installation flow

The app is a Spiral Application registered in the owner project. Nothing in it has its
own user model: every actor is a Spiral principal.

1. **Install.** A customer opens `o11y.spiral.build`, signs in with Spiral, and installs
   the app into their Organization: Studio's installation flow asks which Projects the app
   may use and an Owner approves. The browser returns to the app with the
   `installation_id`. Installing creates nothing else.
2. **Create a sink.** In the app, a user who is an `admin` of the destination Project
   creates a sink: a name, the destination Project (one the installation may use) and
   table name, retention in days, promoted attribute keys. The app, acting as the
   installation, creates the table on first write. A sink has an id and a URL,
   `https://o11y.spiral.build/sinks/<sink-id>`, which is the audience its agents request.
   Editing and deleting a sink need the same Project role; the delegated user token is
   what the app checks it with.
3. **Set up the fleet Workload.** The sink page tells the customer how to create one
   Workload for their agent fleet, with an OIDC trust policy matching the agents' platform
   identity (or a registered key where there is none) and the sink's URL on its audience
   list, then to enter that Workload's id on the sink. The sink admits exactly that
   Workload. This is instructions and a Studio deep link for now; an app-driven setup flow
   where Spiral collects the choices and creates the Workload is an upstream request
   (UPSTREAM.md).
4. **Configure the agents.** The sink page shows the Collector exporter configuration:
   the gateway endpoint and the token request for the Workload with `resource` set to the
   sink's URL (`oauth2client` JWT-bearer support merged in spiraldb#9787, closing
   #9785; the deployed service and Collector mint/refresh still need qualification).
   The token's `aud` names the sink, so the agent carries nothing else:
   routing is by audience. The gateway verifies the token offline against Spiral's
   discovery document and admits the request when `aud` is a sink that exists, `sub` is
   that sink's Workload, and `inst` is the sink's installation. Spiral's side of this is
   issuance: a Workload gets a token for the sink only if its Organization has an active
   installation and a Project `admin` put the sink's URL on its audience list. Nothing is
   derived from the principal beyond that equality; one Workload may serve several sinks
   with one token each.
5. **Read.** Users sign in to the app through OAuth PKCE; the query service acts with a
   delegated token (user ∩ installation), so a user sees the sinks whose destination
   Project they can read, and nothing else. Permissions are the customer's Project
   permissions, not app state.
6. **Rules.** Drop, sample and redact rules are per-sink processing applied after Pub/Sub,
   in the writer or a Collector stage in front of it. None of this exists in v0.

The backend authenticates with its GCP identity: the app registration's `jwtBearerIssuers`
policy trusts the `o11y-logs` service account, and the backend exchanges its Google ID token
for each installation's token. In v0 the installation is requested and approved by
`infra/gcp/spiral-identity.py` instead of the Studio link and setup page.

## Schema and Vortex

The schema is a hybrid: typed columns for what every query filters or groups on, one
long-tail column for the rest. Vortex decides encodings per fragment by sampling, so the
work is choosing which columns exist and the sort order, not writing compressors.

- **Shredded columns** (`service_name`, `severity_number`, the `k8s_*` and `host_name`
  block, `attr_<key>` promotions) are low-cardinality or sortable. Under the
  current `(service_name, severity_number, ts)` batch sort they can use dictionary,
  run-end and constant encodings. The target batch sort is `ts`; compression and pruning
  behavior must be measured for that layout. This is the same
  decision Datadog makes with facets and ClickHouse-based stacks make with
  materialized columns; promotion is the knob an installation turns.
- **`body`** stays a plain string column. FSST and zstd are already in Vortex's compressor
  choices; the sampling picks between them per fragment, and `spql.str.contains`
  evaluates on the compressed form where the encoding allows it.
- **The long tail** (`attributes_json`, `resource_json`) is a JSON string in v0 because
  SPQL and Spiral's DataFusion path do not expose Vortex's `variant` array yet. The target
  is one `attributes` column of Vortex variant with shredding
  (`parquet-variant`): shredded fields become real columns inside the variant, so
  promotion turns into a per-table layout choice instead of a schema change, and
  unpromoted keys stay queryable through variant path extraction. That is the
  platform feature to ask for; the JSON string is the forward-compatible stand-in and
  carries the same bytes.
- **No custom compressors.** Tag-shaped columns (list of strings) are a `listview` with a
  dictionary-encoded child, which the compressor already produces; a bespoke encoding
  would need a cost model to beat it and would live in Vortex, not here.
- **To measure, not assume:** write one synthetic day in both long-tail layouts and
  compare bytes per record and the latency of a label filter, a body substring scan and a
  `count_over_time` by service. Record the numbers here.

## Tables

- One Table per sink, at the name the sink chose in its destination Project (default
  `o11y-logs`). Table names are single path segments at the root; nested names are not
  supported. A customer who wants separate retention or promotion for two fleets creates
  two sinks.
- Layout is insertion order. The writer sorts each micro-batch by `ts` and appends it in
  arrival order, so every fragment covers a short time range and scans prune fragments on
  `ts` min/max from manifest statistics. Arbor has partition specs, but partition pruning
  only duplicates what the `ts` statistics already give for time, and Arbor has no
  partition drop, so partitioning buys nothing here. Once the SDK exposes table sort
  orders, the writer declares `ts` so that maintenance coalesces fragments by ordered
  concatenation and the time locality survives compaction; until then it relies on the
  small-file coalesce keeping commit order.
- Retention is a row delete: a daily job runs `delete_rows(ts < now - retention)`, and
  automatic maintenance materializes the delete and purges the dead fragments. Reclaiming
  the bytes of old versions is the platform's job (ADR 075, spiraldb#9547, still open).
  The earlier day-table deployment never verified that dropping a table freed its files.
  Physical reclamation does not replace the app's logical row-expiry schedule; age-only
  bucket lifecycle rules cannot establish that a file is no longer referenced.
- Promoting an attribute is a column append on the one table. Existing rows read null for
  the new column; the JSON long tail keeps the old values.
- Maintenance is the platform's (ADR 076): Arbor submits `spiral.table.maintenance@2`
  after commits when its gate says so, under the Table's maintenance policy. The app
  configures nothing. `Table.maintain()` remains for an explicit run.
- History: the first deploy used one table per UTC day (`o11y-logs-YYYY-MM-DD`) as a
  stand-in for retention and pruning the platform turned out to have; replaced
  2026-11-06.

### Logs schema (`packages/otel_schema`)

Fixed columns, nullable unless noted:

| column | type | source |
|---|---|---|
| `ts` | timestamp[ns, UTC], not null | `time_unix_nano`, falling back to `observed_time_unix_nano`, then ingest time |
| `observed_ts` | timestamp[ns, UTC] | `observed_time_unix_nano` |
| `severity_number` | int32 | `severity_number` |
| `severity_text` | string | `severity_text` |
| `body` | string | `body` as a string; non-string `AnyValue` is JSON-encoded |
| `trace_id` | string (32 hex chars) | `trace_id` |
| `span_id` | string (16 hex chars) | `span_id` |
| `flags` | uint32 | `flags` |
| `event_name` | string | `event_name` |
| `service_name` | string | resource `service.name`, `unknown_service` when absent |
| `service_namespace`, `service_version`, `service_instance_id` | string | resource |
| `deployment_environment` | string | resource `deployment.environment.name` (fallback `deployment.environment`) |
| `k8s_cluster`, `k8s_namespace`, `k8s_pod`, `k8s_container`, `k8s_deployment`, `k8s_node` | string | resource `k8s.*.name` |
| `host_name`, `cloud_provider`, `cloud_region` | string | resource |
| `scope_name`, `scope_version` | string | instrumentation scope |
| `attr_<key>` | string | promoted record attributes; `<key>` is the OTel key with `.` and `-` replaced by `_` |
| `attributes_json` | string | all record attributes as a JSON object (including promoted ones) |
| `resource_json` | string | all resource attributes as a JSON object |
| `dropped_attributes_count` | uint32 | |

Promoted attribute columns are configured per sink. Adding a promotion is a column append
on the sink's table through the SDK's schema-change API; existing rows read null for the
new column and keep the value in `attributes_json`.

Spans and metrics tables are defined later in the same package, reusing the resource
column block.

## Pipeline

```
OTLP (SDKs, agents)
  -> ingest gateway (Cloud Run service, OTLP/HTTP, ours: verify the Spiral token against
       the cached JWKS, read the sink from `aud`, check `sub` and `inst` against the sink,
       publish the request body unchanged)
  -> Pub/Sub topic `o11y-logs` (OTLP protobuf ExportLogsServiceRequest per message,
       attribute `sink` = the sink id from the token's audience)
       subscription `o11y-logs-writer`  -> writer
       subscription `o11y-logs-tail-<id>` per query process -> live tail
  -> writer (Cloud Run worker; one process owns a set of sinks, commits serially per sink)
       decode, flatten, sort, Table.append every 15 s or 50k rows or 32 MiB, commit, ack
  -> each sink's destination table on the customer's Project Volume
  -> query service (Cloud Run service, embedded ScanDAL, Loki-compatible HTTP API)
  -> Grafana (Loki datasource) for Explore, dashboards, alerting
```

The gateway is ours rather than a stock Collector because the check is per request: the
Collector's `oidc` authenticator verifies one configured audience and its Pub/Sub exporter
cannot carry the subject forward, so a stock gateway would need one receiver per sink.
The gateway does no decoding; it is a hundred lines of verify, look up, publish.

Stand-ins and what replaces them:

| stand-in | replaced by |
|---|---|
| Pub/Sub plus writer | live ingestion resource (ADR 074) |
| unreclaimed obsolete versions/files | safe version and file reclamation (ADR 075, spiraldb#9547); logical row-expiry scheduling remains app work |
| query service fan-out and cache | possible shared split-result caching; no dedicated owner verified (#8618 is managed storage, not a cache task) |
| Grafana | Studio charts (#9231) or `@spiraldb/react` |
| Grafana alert evaluation | supported resource-owned alert capability, if defined; generic user-code Automations are not the ADR 076 path |

## Writer

- Pulls the writer subscription with flow control. Each message's data is an
  `ExportLogsServiceRequest` protobuf; honour `content-encoding: gzip`.
- Flattens to Arrow with `otel_schema.flatten_logs(request, promoted=...)` and sorts the
  batch by `ts`.
- Serial commits per sink. Concurrent appends only rebase against a direct successor, so
  one writer owns each sink; a process serves many sinks and sinks are sharded across
  processes when one is not enough. v0 runs one instance.
- Commit flow: `branch.table(name).append(rows)`, `commit.update_table(appended)`,
  `commit.publish()`. On `BranchMoved`, pin the branch again and re-stage the same
  appended version. On `PublishConflict` for a create, re-read the branch and append.
  Ack the Pub/Sub messages only after `publish()` returns.
- Creates the table on first use with `project.write_table(rows)` plus
  `commit.create_table(name, table)`.

## Query service

Implements the subset of the Loki HTTP API that Grafana's Loki datasource needs. It uses hosted
ScanDAL (`O11Y_SCANDAL_URL`, default `https://scandal.spiraldb.dev`) by default; embedded ScanDAL is
a switch (an empty `O11Y_SCANDAL_URL`).

- `GET /loki/api/v1/query_range` (log and metric queries), `GET /loki/api/v1/query`
- `GET /loki/api/v1/labels`, `GET /loki/api/v1/label/{name}/values`
- `GET /loki/api/v1/series` (best effort), `GET /loki/api/v1/index/stats` (best effort)
- `GET /loki/api/v1/tail` (websocket), `GET /ready`, `GET /metrics` (optional)

LogQL subset: stream selector with `=`, `!=`, `=~`, `!~`; line filters `|=`, `!=`, `|~`,
`!~`; named top-level JSON extraction (`| json status="status"`), string label filters,
numeric filters on integer columns (`| severity_number>=17`); metric queries
`count_over_time(...[range])`, `rate(...[range])`, `sum by (labels) (...)`. Anything else
returns a clear 400.

Translation:

- Loki labels are the table's column names (`service_name`, `k8s_namespace`,
  `severity_text`, promoted `attr_*`). `detected_level` maps to `severity_text`.
- Selector and label filters become SPQL filter expressions on the promoted columns.
- All supported predicates run in the scan before top-k/aggregation. Whole-string label
  regexes use `spql.str.matches`; line regexes use `spql.str.contains(..., regex => true)`
  with newline matching enabled. Missing string values are normalized to empty strings.
- Named JSON stages read top-level identifier keys through `spql.json.get(..., 'coerce')`.
  Their text values are available only after extraction and can label/group results.
  A collision with an existing column uses an `_extracted` suffix. Missing, null,
  non-object or malformed JSON yields absent fields. Automatic bare `| json`, `| logfmt`,
  nested JSON paths and numeric text coercion return 400; automatic discovery and the
  Loki `__error__` pipeline remain unsupported. [apps/logs/README.md](apps/logs/README.md#query-service)
  documents the supported subset.
- Log queries run one scan with the time range as a filter and `TopK(limit, ts desc)` (or
  asc for `direction=forward`); fragment statistics prune the rest of the table.
- Metric queries run `Aggregate` grouped by the time bucket (a projected
  `spql.dt.floor(ts, step)` column) and the `by` labels, with `count`. Group cap 100k;
  exceeding it returns a query error instead of a partial success. The capped Python row
  aggregation fallback has been removed.
- Cache: results keyed by `(table version_id, normalized plan hash)`; entries turn over on
  each writer commit, so the cache only helps repeated panels between commits. Upgrade
  path: key by `fragment_id` from `Scan.splits()` and drive `read_work` directly, which is
  the ScanDAL split-result seam and makes past fragments fully cacheable.
- Concurrency: a thread pool across independent panels. The
  `scan_request` is picklable and `splits()` exposes the units of work, so a coordinator
  can hand split batches to other instances later.

## Live tail

Each query process creates its own subscription `o11y-logs-tail-<id>` on first use (short
retention, 1-day expiration policy) and deletes it on shutdown, because Pub/Sub splits one
subscription's messages between its subscribers. A fixed shared subscription is a switch for
single-instance deployments. The tailer pulls it, flattens batches, evaluates the same prepared SPQL predicates and
JSON projections as historical queries, samples when the rate exceeds a cap, and streams
Loki tail frames over the websocket.

## Repository layout

```
DESIGN.md                      this file
README.md                      how to run locally and deploy
pyproject.toml                 uv workspace root
packages/otel_schema/          shared schema and OTLP flatteners (logs now)
apps/logs/                     spiral-o11y-logs: writer, query service, tail
apps/traces/                   stub, README only
apps/metrics/                  stub, README only
infra/collector/               Collector gateway config
infra/gcp/                     gcloud scripts: Pub/Sub, Artifact Registry, Cloud Run, Scheduler
infra/grafana/                 datasource provisioning
infra/docker-compose.yaml      local stack: collector, Pub/Sub emulator, writer, query, grafana
scripts/                       sample log generators, smoke checks
```

Python 3.12, `uv` workspace, `ruff`, `pytest`. Dependencies: `spiral-sdk`,
`opentelemetry-proto`, `google-cloud-pubsub`, `pyarrow`, `fastapi`, `uvicorn`,
`websockets`, `pyyaml`. Tests run without Spiral credentials using fakes and local
native Tables. Deployed integration checks are separate manual smoke scripts; no
credential-gated integration tests exist in this checkout.

## Implementation review — 2026-11-07

Reviewed local app commit `e3dc0d9`; the GitHub repository was empty at review time.
The implementation is still the single-Project, daily-table prototype: no sink store,
per-sink audience verification/routing, sink CRUD/setup UI or delegated per-user query
path exists. The writer still sorts by `(service_name, severity_number, ts)`, tries a
maintenance Automation, and uses a periodic maintain-now fallback. The retention job
still drops day-table names. The target layout and flows above have not been implemented.

The review began on SDK 0.16.59. Development now uses the locally rebuilt editable SDK
(`0.0.0+dev`, Spiral commit `effb33017e`) through `.upstream/spiraldb`. Local uv/Cargo path
dependencies are explicitly approved for development; migration to a selected released
SDK remains required before release. See [README.md](README.md#local-spiral-sdk) for setup.
`Client.installation` and `AppTokenVerifier` are available; four existing SDK tests cover
Application credentials, installation-token renewal and token verification against local
fake servers. Native-table checks verify regex/JSON filters before top-k.

SPQL regex/JSON (#9768) now has local app integration for the supported regex/named-JSON
subset. Python installation authentication (#9766), app-audience verification (#9784),
self-signed JWT-bearer grants (#9787) and embedded storage-binding fixes (#9765/#9777)
still require the remaining app integration and verification of deployed services. Maintain-now
resource routes merged in #9786; automatic Arbor maintenance (#9788) remains a draft.
See [UPSTREAM.md](UPSTREAM.md) for open tasks, rollout prerequisites and deferred proposals.

Validation: the query-correctness regressions first reproduced missing matches in both
query directions and silent aggregation overflow. Exact scan predicates, named JSON
extraction and prepared tail evaluation now pass the native-table regression checks.
Obsolete prefilter tests were retired with the fallback. See UPSTREAM.md for the final
suite/check results. No deployed stack, retention run or Grafana integration was
revalidated. Traces and metrics remain README stubs.

## Last recorded deployment — historical evidence

Deployed to GCP project `spiral-o11y` (us-east4) on 2026-11-05 and verified end to end:
the Collector gateway (`o11y-collector`, authenticated OTLP/HTTP) published 600 sample
records from three services to Pub/Sub; the writer worker pool (`o11y-logs-writer`),
running as installation `inst_WZ4iO8DFn7bY` of app `client_cUX8qo2jmNHW` through the
`o11y-logs` service account, committed them to `o11y-logs-2026-11-06` in `o11y-935935`
in one 6.5 s flush; the query service (`o11y-logs-query`) answered `/ready`, `labels`
(18 labels, including the two promoted attributes) and
`sum by (service_name) (count_over_time({k8s_namespace="shop"}[1h]))`. Backdated
records created two more day tables. The retention job and its daily schedule exist but
have not run yet. Grafana has not been pointed at the deployed service.

Known failure: the writer cannot create the maintenance Automation as the installation
(`Tasks 403 PermissionDenied`; no scope covers trigger management, see `UPSTREAM.md`),
so day tables rely on `Table.maintain()` every `O11Y_MAINTAIN_EVERY_COMMITS` commits,
which has not been exercised yet.

Installation scopes in use: `projects:read`, `catalog:read`, `catalog:write`,
`tables:read`, `tables:write`. The catalog scopes are required for branch heads and
commits; without them every write fails with `service call rejected`.

## Open items

- Adopt and qualify the merged embedded ScanDAL binding fixes (#9765/#9777, closed
  [spiraldb#9742](https://github.com/spiraldb/spiraldb/issues/9742)); the app still defaults
  to hosted ScanDAL on its old SDK.
- Fragment pruning on `ts` could not be confirmed from local scan metrics; check on a real
  table with several fragments using `collect_metrics=True`.
- Commits per minute a table tolerates before Catalog CAS contention: measure at the
  15 s cadence.
- Whether a filtered delete followed by maintenance purge frees files on a platform Volume
  before ADR 075 reclamation lands (spiraldb#9547); expected not to.
- The SDK cannot yet declare the table's `ts` sort order (spiraldb#9780); until it can,
  check after each maintenance run that coalesced fragments still have tight `ts` ranges.
- Fragment-level result cache needs the SDK's `read_work` path; v0 caches per table version.
- Exposing `attributes_json` keys as Loki detected fields.
- Variant support in SPQL and the DataFusion path, so the long-tail column can move off JSON strings.
- Build the app's install, sink and agent-setup pages (steps 1 to 4 of the installation
  flow); v0 installs with `infra/gcp/spiral-identity.py` and describes one sink in env vars.
