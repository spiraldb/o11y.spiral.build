# Observability application architecture

This is the accepted target architecture for the clean-sheet application. It describes
boundaries and invariants, not shipped capability. Implemented behavior is recorded in
README.md and source. Delivery of keyless sink setup and browser reads is [Epic #156](https://github.com/spiraldb/o11y.spiral.build/issues/156).

## Platform and application

Spiral owns identity, authorization, durable data resources, execution, lifecycle management
and authoritative accounting. The application owns telemetry semantics, routing and processing
policy, observability queries, rules and the operating experience.

The application has three parts, all deployed to Cloudflare (see [Deployment](#deployment)):

- **The app Worker** serves the page, signs people in and holds their session, and relays the
  page's Spiral requests with their token. It holds the installation credential and makes the
  calls that need it, and serves o11y's contract API.
- **The intake Worker** accepts OTLP from customers' SDKs and stock Collectors, projects it into
  the sink's Tables and ingests it as the sink's producer Workload before it answers.
- **The web app**, in TypeScript/React on `@spiraldb/sdk`, `@spiraldb/react` and
  `@spiraldb/appkit`. It reads telemetry from the browser with the signed-in user's authority.

The intake keeps no queue for these sinks: a stock Collector's queue and retries are the buffer.

The goal is a useful production-grade application that demonstrates Spiral, with conventional
observability delivery semantics. The user explicitly prioritized this over stronger guarantees
than established products. Add infrastructure and stronger guarantees only when a concrete
product need justifies their cost.

## Deployment

Accepted on 2026-12-19. The app runs on Cloudflare and Spiral, with no server of its own to
operate. The goals, in order: Spiral operates it globally with little effort; a fork deploys
it with `wrangler deploy`, a few secrets and its own Spiral Application, on no particular
cloud provider; a customer sets it up by approving a sink and pointing any OTel SDK or stock
Collector at one endpoint. Customers run no image of ours.

- **Two Workers.** The app Worker answers the page's hostname; the intake Worker answers its
  own intake hostname. They are separate so that a browser deploy cannot break intake, each has
  its own limits, and intake cost is visible on its own. One repository and one deploy job
  ships both from the same commit.
- **Spiral does the heavy lifting.** Identity and Workload trust, Tables and commits, the
  customer's object storage, ingestion's buffering and folding, and query execution are
  Spiral's. The Workers hold only what is o11y's: the session, the OTLP projection, sink setup
  and the contract API.
- **No forced hop through the hosted ScanDAL.** The intake writes with the Spiral SDK's
  WebAssembly build, which embeds the ScanDAL engine, straight to the sink's object storage
  and Spiral's commit API. Reads use the hosted ScanDAL where its caching and shared compute
  pay off, and may run the embedded engine where they do not. A Cloudflare-hosted ScanDAL would
  change only the configured endpoint.
- **Rust where the projection lives.** The intake Worker and the contract API are Rust compiled
  to WebAssembly, reusing the OTLP projection and the generated contract server. The session
  code stays TypeScript, shaped to move into the shared app template.
- **OTLP over HTTP.** Hosted intake accepts OTLP/HTTP (protobuf and JSON). A producer that
  only speaks gRPC sends through a stock Collector.
- **App state.** Spiral holds sink state (see [Installation and sinks](#installation-and-sinks)).
  State Spiral does not hold is kept per installation in Durable Objects, not in a database
  the app operates.

Moving there retires the Cloud Run service, its nginx web image, the Rust HTTP host and
PostgreSQL. The order: the app Worker takes the hostname
([spiraldb/spiraldb#11969](https://github.com/spiraldb/spiraldb/issues/11969)); the intake
Worker takes OTLP, measured first for CPU and memory per batch and for the ingest round trip;
the contract API and app state move into Workers; PromQL evaluation finds a home that is not a
long-running server. Until then the Rust service on Cloud Run serves the contract API and OTLP
behind the app Worker.

## Installation and sinks

One app is installed once per customer Organization. It may configure multiple named sinks in
approved Projects. A sink is a set of signal Tables in one Project, the producer Workload that
writes them and the Automations that fold and maintain them.

Sources and destinations are distinct. Customers configure telemetry behavior rather than
cloud topics, object paths or worker instances. Destination Tables remain customer-owned and
usable by independently authorized SDK clients, other apps and forks.

Spiral holds a sink's state. One approved Action creates its Tables, Automations and producer
Workload, and the Catalog names them, so the app keeps no configuration store of its own.
Resource-column mappings live in the log Table's schema: a native column named
`resource.<attribute key>` holds that resource attribute, so the intake reads mappings from
the column names it writes against. Names are the one part of a field Spiral stores verbatim.

The Action carries the Workload's Project and, optionally, a suggested identity and a note
on where the Collector runs. The person approving it chooses the identity the Workload trusts in
Studio's trust form, so the trust policy is written under their authority, never the app's.
Setup then generates a stock Collector configuration from the trust policy the Action returns.
No key or secret is created.

## Authority

The app's Worker uses authorization code with PKCE and the app's Spiral client registration,
authenticating with `private_key_jwt`. It verifies the expected Application, current user and
installation. A sealed HttpOnly cookie holds the access credential and rotating grant for up to
seven days from sign-in; the Worker refreshes it while serving and answers `@spiraldb/appkit`'s
`/session`. [The Worker](apps/worker/README.md#session)

Interactive reads use delegated user authority intersected with the active installation. The
browser holds no credential: the Worker attaches the person's token to the requests it relays.
The one exception is a visitor's read of a demo Project. The Worker exchanges the app's
installation in Spiral's own Organization for a token restricted to that one listed Project
and to read scopes, and refuses any other Project. A visitor's request cannot reach the
installation's broader authority. [Demo reads](apps/worker/README.md#demo-reads)

A sink's producer Workload may only ingest into Tables of the sink's Project: append segments
and read the schema that needs, never read rows. Sinks get a dedicated Project. It trusts the
customer's platform identity, so Collectors authenticate keylessly. Its endpoint accepts two
credential forms, chosen by the endpoint path rather than by inspecting the token:

- **Platform token (default).** The stock Collector attaches its platform's OIDC token
  (`googleclientauth` with `token_type: id_token`, or `bearertokenauth` reading a projected
  token file). The intake exchanges it at Spiral's token endpoint with the JWT-bearer
  grant for the sink's Workload, caches the result until near expiry, and writes with it. It
  never decodes the platform token; Spiral verifies it.
- **Spiral token (alternative).** The Collector obtains a Spiral token itself with
  `oauth2client` and a registered private key, and the intake writes with it
  unchanged. This suits Collectors with no platform identity.

The intake therefore receives credentials Spiral would honour directly. That is why
each producer Workload is dedicated to one sink and may only ingest: whoever operates the
endpoint, including a fork's operator, can at most add telemetry to that sink's Project.

Installation credentials stay in the app Worker, which uses them only to propose and
read Actions, after checking the signed-in user's access.

These authorities are not interchangeable. A producer Workload grants no query access.
Checking a user's identity does not authorize serving their request with broader installation
credentials. Cache/cursor/derived-data reads must obey the same rules as direct reads.

Privileged Project/Workload setup stays under human authority through Spiral/Studio.
Uninstalling the app stops its interactive and installation access. Producer Workloads and
Tables are customer resources: uninstalling does not revoke or delete them.

## Ingestion and publication

The standard customer path is OTel SDKs -> a stock Collector -> the intake Worker -> Spiral.
The intake projects each request into the sink's signal Tables' rows and persists them with
`Table::ingest`, as the sink's Workload, before it responds. It takes the destination and
credential from each request, so one tenant's data and credential never mix with another's,
and it submits no Tasks: the producer Workload may only ingest.
A platform Automation folds accepted segments into `main`. The customer Collector's persistent
export queue and retry machinery are the buffer; a customer who needs durability across hosts
configures its file storage.

The app proposes each sink Table's fold and maintenance Automations as a Spiral Action; the
user approves it in Studio, and Spiral creates them with the user's authority, named after the
Table so that approving again is idempotent.

Use conventional at-least-once delivery. A timeout after a successful commit can cause a retry
and duplicate telemetry. Document signal-specific duplicate behavior; exactly-once delivery
and global stale-writer fencing are not release requirements. Never acknowledge a failed or
merely in-memory write.

Prepare columnar batches within bounded concurrency and respect actual publication conflicts.
Spiral's ingestion owns buffering, admission and publication capacity; the app does not build
a competing ingestion platform. The projection from OTLP to rows is the application's: the
exporter owns it, with golden fixtures shared with the read paths.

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

Typed log search/tail, metric range and trace lookup run in the browser through
`@spiraldb/sdk`'s ScanDAL client with the user's delegated authority. Filters precede
limits/top-k/aggregation. Results expose freshness, source frontiers, limits and
incompleteness. Accepted versus committed tail visibility and reconnect behavior are explicit.

PromQL is a metrics adoption surface, with independent semantic qualification. LogQL/TraceQL
compatibility is optional and bounded. Parser reuse alone is not execution compatibility.

The native experience covers installation/setup, sinks, health/usage, logs, charts and trace
waterfalls with cross-signal links. Recording rules, alerts, silences and durable notifications
are operational product capabilities that the app evaluates. It does not use first-party
Tasks as a generic scheduler.

Grafana uses a native data source and may become a separate general Spiral Application.
Its authority is delegated-user access or an explicitly configured shared read-only Workload
credential. Dashboard permissions are not a substitute for resource authorization.

## Serving and accounting

Measure exploratory scans, repeated dashboards/rules and selective point/series access
separately. Use appropriate layouts, rebuildable indexes and bounded memory serving.
Version/frontier and effective authority belong in cache identity; recheck current grants.

ScanDAL owns query and write admission and scaling in the shared cell. Spiral provides
authoritative usage; the app labels its estimates. Existing canonical-byte and pinned-capacity
pricing decisions apply, with retry, cache, maintenance, alert and failure accounting resolved
before billing.

## Portability and validation

A fork registers its own app, origins and identities, deploys the two Workers to its own
Cloudflare account and runs on public Spiral interfaces.
No original operator IDs or private service privileges are required. Customers run the stock
contrib Collector. Every part builds from public packages, the Rust SDK and contract runtime
from crates.io and the npm packages; no part needs a Spiral source checkout.

Validate real local services, independent SDK reads, correlated three-signal traffic,
authorization negatives, crash/replay/ambiguous publication, schema/enrichment changes,
maintenance and measured mixed load. Distinguish local evidence from deployed capability.
Orb does not establish multi-zone durability or production p99s.

No GCP deployment before Monday, 2026-11-09, and renewed login. Authorized Spiral Org fixtures
must be bounded, uniquely named and cleaned up without touching unrelated resources.
