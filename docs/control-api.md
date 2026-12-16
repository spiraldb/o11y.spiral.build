# Delegated sink configuration and signal search

`o11y::control::ControlPlane` implements the generated `O11yApi` service. The host
constructs it with `DelegatedAuthenticator` and an already migrated
`PostgresSinkDatabase`, then mounts `o11y_api::server::router(Arc::new(control))`.
`contracts/o11y.yaml` owns request, response, lifecycle, pagination and error shapes;
this module introduces no alternate HTTP DTOs or hand-written endpoint JSON.
The configured runtime supplies the whole-request 30-second deadline; signal scans
also have a 20-second internal deadline. Health remains process liveness only.

Cloud Run controls how many concurrent HTTP requests reach each hosted instance. Before
issuing a query, the API authenticates the caller and checks the active installation and
destination Tables. Scandal owns admission for native scans in the shared cell.

## Exact log correlation

`searchLogs` accepts optional nonzero hexadecimal `traceId` (32 characters) and `spanId`
(16 characters), with either hex case accepted. A span ID requires its trace ID. They
become exact native binary predicates alongside the time, sink and other filters before
row limits. No residual scan or query-language parser is involved. Malformed IDs fail as
400 before platform work; valid IDs do not change delegated authorization or concealed 404s.

`serviceName` is an exact optional constraint: omission searches all services, an explicit
empty string matches the present empty service name, and whitespace is preserved. An absent
resource service does not match an empty-name filter. Body text still uses nonempty literal
matching. Window filters use only the stored `timestamp` with an inclusive start and
exclusive end in uint64 nanoseconds. At ingestion the app uses nonzero event time,
then observed time, following the [OpenTelemetry timestamp recommendation](https://opentelemetry.io/docs/specs/otel/logs/data-model/#field-observedtimestamp).
When both are absent, the app uses ingestion time and labels that source separately.
Rows with all three clocks zero or written before the column existed stay outside
time-window searches. All three original timestamp fields stay intact. A log operation's
20-second deadline covers delegated authentication, visibility, scan and response construction
inside the outer 30-second HTTP request bound.

## Log volume and facets

`summarizeLogs` takes the same window and filters as `searchLogs`, without a row limit, and
selects records with the same native predicates. It returns equal-width time buckets (1 to
240, default 60) counted by OpenTelemetry severity range, overall severity counts, and the ten
most frequent `service.name` and configured resource-column values with an `otherCount`.
The explorer sets `excludeOwnFacetFilter` to show alternative values. In this mode the chart
and severity counts cover all severities, the service counts cover all services, and each
resource field counts all values of that field. Every count still applies all other
filters in the same time window and Table version. Each field's total is its listed
counts plus `otherCount`. Omitting the option applies every filter to every count.
Each record is bucketed by the log time used for window filtering. Counts are exact `uint64`
totals over every matching record: each count is a grouped aggregate (Spiral scan `emit`)
computed inside the scan, so no rows reach the app. The volume groups by bucket and severity
range in one scan; each facet column groups in its own scan, and they run concurrently. A
facet reports `complete: false` when more than 1,024 distinct values matched. Its listed
values are then the most frequent of those the scan kept, and their counts can be low; the
listed counts and `otherCount` still add up to every matching record. A summary that cannot
finish within its 20-second deadline fails with `deadline_exceeded`; there are no partial
summaries.

## Authority and visibility

Every tenant operation authenticates the incoming delegated platform credential
again and requires its active installation. All Project, Catalog, Table and search
operations use that context's **same incoming-user SDK Client**, preserving user,
installation, actor and scope restrictions. No ambient, producer or background
installation credential can replace it. A cached database row is not authorization.

The database facade is installation-scoped. Before exposing a sink, the backend
resolves every enabled namespace binding once with the delegated client, verifies the stable
signal Table IDs, and performs an actual public `tables().get_version` read. The returned
owning Project must match the locator. Native Table UUIDs are never passed as generic
Authz resource IDs. Missing/denied resources, other installations, deleted/uninstalled
sinks, legacy rows without a binding and unsupported signal configurations are hidden
with the same 404. Configuration reads check each enabled destination; suspended sinks remain
visible and editable. Table read failures that are transient abort the request with 503.
No hidden count, parent ID or partial successful page is exposed.

Whole-sink configuration writes additionally call `authorize_configuration_write` for the
existing destinations before comparing or changing the revision, using the resolved Table
vector. Native log-column changes instead reopen the logs binding at one exact head for
schema mutation and Catalog publication. They verify the stable Table identity again and
check write authority on that exact version before making changes or returning an idempotent
reply. The helper derives the owning Project from the authorized exact Table read, then
checks delegable `table:write` on that Project with the same credential. Permission changes can race
subsequent operations; these are ordinary platform revocation semantics, not a
cross-service transaction or a fence.

## Creation, changes and retries

The wizard calls `setUpProjectSink` (`POST /api/project-sink-setups/{attempt_id}`) with a
fresh UUID. The installation proposes one Action whose steps create or pick the Project
(`createProject` with `allowExisting`), create the sink's `o11y_logs_TAG`,
`o11y_traces_TAG` and `o11y_metrics_TAG` Tables with their ingest Automations, and create
the producer Workload. `TAG` is four lowercase letters or digits derived from the user and
attempt, so a retry of the same attempt reuses that request and its Table names, while a new
attempt, such as one after a Table name clash, proposes new ones. Setting up an existing sink
again names it with `sink` and keeps its tag.

On return to `/setup`, the browser matches the request ID and state against its
tab-local draft and repeats the call to read the result. The server reads the Project, Tables
and Workload only from the approved Action's receipts. When it first sees the completed sink,
o11y gives it a random adjective-animal name, stored per installation in
`o11y_state_project_sinks`; `PATCH /api/projects/{project_id}/sinks/{tag}` renames it.

A client chooses one Sink UUID and calls the generated create operation with a name,
approved Project and producer allowlist. On `main`, the app joins lowercased words in
the name with underscores, keeping up to 220 bytes at a UTF-8 boundary. For example,
`Checkout API` gives `o11y_checkout_api_logs`. A name without letters or digits gives
`o11y_logs`. An occupied path leads to `o11y_checkout_api_2_logs` through
`o11y_checkout_api_10_logs`, then a conflict. The public SDK writes an empty
`logs_schema()` Table and publishes its Catalog binding. Only after authorized Table
metadata and configuration-write checks succeed does PostgreSQL persist revision 1,
the stable Table ID, namespace locator and fixed app-owned V1 schema/processor UUIDs.
The API never accepts a second parent Project beside a pre-existing Table ID.

Retry the same Sink ID. An existing sink is returned only after current delegated
read/write checks and matching name, Project and producer set; different parameters
return 409. A foreign installation's ID returns 404 before touching its destination.
Catalog arbitrates concurrent creates. On an unknown publish outcome the app attempts
recovery of that exact commit and checks the published Table identity. The app never
adopts an existing Table based on a name or schema match. A lost result or database
failure before configuration persists can leave a customer-owned empty Table. A retry
can then use the next free name. Resource owners handle cleanup. Uninstall preserves Tables.

New Tables partition by UTC day of `timestamp` and set ascending fragment ordering in
the same edit before Catalog publication. Logs sort by `timestamp`, points by
`metric_name, series_key, timestamp`, and spans by `trace_id, timestamp`. A Project
sink's setup Action proposes its new Tables with the same layout. For points
and spans this nullable timestamp projects the observation or span start respectively.
Zero and values above signed nanosecond range have a null layout key. Original
unsigned clocks remain authoritative for metric and trace queries. Scan result order
is independent. Existing Tables retain their layout and path. When an older points
or spans Table lacks `timestamp`, both direct and buffered writes omit the layout
column. No historical rows are backfilled.

Upgrade the Spiral runtime to support `setPartitioning` before deploying this app.
Verify creation, append, fold and readback across UTC midnight in a test Project.
On a server that rejects the edit the app stops before publishing the Table.
To roll back, suspend new provisioning and revert the app first. Keep the compatible
runtime serving any Tables already created with this layout. Clearing partitioning
changes future writes only and leaves existing fragments intact.

Adding signals after a rename keeps the original readable stem. For legacy UUID log
paths the new signal uses the current sink name.

Updates change only name, allowlist and active/suspended state. The expected revision
is checked after authorization and again by PostgreSQL CAS. Successful changes
increment the revision and retain historical names, destinations and configuration.
No update moves the Table, purges data or reactivates deleted/uninstalled state.
Names require 1–256 UTF-8 bytes with non-whitespace content and no control characters.
Producer allowlists contain at most 64 unique, nonempty `work_` IDs of at most 256 bytes,
without whitespace/control characters. An empty allowlist is valid setup state and
admits no producer by itself; it is not a platform grant.

## Enabling traces

The generated `enableTraces` operation (`PUT /api/sinks/{sink_id}/traces`) takes only
an expected revision. It checks current delegated read/write access to the sink's
existing destinations, then provisions a Table such as `o11y_checkout_api_spans` in the
checked logs Project and branch. The customer-owned spans Table is recorded as an
additional signal destination; the logs Table, producers and lifecycle are preserved.
No new Project or parent ID is accepted for an existing sink.

Table creation, commit recovery, authorization
and PostgreSQL CAS follow the same ordinary retry rules as logs creation. An exact
retry of the immediately preceding enable operation returns its existing configuration;
a retry spanning later edits conflicts. A request at the current revision is also
idempotent when traces are already enabled. No disable, Table relocation, data purge,
maintenance scheduler or stronger cross-store transaction is implied.

Trace lookup accepts a nonzero 32-character hexadecimal trace ID. Trace search takes
an inclusive/exclusive span-start-time window and optional exact service name. Both
use native sink and signal predicates before the N+1 result bound, the same delegated
client, a 20-second deadline and at most 1,000 spans / 4 MiB serialized JSON. Responses
include the exact Table/version, stored order and explicit truncation. Canonical Tables
retain official span/resource/scope protobuf including attributes, events and links;
the initial UI/API projects identity, timing, service, operation, status and relationships.
Duplicates and late/missing parents remain visible. This baseline does not establish
an index, bounded physical scan bytes, newest-first order or trace completeness.

## Enabling and selecting raw metric points

The generated `enableMetrics` operation (`PUT /api/sinks/{sink_id}/metrics`) takes
only the expected revision and uses the same checked enable/CAS path as traces.
It creates a Table such as `o11y_checkout_api_points` in the existing
logs Project and branch, then records its stable Table ID, optional metrics locator
and fixed app V1 processing identities. Logs, traces, allowlist and lifecycle remain
in that same revision. Every read and mutation, including an idempotent retry,
checks all enabled destinations with the same incoming delegated user client.
An exact immediately preceding enable retry is recognized only if removing that
one signal restores the complete previous configuration; later edits or another
signal enable do not qualify. Historical locators remain attached to their exact
retained revisions.

`searchMetricPoints` selects exactly one nonempty metric name (at most 1,024 UTF-8
bytes) or canonical lowercase even-length hexadecimal series key. The decoded key
must have the canonical V1 prefix and be at most 64 KiB. It validates this XOR,
service-name bounds, an inclusive-start/exclusive-end point-observation-time window,
and point limit 1–1,000 (default 200) before platform query work. The native query
uses the same delegated client, applies predicates before the N+1 bound, and has a
20-second deadline. Final generated JSON is capped at 4 MiB after escaping and
metadata, with explicit point/response-byte truncation and exact Table/version.
Stored order and exhausted matching scan do not imply stream completeness or a
physical scan-byte bound.

The response contains raw point projections and canonical series keys. Signed
integers use generated decimal int64 strings; floating values use `Float64Bits`,
exact decimal uint64 bit patterns preserving NaN payloads, infinities and negative
zero. Absence stays absent, including a missing numeric value on a point marked
`NO_RECORDED_VALUE`; flags are retained without interpreting it as zero. Unknown
persisted families fail closed. Histogram arrays, quantiles, exemplars and complete
OTLP context remain in the canonical customer Table. No deduplication, accumulation,
rate conversion, rollup or PromQL evaluation is provided by this raw-point route.

## Listing and search

List page sizes are 1–100, default 50. SQL pages have at most 101 rows and use UUID
ordering internally. Every candidate is authorized/filtered **before** the visible
page limit and one-row lookahead. A next token is only the last returned visible
Sink UUID, and exists only if an additional authorized row was found. Continuation
rechecks the token's resource with the current credential. Revoked/hidden/deleted
cursor resources return 404; hidden scan positions are never returned as tokens.
The host deadline interrupts long scans with an error rather than a falsely complete page.

Search uses the delegated `SpiralLogsSearcher`, including native Sink ID filtering,
inclusive start/exclusive end nanoseconds, exact service, inclusive minimum severity
and literal case-sensitive body substring. The API defaults to 200 rows when omitted
and accepts up to 2,000. The Logs Explorer requests 2,000 rows by default.
The result identifies the pinned Catalog commit and exact Table version, with rows newest
first by the time each matched the window.
Each row includes its stable RowID as a decimal string. The result reports row or
response-byte truncation, preserves unsigned timestamps as the generated decimal-string
wire type, and renders correlation IDs as lowercase hex. The internal conservative
4 MiB response budget is followed by an actual generated-object serialization size
check; the wire response also stays below 4 MiB and stops before an oversized next row.
There is no total count, cursor/tail/cache or hard scan-byte ceiling.

The public error mapping is 401 for invalid credentials, concealed 404 for missing or
denied resources, 409 for CAS/conflicts, 400 for supplied validation errors, 503 for
storage/dependency/configuration failures and 504 for deadlines. Persisted corruption
is a server failure, not a client validation error. Raw SDK bodies, headers, credentials
and telemetry values are never included in these error shapes.

## Inspecting a log's OTLP payload

`getLogOtlp` (`POST /api/sinks/{sink_id}/logs/otlp`) takes the search response's Catalog
commit, Table version, and selected RowID. It rechecks current delegated access and resolves
the sink's configured path at the supplied commit. The path must bind the expected Table
and version. A native sink predicate and the exact RowID select the row. Missing and denied
resources share the same 404 response.

The read projects the stored record, Resource and InstrumentationScope protobufs and both
schema URLs. The app decodes the known fields into OTLP JSON, preserving typed values and
absent versus present-empty messages. It bounds stored payloads at 1 MiB and serialized
responses at 4 MiB. Deeply nested or oversized details return `QueryBudgetExceeded`.
Original export framing and unknown protobuf fields are outside the stored representation.

## Local qualification

```sh
cargo test -p o11y control::tests
cargo clippy -p o11y --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc -p o11y --no-deps
```

The control tests start uniquely named, owned PostgreSQL 17.6 containers, migrate the
committed state SQL, and remove only their immutable container IDs. The real generated
O11y client calls the generated router and real backend. Public generated SDK objects
and HTTP clients talk to explicit loopback Authz/Apps/Catalog/Table fixtures. Tests
cover two delegated users, authorization before pagination, visible cursor behavior,
hidden/missing equivalence, concurrent CAS, retained old configuration, old-destination
write denial, idempotent existing creation parameters, cross-installation collisions,
legacy bindings, metrics enable/CAS/retry/denial, exact numeric wire codecs, final
JSON byte bounds, selector validation and dependency/corruption failures without
partial success.
These fixtures do not claim deployed delegated-user qualification, new-Table creation
fault injection or live HTTP search execution. Those remain opt-in service/browser
integration work; this change creates no cloud resources or deployments.

## Resource string columns

The generated `listLogResourceColumns` and `configureLogResourceColumn` operations address
`/api/sinks/{sink_id}/logs/columns` and its named column. Reads return at most sixteen
revision-owned definitions plus the checked Table/version. PUT takes the expected sink
revision and one exact resource attribute key. Names occupy the `attr_` namespace, with a
lowercase letter after the prefix and lowercase letters/digits/underscores afterwards,
up to 64 bytes. Keys are nonempty and at most 1,024 UTF-8 bytes; whitespace is significant.
Names and keys are unique within the configuration. This first projection supports strings.

A new column is nullable native UTF8. Compatible existing columns can be adopted explicitly
for future writes. Missing or non-string attributes become null; empty strings remain
present. Duplicate occurrences of a selected resource key reject that export. Indexed OTLP
keys/values are not resolved by this projection. Original typed OTLP data is retained.

Definitions belong only to immutable app revisions. Arbitrary Arrow field metadata does not
survive the current native schema conversion and is never used as configuration. The logs
processor UUID is derived from the complete canonical definition set; the runtime obtains
that set from the exact retained revision whose snapshot was authenticated.

The operation checks current visibility and logs Table write authority, then publishes a
schema successor through public SDK `alter_schema` and Catalog commit before retaining the
new PostgreSQL revision. This is two operations with ordinary conflicts and ambiguous
failures, not a cross-store transaction. A failure or PostgreSQL CAS conflict can leave a
nullable unconfigured column; old revisions keep filling it with null and a fresh-revision
retry can adopt it. A matching definition is idempotent, but still requires current write
authority. Existing definitions cannot be rebound to another key.

Configuration applies to requests admitted with the new immutable revision. Earlier in-flight
requests may still use the old definition set. No global cutover, automatic historical
backfill or historical-value provenance is asserted by configuring/adopting a column. The
entire operation has a 20-second deadline including authentication, schema and state work.
The [UI](log-resource-columns-ui.md) performs explicit reads/writes and manual conflict refresh;
only generated app calls disable transport retries, without changing public SDK OAuth.
