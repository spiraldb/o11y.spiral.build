# Agent guidance

## Work ownership

The implementation plan is [Epic #1](https://github.com/spiraldb/o11y.spiral.build/issues/1).
Use its native Task sub-issues for scope, dependencies, acceptance and progress. Claim the
owning issue before changing code. Do not add repository plan files or generated work boards.

Use an isolated branch/worktree per task. One integration owner controls shared contracts,
root manifests and lockfiles, migration numbering, Compose and integration into
`feat/installed-observability`. Coordinate those changes rather than resolving them independently.
Never create an alternate Cargo target directory to evade lock contention.

The Python logs/GCP implementation is a historical prototype, not the new app architecture.
The reviewed prototype is preserved on `archive/prototype-review-20261107` at `c755dc8`.
Do not merge its daily-table, static-query-token or three-application design into the new app.
Read README.md for implemented behavior and DESIGN.md for accepted architectural boundaries.
Source files own current crate/API inventories.

## Explicit user instructions

Preserve these instructions in issue/PR handoffs:

- Implementation agents for this effort use Sol 6.1 at Medium reasoning or lower, as requested
  by the user on 2026-11-07. Preserve this model/effort constraint when delegating or handing off.

- The user clarified on 2026-11-07: production-grade usability and showcasing Spiral take
  priority over stronger semantics than established observability products. Use conventional
  at-least-once delivery with documented duplicates, bounded queues, retries and failure limits.
  Prioritize install -> configure a sink -> send telemetry -> explore it. A separate broker,
  app publication journal, stale-writer fencing or cross-store recovery protocol is not a
  prerequisite for synchronous publish-before-ack intake. Add these only for a concrete need.
- The user clarified on 2026-11-08: prefer Vortex-native columnar layouts, encodings,
  compression and statistics for observability. Keep useful query/aggregation fields native
  rather than relying only on opaque protobuf columns. Custom encoding/layout/compressor or
  aggregate-statistic extensions are in scope when measurements justify them, with reusable
  implementation in Spiral/Vortex and app access through public APIs. The reported 10x versus
  Parquet is a workload hypothesis, not an established app performance claim. Follow the
  platform benchmark procedure before making speed/cost claims; paid runners still need approval.
- No GCP deployment before Monday, 2026-11-09, and renewed user login. Local validation and
  preparing deployment artifacts are authorized; passing a local test is not cloud qualification.
- Orb Docker integration is authorized. Spiral Organization test Projects/installations may be
  used with unique run names, bounded load and cleanup limited to resources created by the run.
  Do not alter unrelated Organization resources.
- Local Cargo/uv source dependencies are authorized during development. Pin the Spiral source;
  migrate to released dependencies before claiming a standalone release. Linux builds must not
  consume macOS native artifacts or assume a host symlink is in the build context. The Rust
  build now uses the published Spiral crates; the pinned source serves the contract generator
  and Spiral fixtures.
- The standard telemetry path is OTel SDKs -> stock Collector -> OTLP. The hosted smoke
  test keeps synchronous publication before acknowledgment. Use stock `oauth2client`
  with a mounted Workload RSA PEM for Collector credentials and keep token-file helpers
  confined to historical qualification fixtures. For buffered logs, qualify native
  Spiral segment acceptance on a single Table on main before switching the US-East
  mirror. The app proposes its Tables' fold and maintenance Automations through Spiral
  Actions for the user to approve; Spiral creates them with the user's authority. Drain
  already accepted Pub/Sub messages before retiring the previous pilot worker.
- The app proposes its Tables' fold and maintenance Automations through Spiral Actions for
  the user to approve. It still runs no compaction/maintenance scheduler and holds no
  first-party Task permissions.
- Schema evolution and cheap column appends are first-class. Enrichments use additional Tables
  and aligned column access. Qualify supported public APIs rather than replacing these with
  raw-data rewrites or silently claiming a generic join is the aligned path.

- The user decided on 2026-12-19: o11y runs on Cloudflare and Spiral with no server of its own.
  The goals are easy global operation by Spiral, a fork that deploys with `wrangler deploy` on
  no particular cloud, and customer setup that is one endpoint for any OTel SDK or stock
  Collector. An app Worker serves the page and session; a separate intake Worker takes OTLP
  and ingests through the Spiral SDK's WebAssembly build without a forced hop through the
  hosted ScanDAL. Cloud Run, the nginx image, the Rust HTTP host and PostgreSQL are retired in
  the order DESIGN.md's Deployment section gives. The Worker deploys from CI only.

## Core scope clarification — 2026-11-08

The user clarified that the near-term deliverable is a relatively small core application
that demonstrates Spiral's power. Broad SaaS replacement is the long-term direction, not a
requirement to implement every epic feature now. Prioritize a coherent install -> configure
sink -> send standard telemetry -> explore flow and consolidation of the current application.
Do not resume alerts/notification/recording/Grafana feature expansion merely because planned
subtasks exist. Already implemented extras can be evaluated separately; this does not authorize
removing them without considering the core application and the user's subsequent direction.

Observability-specific behavior belongs in this application permanently: OTLP mapping,
log/trace/metric semantics, compatibility adapters, observability UI and alert behavior.
Use and improve reusable platform primitives for identity, storage, generic ingestion,
execution, lifecycle, limits and extensibility. The application can become smaller over time
as those primitives improve; moving domain behavior into Spiral to reduce app size is not the
goal. Keep this boundary in issue and agent handoffs.

## Contracts and platform boundaries

Every app-owned HTTP API is defined in `contracts/` using Spiral contract IR. Generate Rust
models/service/server/client and TypeScript bindings. Never hand-write duplicate wire DTOs,
manual JSON endpoint clients or UI-specific platform routes. OTLP and OAuth retain the wire
shapes prescribed by their specifications. Shared internal interfaces are versioned and owned.

Reuse the public Spiral TypeScript packages for supported platform and UI capabilities. Use `@spiraldb/react` theme/controls and appropriate resource or visualization components; use `@spiraldb/sdk` when platform access is needed. Keep the app-specific generated `@o11y/api` client for app-owned routes. Do not substitute private Studio packages, add unused SDK dependencies, or use an installation credential for interactive requests. The page renders through `@spiraldb/appkit`'s `SpiralApp` and uses seven-day HttpOnly sessions. The app's Cloudflare Worker (`apps/worker`) owns OAuth code exchange with PKCE, refresh and revocation, serves appkit's `/session` contract, verifies the expected Application and current user/installation, and attaches the same delegated credential to the platform and app API requests it relays. The Rust HTTP host holds no browser session; it verifies the bearer it receives. Keep using the public SDK and React components with the same-origin transport.

Use public Spiral SDK/service contracts. Do not call private engine internals, invent privileged
service identities, or make lower platform services call higher services through callbacks.
New platform dependencies require their owning service's architectural review.

An interactive query uses user authority intersected with the active installation. It cannot
fall back to a broader installation token. Producers use exactly one app audience, Spiral's assigned
`<stack API>/apps/<app_id>` or the legacy application origin, and have ingestion authority only
for sinks that currently allow their Workload and match their installation/Organization;
their credentials cannot query data. Background roles use renewable installation
authority. Verify exact audience, issuer, signature, lifetime and allowed producer/installation.

Resource denials conceal existence with the same public shape as a missing resource. Authorize
cache hits, cursors and derived-data access too. Do not persist reusable credentials in queue
envelopes or configuration exports.

## Data and durability

Use stable customer-owned Tables. Time/shard layout is physical organization, not a new Table
per day, host, metric or series. Preserve lossless OTel types, timestamps, identity and provenance.

Accepted envelopes freeze destination, sink/config revision and processing version. Changing a
sink cannot reroute old backlog. Intake success requires the tested durable acceptance boundary.
For JetStream, file backing and PubAck alone do not establish crash-safe persistence; pin and
verify fsync, capacity, retention and replication behavior. Never expire/evict uncommitted
acknowledged records to make room for new traffic.

Start with bounded synchronous publication and acknowledge after the public SDK confirms the
commit. An ambiguous response may cause a Collector retry and duplicate delivery; document that
at-least-once behavior rather than making deduplication a prerequisite. For any later asynchronous
accepted-backlog mode, checkpoint only after committed publication and define its recovery
limits. A PostgreSQL lease does not fence an in-flight Spiral commit; do not claim it does.

Preserve current authority during replay. Suspension pauses unpublishable backlog; do not silently
drop accepted data or bypass revoked permissions. Separate producer retries from consumer replay.
Do not claim end-to-end exactly-once delivery.

A log's time is nonzero event time, then observed time, then app ingestion time. Ingest stores
it once, in the `timestamp` column; window filters, histograms and ordering read only that
column, never a recomputation from the clocks. Keep all three original fields and mark the
chosen source; never rewrite an unknown original timestamp. All-zero clocks store a null
timestamp and stay outside time-window searches, as do rows written before the column existed. See
[log time and native predicates](docs/storage-adapter.md#bounded-delegated-log-search).

Filter before limits/top-k/aggregation. Query limits, incompleteness, source frontiers and freshness
are explicit. Missing/stale/unavailable enrichment is not automatically a negative match.
Never average percentiles or blindly double-add retried delta metrics.

Table policies, logical expiry, buffer trimming and physical reachability-aware reclamation have
different contracts. Never directly delete Spiral object paths or use an age-only bucket rule.
Do not initialize the SDK's desktop disk cache in hosted query workers. Any hosted serving
facility must have explicit ownership, bounds, source versions and authorization isolation.

## Validation

Use scoped Rust checks/tests during iteration; format changed Rust and run scoped clippy for
nontrivial changes. Regenerate contracts and run `python3 scripts/contracts.py --check`.
Run TypeScript typecheck/tests/build for UI/client changes. `just` lists the recipes; each CI
job runs one `just ci-<job>` recipe ([CI and deploys](docs/ci.md)). A new file must be claimed
in `tools/ci/jobs.toml` by the jobs that read it.

Database tests use containerized PostgreSQL with committed app migrations, never SQLite or a
hand-written alternate test schema. Integration uses real local Spiral services or explicitly
configured test resources. A passing fake does not qualify SDK/server behavior.

Add tests for meaningful semantics and failure boundaries, not reversible cosmetic changes.
Report exact commands, source/SDK/service versions and unsupported behavior. Distinguish source,
released package, deployed service, local integration and production qualification.

No unmeasured capacity/latency/price claims. Do not dispatch paid platform benchmark runners
without approval. App estimates are not authoritative bills. No external notification sends
during tests without an explicitly configured authorized destination.

Before committing, inspect the diff for secrets, accidental generated drift and unrelated changes.
Use `TODO(name):` if a TODO is necessary; do not add FIXME markers.
