# Observability application architecture

This is the accepted target architecture for the clean-sheet application. It describes
boundaries and invariants, not shipped capability. Implemented behavior is recorded in
README.md and source; delivery and unresolved decisions belong to
[Epic #1](https://github.com/spiraldb/o11y.spiral.build/issues/1) and its native tasks.

## Platform and application

Spiral owns identity, authorization, durable data resources, execution, lifecycle management
and authoritative accounting. The application owns telemetry semantics, routing and processing
policy, observability queries, rules and the operating experience.

Use public SDKs and generated service bindings. Installing the app is not currently a general
hosting entitlement: portable app workers can run externally until platform hosting exists.

The implementation uses Rust backend roles, a TypeScript/React UI and stock OpenTelemetry
Collectors. Roles can share one deployment initially and scale separately when required.
Reuse established ecosystem components where doing so preserves protocol/query semantics.

The goal is a useful production-grade application that demonstrates Spiral, with conventional
observability delivery semantics. The user explicitly prioritized this over stronger guarantees
than established products. Begin with the install, sink configuration, ingest and exploration
loop. Add infrastructure and stronger guarantees only when a concrete product need justifies
their cost; advanced buffered ingestion is not a prerequisite for that loop.

## Installation and sinks

One app is installed once per customer Organization. It may configure multiple named sinks in
approved Projects. A sink identifies accepted signals, authorized producers, destination
resources, processing/routing policy, budgets, freshness and lifecycle settings.

Sources and destinations are distinct. Customers configure telemetry behavior rather than
cloud topics, object paths or worker instances. Destination Tables remain customer-owned and
usable by independently authorized SDK clients, other apps and forks.

Configuration is revisioned and exportable. PostgreSQL is an initial replaceable configuration store. It can hold publication state if asynchronous ingestion later needs it.
Installation-associated platform state remains an
upstream capability. Secret values are references rather than exported configuration fields.

## Authority

The backend uses authorization code with PKCE and the public Spiral client registration.
It verifies the expected Application,
current user and installation, and forwards the same delegated access credential for interactive
platform calls. Sealed HttpOnly cookies hold the access credential and rotating grant for up to
seven days from sign-in. Browser tabs coordinate renewal and logout. [Web session configuration](apps/web/README.md#seven-day-httponly-cookie-sessions)

Interactive requests use delegated user authority intersected with the active installation.
Collectors use short-lived application-audience Workload credentials, checked against the sink's
allowed producer identities and the Organization of its installation. Intake also checks the
current installation grant. Background workers obtain renewable installation credentials, which
Spiral uses to enforce current installation authority on platform calls.

These authorities are not interchangeable. A signed ingestion token grants no query access.
Checking a user's identity does not authorize serving their request with broader installation
credentials. Cache/cursor/derived-data reads must obey the same rules as direct reads.

Privileged Project/Workload setup stays under human authority through Spiral/Studio.
Existing setup callbacks provide navigation context; the app verifies real grants afterward.
Suspension/uninstall stops new admission and pauses work that lacks current authority.
Acknowledged backlog requires explicit disposition, never an accidental expiry policy.
Customer Tables are not deleted merely because the app is uninstalled.

## Ingestion and publication

OTLP intake validates authority, protocol and budgets, then writes through the
public Spiral SDK. Resolve one sink snapshot for the request. For any signal Table
whose fold the state database records, persist the projected rows with `Table::ingest` before
acknowledging. Each segment belongs to the resolved Table and carries the admitted
revision in its rows. A platform Automation folds accepted segments into `main`.
Other destinations acknowledge after synchronous Catalog publication.

An installation cannot create Task Triggers. The app proposes each sink Table's fold and
maintenance Automations as a Spiral Action; the user approves it in Studio, and Spiral creates
them with the user's authority, named after the Table so that approving again is idempotent.
The app records the folds an approved request reports. Actions accepts only installation
callers, so proposing and reading a request is the one interactive use of installation
authority, made after checking the signed-in user's access to the sink.

The standard customer path is OTel SDKs -> stock Collector -> an OTLP endpoint. Reuse the
Collector's bounded persistent export queue and retry machinery. Its local queue is not a
replicated regional acceptance service. The receiver acknowledges only after qualified durable
Spiral publication or qualified backend append; an in-memory handoff is insufficient.

A separate backend broker is optional, justified by asynchronous publication, backlog and
availability requirements. Managed Spiral ingestion is the target owner of that capability.
The current NATS JetStream local profiles are qualification experiments, not a customer
protocol or a settled production dependency. Any chosen buffer must qualify file persistence,
fsync, replication, capacity and retention. Unpublished acknowledged records must not expire
or be evicted. No broker-specific app adapter is required merely because the harness exists.

Use conventional at-least-once delivery. A timeout after a successful commit can cause a retry
and duplicate telemetry. Document signal-specific duplicate behavior; exactly-once delivery,
app-level reconciliation of every unknown outcome and global stale-writer fencing are not
release requirements. Do not acknowledge a failed or merely in-memory write.

Prepare columnar batches within bounded concurrency and respect actual publication conflicts.
Any future backend buffer checkpoints only after committed publication and documents its
recovery limits. Consumer leases do not fence an old in-flight Spiral commit. Reuse managed
Spiral buffering/publication capabilities as they become available rather than building a
competing ingestion platform in the app.

## Tables, schemas and derived data

Use stable logical Tables per actual ownership/schema/retention policy. Time and shard
organization belongs beneath the resource model, not in daily/per-host/per-series Tables.

Logs retain typed OTel fields, attributes, resource/scope identity, event/observed/ingest time,
severity/body and trace/span correlation. Traces retain spans, events and links with native
trace-ID/time/service predicates; add a rebuildable selective index or summary only when
measured work requires it. Metrics retain canonical
series identity, typed points and mergeable rollups with explicit temporality, resets,
histograms, exemplars, duplicates and staleness behavior.

Preserve original attributes and promote useful columns with native schema evolution and
cheap column appends. Backfills must preserve old snapshots and correct nulls for unfilled
fragments without rewriting existing raw columns.

Enrichments use additional source-aligned Tables with exact source frontier, definition version
and coverage. Missing, stale, fresh-null and unavailable are distinct states. Maintenance must
preserve row identity/cardinality and existing enrichment values without rerunning expensive
producers. Aggregate rollups that change cardinality remain separate derived data.

Consume supported public APIs and qualify the installed source/service pair. The target
additional-Table enrichment representation must not be confused with older private-resource
APIs or silently emulated by a generic join.

The app proposes its Tables' fold and maintenance Automations through Spiral Actions for the
user to approve; it still runs no maintenance scheduler and holds no Task permissions. Logical
expiry, buffer trimming and safe physical reclamation are separate. Do not delete objects
behind Spiral. A visible query cutoff alone does not establish bounded physical storage.

## Vortex physical design

Favor the platform's native Vortex columnar path for observability. Canonical storage exposes
useful identity, time, service, numeric and distribution fields as typed columns so native
filtering, compression and statistics can work on them. Official protobuf columns preserve
known OTLP attributes/events/links/context; they are not a substitute for the native fields
needed by common queries. Schema evolution and cheap column appends let additional useful
fields be promoted without rewriting raw telemetry.

Physical design is workload-specific: time/service locality for logs, trace-ID and time access
for spans, and series/time plus typed numeric/histogram arrays for metrics. Evaluate existing
encodings, layouts, compressors and statistics before adding a separate index or datastore.
Custom Vortex encodings/compressors, layout choices and aggregate statistics for zones,
footers or Arbor are valid options when measurements justify them. Keep reusable extensions
in Spiral/Vortex and expose supported controls through public platform APIs; app code must
not edit manifests, import private engine internals or install upward service callbacks.

Statistics used to skip data must be exact or conservative for their source/version and remain
valid across append, schema/enrichment column additions and maintenance. Unknown or stale
statistics cannot justify dropping possible matches. New aggregate states need correct merge
semantics; histogram/quantile handling must not average percentile outputs.

Compare representative native/Vortex and Parquet workloads using the platform's benchmark
procedure, recording correctness, cold/warm behavior, bytes scanned, pruning, compression,
write/maintenance work and latency. The reported 10x observability advantage is a hypothesis
to test, not a product claim. Performance work and public layout controls are tracked under
[Epic #1](https://github.com/spiraldb/o11y.spiral.build/issues/1) and the owning platform
[layout task](https://github.com/spiraldb/spiraldb/issues/9780).

## Queries and experience

Typed log search/tail, metric range and trace lookup APIs serve the native UI. Filters precede
limits/top-k/aggregation. Results expose freshness, source frontiers, limits and incompleteness.
Accepted versus committed tail visibility and reconnect behavior are explicit.

PromQL is a metrics adoption surface, with independent semantic qualification. LogQL/TraceQL
compatibility is optional and bounded. Parser reuse alone is not execution compatibility.

The native experience covers installation/setup, sinks, health/usage, logs, charts and trace
waterfalls with cross-signal links. Recording rules, alerts, silences and durable notifications
are operational product capabilities. These app workers do not use first-party Tasks as a
generic scheduler.

Grafana uses a native data source and may become a separate general Spiral Application.
Its authority is delegated-user access or an explicitly configured shared read-only Workload
credential. Dashboard permissions are not a substitute for resource authorization.

## Serving and accounting

Measure exploratory scans, repeated dashboards/rules and selective point/series access
separately. Use appropriate layouts, rebuildable indexes and bounded memory serving.
Version/frontier and effective authority belong in cache identity; recheck current grants.

Do not initialize desktop SDK disk caches in hosted workers. A shared/disk-backed hosted
serving facility requires explicit ownership and qualification rather than a hidden workaround.

The hosting platform controls HTTP request concurrency and scales the API instances.
Scandal owns native query admission and scaling in the shared cell. App budgets cover
tenant ingestion, queue growth, local evaluation, tail subscriptions and cardinality.
Spiral provides authoritative usage. The app labels its estimates. Existing canonical-byte and pinned-capacity pricing decisions apply, with retry,
cache, maintenance, alert and failure accounting resolved before billing.

## Portability and validation

A fork registers its own app, origins and identities and runs on public Spiral interfaces.
No original operator IDs, private service privileges or proprietary collection agent are required.
Local source dependencies are temporary and must have a standalone release path.

Validate real local services, independent SDK reads, correlated three-signal traffic,
authorization negatives, crash/replay/ambiguous publication, schema/enrichment changes,
maintenance and measured mixed load. Distinguish local evidence from deployed capability.
Orb does not establish multi-zone durability or production p99s.

No GCP deployment before Monday, 2026-11-09, and renewed login. Authorized Spiral Org fixtures
must be bounded, uniquely named and cleaned up without touching unrelated resources.
