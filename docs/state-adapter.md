# PostgreSQL sink state

`o11y-state` implements the internal `SinkRepository` against PostgreSQL. It stores
named sink configurations and every immutable revision, with exact public SDK
Organization/installation/Workload IDs, customer-owned Table IDs, all three signals,
schema and processor UUIDs, and lifecycle. It stores no Project parent duplicates:
the caller resolves a Table's owning Project through public authorized resource reads.
It supplies no HTTP route, credential verifier, query authority, or publication ledger.

## Authority and use

At startup, open `PostgresSinkDatabase::open(client)` once with an authenticated
PostgreSQL `Client`. It applies/checks committed migrations and owns the connection
behind a shared transaction mutex. `database.installation(scope)` returns a cheap
installation-scoped `PostgresSinkStore`; `database.directory()` returns a trusted
global `PostgresSinkDirectory`. Neither selector performs I/O or reruns migrations.
Database/store/directory handles clone the same shared connection. The existing
`PostgresSinkStore::open(client, scope)` remains a compatibility wrapper that opens
a database and selects its scope. The host owns the connection driver, TLS, connection renewal,
credential handling, transport deadlines and request size/budget limits. Use separate
clients/store instances when concurrency needs exceed one serialized connection.
The adapter never logs database error details or exports connection credentials.

A store's scope filters every read and write. A resource outside that scope returns
`NotFound`, matching missing resources. Scope is a persistence isolation boundary,
not proof of platform authority. Before human reads/mutations/exports/imports the host
must verify current delegated user authority intersected with the installation, and
verify all destination Table grants through supported public APIs. Background use
requires its own current renewable installation authorization. Do not accept an
untrusted scope merely because a caller supplied it. The adapter is not a replacement
for platform permission or suspension checks.

Construct `NamedSink` with a name, optional logs/traces/metrics bindings, and the
`CurrentSink` snapshot/lifecycle. `NamedSink::binding` selects an operational locator;
it does not confer authority. `TableBinding { project_id, branch, path }` (also
available through the `LogsBinding` compatibility alias) is validated with the
public SDK's Project ID, branch and resource-address types. The path cannot carry
an `@ref` because branch is already explicit. Each signal's Table UUID in the
snapshot remains the separate expected identity: resolve the locator through the
authorized SDK and require that exact ID. A Project locator is not an authorization
claim or a substitute for deriving actual Table ownership from SDK metadata. Do not
fill a missing path with the Table UUID or silently route to a different Table if
a namespace binding moves. A locator requires its corresponding signal destination;
v1 metadata without an optional field continues to decode as None. No committed
migration was changed. `create` requires revision 1. `replace` takes the expected
current reference, locks that sink row transactionally and assigns revision +1,
returning the new value.
Changing the name, destinations, processor, schema, producer allowlist or lifecycle
uses the same CAS boundary. Concurrent writers return `Conflict`; reload and decide
whether the intended update is still valid. `set_lifecycle` performs the same CAS.
`named`, `list` and `SinkRepository::current` return current state.
`list_page(after: Option<SinkId>, limit: u32)` returns at most 101 rows using an
exclusive UUID cursor, sorted by sink UUID and scoped to the exact installation.
Zero and limits above 101 are rejected. This is a storage page, including inactive
sinks, not an authorized public result page. The HTTP host owns cursor encoding,
authority binding and filtering before public limits/counts; it may need several
bounded storage pages to build an authorized result. Concurrent changes are not a
multi-page snapshot. The legacy `list` remains available for internal callers. `retained` returns
an exact historical snapshot, including after deletion or uninstall. The trusted
directory additionally offers `named(id)` and `retained_named(reference)`, retaining
the name, lifecycle and signal locators from that exact revision. Dynamic intake
routing must use the admitted revision's retained locator and expected Table ID,
not a second current-config read. These global reads are not browser authorization. Historical names
and lifecycle are also preserved in the complete export.

`Suspended` represents a disabled sink. Lifecycle is configuration, not authorization;
platform installation state is checked independently by the authentication host.
Suspension, deletion and uninstall do not remove customer Tables, purge acknowledged
backlog, delete history or extend old credentials' authority. The host decides allowed
administrative lifecycle transitions; persistence does not infer them from a label.

## Persistence and upgrades

`open` runs committed SQL migrations in one transaction protected by a PostgreSQL
transaction advisory lock. Applied versions must form the known contiguous prefix;
SHA-256 checksums must match committed SQL. Unknown versions, gaps and changed
checksums fail closed. New migrations upgrade existing databases; they are not just
container initialization scripts. Run with schema privileges during upgrade and use
an appropriate least-privilege runtime deployment arrangement afterward. The initial
schema and upgrade index are under `crates/o11y-state/migrations/`.

Writes use transactions with `synchronous_commit=on`. Deploy PostgreSQL with `fsync`
and `full_page_writes` enabled, suitable persistent disks, backup/recovery and explicit
replication/failover policy. These local tests do not qualify cloud durability,
replication, disaster recovery, throughput or latency.

Relational keys bind each payload to its installation, sink and revision. An owned,
strict, versioned persistence codec stores the remaining configuration as bytes;
it is not endpoint JSON or arbitrary claim storage. Optional logs, traces and
metrics locators default to absent when reading old v1 records. They are validated on encode/decode and retained by export/import without
editing committed migrations or changing earlier revision bytes.
Unknown fields/versions, signals, duplicate signals/producers, zero/overflow revisions and invalid names are rejected.
Reads verify payload identities against relational keys, failing closed on corruption.
The app API must not give untrusted clients direct database access. Operators with
SQL write privileges can corrupt state; backup/restore and access control remain
operator responsibilities.

Every revision is retained indefinitely. No GC exists. This intentionally
avoids a PostgreSQL/JetStream race between snapshot lookup and durable acceptance.
A later bounded retention policy must coordinate all backlog, acceptance, publication
and recovery references atomically or establish an equivalent safe protocol. Never
add an age-only cleanup job.

## Export and import

`export` returns an owned version 1 document containing every revision and current
pointer in one statement's consistent database snapshot. It includes names, IDs,
destinations, schema/processor UUIDs, producer IDs and lifecycle, with no bearer tokens,
secret values or database connection details. Treat configuration identities and names
as customer metadata even though this format contains no credential fields.

`import` requires the same installation identity, validates every record before any
write, rejects duplicate revisions, missing history, inconsistent current pointers,
unknown versions and invalid values, then inserts the whole export transactionally.
Existing IDs conflict; imports never overwrite a live sink. Import is backup/restore,
not an implicit reauthorization or cross-installation cloning mechanism. The host must
recheck current platform grants before activating an imported configuration. Version
1 has no secret reference field or arbitrary JSON extension slot.

## Local qualification

With the pinned Spiral source prepared, run:

```sh
python3 scripts/setup-spiral.py --source /path/to/pinned/spiraldb
cargo test -p o11y-state --test postgres
cargo clippy -p o11y-state --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc -p o11y-state --no-deps
```

The tests start bounded, uniquely named `postgres:17.6-alpine` Docker containers,
migrate committed SQL, and remove only their own containers. They require real Docker
and never silently skip or use a developer database. Tests cover two installations,
all signal destinations, racing independent clients, rename/config revision retention,
lifecycle, reopened stores, full export/import, duplicate/unknown import rejection,
payload corruption, checksum corruption, migration gaps/unknown future versions, and
an existing version 1 database upgraded through all three committed migrations. The upgrade fixture starts
with committed version 1 SQL and two checked-in historical configuration payloads
before opening the current adapter; current and historical names, lifecycle and
routing survive the upgrade. Reopening a client is process-state independence, not an OS-crash or
PostgreSQL failover test. Tests use `NoTls` on ephemeral loopback ports only.

Dependencies are development source-pinned to Spiral
`effb33017ee6039e2b0a69528200df81ec61e19d`; this is not a standalone released package.
No cloud deployment or external notification is part of this adapter qualification.

## Trusted app-wide ingress routing

A single app ingress authenticates producers from multiple customer installations.
`PostgresSinkDirectory` implements read-only `SinkRepository` resolution by globally
unique Sink ID so the authenticator can resolve the signed request's destination
without creating one authentication service per Organization or verifying JWTs twice.
The startup database can share its serialized connection with the directory. For isolation,
open a separate client with SELECT-only privileges; each handle serializes its own calls.
This directory exposes no writes, exports or listing.
All writes and browser-facing configuration reads remain on the installation-scoped
`PostgresSinkStore` facade.

`PostgresSinkDirectory::open` checks the exact committed migration versions and
checksums but applies no migrations. Start it after the migration owner has upgraded
the database. Missing/unreadable schema returns `Unavailable`; incomplete, modified or
unknown migration versions return `Invalid`. Lookup cross-checks relational
Organization, installation, Sink ID and revision against the decoded payload and
fails closed on mismatches. A missing ID/revision returns `NotFound`.

Directory lookup is routing, never authorization. The producer authenticator still
verifies the exact signed audience, Workload identity, Organization/installation
binding, current sink lifecycle/allowlist and active-installation admission. Real
installation-authenticated writes enforce current destination grants before publication. Browser handlers must never expose the global reader without current
delegated user authority intersected with installation authority. No anonymous API,
automatic tenant authorization or cross-installation write path is introduced.

## Revision codec 2 and log resource columns

New immutable revisions retain `log_resource_columns` alongside the name/bindings/snapshot.
The owned codec writes version 2 and reads versions 1 and 2. Version 1 decodes with an empty
promotion list; version 2 requires the explicit list. Invalid definitions and nonempty lists
whose content-derived logs processor UUID disagrees with the snapshot fail closed. The SQL
`codec_version` and payload discriminator must agree. Current and retained directory reads
and installation exports apply the same checks.

Forward migration `003_log_resource_columns_codec.sql` permits codec 1 and 2 rows without
rewriting historical payloads. Exports keep their existing container format, normalizing
revision payloads to codec 2; both historical codec 1 imports and codec 2 imports remain
supported. Older app binaries cannot read codec 2 records or the new migration ledger: do not
roll back to one after this upgrade. Keep a compatible binary or restore an appropriate full
configuration backup; do not edit committed migration checksums or relabel payload versions.

Real isolated PostgreSQL tests apply the committed migrations, reopen historical v1 rows,
retain promotion revisions through restart/export/import, and reject row/payload discriminator
corruption. This configuration persistence is not authorization or remote Table/backfill proof.
