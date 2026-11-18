# Installed observability domain contracts

`o11y-model` defines version 1 internal boundaries used by configuration, intake,
buffer, publication and query adapters. These are Rust domain interfaces, not a
second HTTP schema. App HTTP objects remain generated from `contracts/`; OTLP
retains its specified protobuf shape. The crate implements invariant checks and
pure state transitions. It supplies no durable store, credential verifier, queue,
Spiral publisher or working query service.

The source dependency is Spiral `60ab1a75bc127431fae15b66634251327e83536c`.
The model consumes public SDK IDs and `SavedCommit` with default SDK features
disabled. It neither loads a query engine nor initializes a desktop disk cache.
Source dependency use is development evidence; released dependency packaging
remains [spiraldb#9828](https://github.com/spiraldb/spiraldb/issues/9828).

The buffer, publication-ledger and checkpoint interfaces are optional foundations for a future
asynchronous mode. The initial app uses bounded synchronous publication before acknowledgment
and ordinary at-least-once retries; it does not need to implement those interfaces. Unknown
commit responses may produce duplicate telemetry on retry. See [the design](../DESIGN.md).

## Installation, revisions and admission

One `InstallationScope` identifies the Organization's installation of the App.
It owns multiple sinks. Platform Organization, installation client, user,
Workload, Table and commit identities use public SDK types; sink IDs/revisions
reuse generated app contract objects. A globally unique Table ID determines its
Project, so configuration does not carry a second, potentially disagreeing
Project ID. Adapters resolve ownership through authorized public resource reads.

`SinkRepository::current` returns the active configuration and mutable lifecycle.
`retained` returns the immutable revision selected by a `SinkReference`, including
after sink deletion. A revision freezes each signal's stable customer-owned
Table and schema/processor versions. Changing destinations or redaction policy
creates a new revision; it cannot reroute or reprocess old accepted data.
Unknown signals fail validation. Separate signal destinations do not imply
separate App installations or daily/per-host/per-series Tables.

The repository adapter must retain a revision while any acceptance, backlog,
publication intent or recovery record references it. Reference acquisition must
be atomic with admission, or use an equivalent safe retention protocol. A read
then uncoordinated garbage collection is insufficient. A sink's removal never
implicitly deletes customer Tables or acknowledged backlog. Lifecycle and
retained snapshot lookup are separate from authority checks.

The trusted authentication adapter creates `VerifiedProducer` only after
signature, exact audience, issuer, expiry, active installation and allowed
Workload checks. The token audience is the app's assigned `<stack API>/apps/<app_id>` URL or the legacy
application origin; the verified producer
records the independently authorized installation and sink. It cannot be
converted into query authority. Admission validates budgets and applies policy
before constructing `AcceptedEnvelope`; only the admitted, redacted OTLP subset
is buffered. The envelope keeps lossless protobuf bytes and a non-secret producer
identity, operation ID and frozen revision reference. Credentials, original
rejected records and pre-redaction values must not be buffered. Payload-bearing
envelopes do not implement Debug. Adapters must also avoid logging their bytes.

`ContractVersion::V1` is an internal format discriminator. Persistence adapters
must encode a discriminator explicitly, reject unknown versions before reading
payloads and migrate deliberately. These types are not an implicit serde wire
format. Public `from_verified_claims` and `from_delegated_verification`
constructors are trusted adapter boundaries, not token verification routines.

## Durable buffer and exact ownership

`IngestBuffer::append` returns `DurableReceipt` only after the qualified durable
acceptance boundary. `AtCapacity` rejects new traffic; it cannot evict previously
acknowledged unpublished messages. JetStream file backing and PubAck alone do
not qualify OS-crash durability: the exact server version, fsync, replication,
capacity and retention settings still require failure testing.

`BufferScope` includes stream name, incarnation, routing partition and sink.
`BufferPosition` requires a positive sequence. `SourceSelection` requires one
scope and strictly increasing, nonempty exact positions. Positions 1 and 3 for
sink A do not authorize trimming position 2 for sink B. A recreated stream uses
a new incarnation, invalidating old cursors even if the name is reused.

Replay is exclusive after the supplied position, bounded by `max_messages`, and
restricted to the requested scope and cumulative `max_payload_bytes`. If even the
first pending envelope exceeds the byte budget, return Invalid rather than skipping
it; callers must choose a bound that can hold the admitted maximum envelope. An adapter validates `ReplayRequest`, ordered
page positions and each `BufferedEnvelope` against its retained snapshot and
receipt. Unknown revisions or versions pause replay; they never cause a skip.
It may return fewer messages or an empty page. This is not proof of source
completion or permission to advance a checkpoint.

`trim` takes a `Checkpoint`, not a sequence watermark. The buffer independently
loads and verifies committed store evidence, exact source membership and its
current incarnation before deleting messages. It deletes exact positions only;
a global purge-through-sequence operation is invalid for interleaved streams.
Calling `Checkpoint::from_committed` creates a candidate value, not durable
proof. Only the store's committed transaction authorizes trimming. Trim is
idempotent and happens after publication/checkpoint persistence, so a crash may
retain redundant buffer messages without losing data.

## Publication and recovery

`PublicationStore` is a durable ledger with unique app operation IDs, exclusive
source-message claims and compare-and-set revisions. An existing operation ID
with a different intent is a conflict. An old source message cannot be included
in a new operation while its previous publication remains uncertain. Workers
may prepare concurrently only where these claims and the platform's actual
publication conflict boundaries permit it.

The supported state flow is:

| State | Persisted meaning | Permitted next action |
| --- | --- | --- |
| IntentRecorded | Frozen source selection, sink revision and output identity | Prepare using retained configuration and current authority |
| Prepared | Exact SDK `SavedCommit` and Catalog operation identity retained | Persist InFlight before sending |
| InFlight | Dispatch might have begun, including a crash before sending | Publish the saved operation or recover that exact operation |
| Ambiguous | Outcome not known | Recover; do not make a replacement operation |
| RecoveryBlocked | Public capability prerequisite prevents safe recovery | Retain source/configuration and pause the lane |
| Committed | Verified exact output at an immutable Project commit | Persist checkpoint atomically, then trim exact messages |

`PublicationRecord::transition` validates ordinary state changes. `recover`
handles uncertain states explicitly. Neither a timeout nor takeover resets an
attempt to IntentRecorded. `PreparedOutput::from_frozen` captures
`FrozenCommit::save()` and its Catalog operation ID. Store adapters persist the
actual public `SavedCommit` with a supported serde format, not a reconstructed
app JSON publication request. It contains no reusable bearer credentials;
nevertheless its content may include customer data, so PreparedOutput Debug
omits it. The adapter verifies the frozen request's resources match the intent
before persistence. Output identity is an app correlation identity, not a claim
that arbitrary UUIDs become a platform idempotency API.

In the pinned SDK, `Project::resume_commit` validates a saved request;
`FrozenCommit::publish` reuses the operation published at most once by Catalog;
`recover` looks up that exact operation and validates its receipt. A recovery
result of None permits publishing the **same** saved operation again, including
when an older identical operation is still in flight. `SafeToRetry` means only
this reuse. `PublishError::Unknown` cannot trigger rebuilding the changes.
`BranchMoved` and explicit Conflict report that nothing published; a future
adapter can rebase only after recording that definitive outcome and safely
coordinating source ownership. Version 1 deliberately has no generic
replace-operation transition or pretend lease fence.

Store revisions and `WorkerLease` owner/epoch protect ledger mutations only.
The store checks lease scope, owner, epoch and expiry transactionally on CAS.
PostgreSQL cannot cancel an already dispatched Spiral request. Takeover must
recover old InFlight work and retain its saved operation before acting. Persist
Prepared before any dispatch and InFlight before starting external I/O. A
Committed CAS atomically stores its checkpoint. Source checkpoints cannot skip
earlier owned uncommitted messages. A stale worker may finish the same frozen
operation; it cannot create a new operation or overwrite ledger state.

Before each dispatch or recovery the adapter calls `ReplayAuthorizer` with the
retained destination and verifies the returned permit's reference, installation,
Table and expiry. It resolves renewable installation credentials and current
permissions. Suspension, uninstall, destination denial or missing retained
configuration pauses work. Expired/revoked producer credentials do not erase
accepted data and are not replay authority. No historical installation token is
stored in the envelope. Current authorization cannot retroactively fence I/O
already admitted by the platform.

Public API source inspection establishes available interfaces, not crash-tested
integration. The adapter must qualify save/resume/recover and at-most-once
semantics against the selected service pair, including lost acknowledgements,
restart, same-operation retry and stale workers. A lane that cannot prove this
must return Unsupported or RecoveryBlocked linked to its platform owner, and
must not advance checkpoints. There is no end-to-end exactly-once promise;
independent producer retries remain a separate duplicate problem.

## Queries and aligned enrichments

`AuthorizedQueryContext` records delegated **user intersected with installation**
authority and the authorized Tables. It has no producer/background authority
variant and no fallback conversion. Actual credentials remain in request-scoped
auth providers. Adapters refresh current grants for every request, cached result,
cursor continuation and derived-data read; `require_table` checks expiry and
explicit resource scope but does not replace server enforcement or revocation
checks. `QueryBudget` supplies nonzero result-row and scan-byte ceilings and an
absolute execution deadline. Query adapters enforce these throughout execution,
stop work when exhausted and propagate deadline/cancellation into transport calls.
Budget-limited results report Limited/PartialCoverage rather than Complete.
Unauthorized resources return the same NotFound shape as missing ones.

`QueryResult<T>` is a versioned boundary around each signal's typed domain batch.
Its exact `SourceFrontier` values identify immutable Table versions using the
public Catalog `VersionId` and Table IDs, not Project commit IDs. The executor
resolves the authorized resource state through public APIs before fixing this
frontier. Publication evidence separately records the Catalog Project commit
using `ProjectCommitId`; the two identities must never be interchanged.
Every raw, index and enrichment Table read participates in authorization and
cache identity, together with QueryIdentity and effective authority revision.
Filters precede limits, top-k and aggregation. Limits, unavailable sources and
partial coverage are explicit, along with evaluation time, committed freshness
and committed tail visibility. `latest_publication_at_unix_nanos` is the latest
observed publication time, for information only. It is not an event-time
completeness watermark: late telemetry can still arrive with earlier event
timestamps. Empty replay is not committed freshness. `TailVisibility::Accepted`
is reserved and `QueryResult::authorize` rejects it as Unsupported: uncommitted
buffer records cannot claim exact committed Table-version provenance.
[Task #10](https://github.com/spiraldb/o11y.spiral.build/issues/10) must define a
distinct buffer result/frontier/cursor before accepted-tail results can be served.
This wrapper does not implement PromQL, metric duplicate/delta handling or
signal-specific query semantics; those require their own qualified adapters.

`EnrichmentBinding` records exact source/enrichment frontiers, definition version
and a proposed app/adapter alignment proof reference. This UUID is not a
verified public API identifier; aligned access remains unsupported until the
public API/service pair is qualified. Separate source-aligned Tables retain source
row identity and cardinality; they are not a generic join substitute. The
validator catches cardinality and same-Table misuse; the adapter must prove
native alignment through supported public APIs. Fresh values, fresh null,
unfilled/missing, stale definition and unavailable values remain distinct.
Missing/stale/unavailable must not silently evaluate as a negative match.

Schema versions support cheap native column append: new nullable fields leave
old fragments correctly unfilled and preserve existing raw columns and old
snapshots. Maintenance must preserve row alignment and expensive enrichment
values without rerunning producers. Aggregate rollups change cardinality and
belong to separate derived data. Unsupported public additional-Table/alignment
capabilities must be gated with their owner rather than substituted with private
Studio/engine APIs. Table maintenance and physical reclamation belong to Table
policies. Buffer trimming, logical query expiry and reachability-aware storage
reclamation remain different operations; the app never deletes object paths.

## Qualification and operating limits

The invariant tests establish local model behavior only. PostgreSQL durability,
JetStream crash safety, delegated token verification, native column appends,
aligned additional-Table access and real query correctness are not implemented
by this crate. Database adapters must use committed migrations and containerized
PostgreSQL; fake-only tests cannot qualify public SDK/server behavior.

Local Orb integration is authorized with bounded unique fixtures. No GCP
deployment is authorized before Monday 2026-11-09 and renewed login. There are
no external notification sends, app maintenance scheduler, static query tokens,
private Studio dependencies or cloud qualification claims in this boundary.
