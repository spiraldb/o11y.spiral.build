# Synchronous logs storage

`o11y-storage` provides the first logs-only Table writer. It uses public Spiral SDK
`Project::branch`, `Snapshot::table`, `Table::append`, `Commit::update_table` and
`Commit::publish`. Append prepares an immutable Table version; success is returned
only after Catalog publication also succeeds. It does not mount HTTP routes or
implement query, schema evolution, broker, journal, lease or replay services.

## Authority and target resolution

The host constructs `SpiralLogsWriter` with an already resolved authorized Project,
branch, Table path, stable Table ID and installation scope. These are internal
resolved inputs, not parent IDs accepted from an HTTP request or stored beside the
sink's Table ID. Use public authorized setup/resource reads to establish ownership.
Configure the Project client with renewable installation credentials and a remote
ScanDAL endpoint (`Client::builder().scandal_url(...)`); enable SDK `tables` and
`ring`, not `embedded`. This writer initializes no embedded engine or disk cache.

For every call the host supplies the snapshot from current producer authentication,
after exact audience, producer allowlist, active sink and current installation/grant
checks. Storage is not authentication. `validate_snapshot` checks the installation
and logs destination against the resolved target before I/O. `publish` freshly pins
the branch and reopens the path, then checks that the resolved Table ID still matches.
A rename/rebinding never silently sends telemetry into a different Table. There is
no owner/latest lookup from a bare Table ID implemented here; the host resolves the
operational target and must refresh it when configuration changes.

Resource denials/missing resources map to opaque `NotFound`; transport/dependency
failures map to `Unavailable`. SDK messages, payloads and credentials are not logged
or returned. The host bounds request concurrency and wraps the full publish future
in its deadline; cancellation or timeout must never be reported as success. Conflicts
are retryable availability failures, so concurrent writers cannot silently overwrite
each other's published logs.

## Initial V1 schema

`logs_schema()` supplies the fixed V1 Arrow schema for authorized setup to create an
empty stable Table before a Table ID exists. No fake sink configuration is needed.
Each log is one row. Native Arrow columns support event/observed/ingest nanoseconds,
severity number/text, service name, string body, event name, trace/span IDs and flags.
Timestamps remain unsigned 64-bit nanoseconds, including zero (OTLP unknown time).
No float or JSON conversion rounds large integers. A non-string body has a null
`body_text`. A missing, non-string or duplicate `service.name` has null `service_name`;
the original resource attributes remain available in their official representation.
Both context schema URLs, sink ID/revision and schema/processor UUIDs are retained.

`log_record_proto`, nullable `resource_proto` and nullable `scope_proto` contain the
official per-record `LogRecord`, `Resource` and `InstrumentationScope` protobuf
encodings. They preserve standard typed bodies/attributes, nested arrays/maps, binary
values, dropped counts and metadata through the official decoder. Absent context is
null; present empty context is a non-null empty protobuf. Every row is self-contained:
retaining/deleting another row cannot orphan its metadata. Known floating-point NaN
bits and integer extrema are tested. These columns are not arbitrary JSON.

This deliberately small projection does not make arbitrary attributes directly
searchable. Future typed promotions can use native schema evolution/column appends.
Unknown future protobuf fields, byte-identical source exports and export framing are
outside this V1 contract: prost decoding does not retain unknown fields. No raw export
is stored on a special first row. This scope replaces earlier architectural intent
to retain every export bit for the initial synchronous logs slice.

The adapter accepts at most 10,000 log records and 16 MiB of input. It also checks
summed per-record/context protobuf sizes and schema URL sizes before serialization,
rejecting amplification from a large Resource repeated across many records. These are
admission/projection bounds, not a claim of an exact process memory ceiling. The host
must additionally bound decompression, concurrency, transport and execution time.
An authenticated empty export is a successful no-op with no Table append/commit.

## Delivery and qualification

An intake must await `publish` before replying with OTLP success. It can return a
retryable failure when append, publication or transport fails, letting a stock
Collector retry. `Ambiguous` means publication might already have happened; returning
failure and retrying the request may duplicate records. The adapter does not retry
or rebuild changes inside an ambiguous call. It makes no deduplication, exactly-once,
local durable-queue or stronger no-loss guarantee. Unpublished prepared versions are
left to platform storage/reachability policy; the app does not delete object paths.

Local projection/target tests cover native searchable columns, official typed-value
roundtrips, uint64/int64 extrema, nested/non-string values, absent versus empty
contexts, fixed schemas, target/scope mismatches, record limits and repeated-context
amplification. They do not qualify actual service writes. The next integration step
is a stock Collector → real authenticated intake → real local Spiral stable Table →
independent SDK read, including a second batch and retryable failures.

```sh
cargo test -p o11y-storage
cargo clippy -p o11y-storage --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc -p o11y-storage --no-deps
```

Development uses public SDK source pinned to
`effb33017ee6039e2b0a69528200df81ec61e19d`. No cloud deployment or released-package
qualification is established here.

## Opt-in real service qualification

The `qualify_logs` example writes only to an explicitly provisioned, disposable
`o11y-fixture-*` Project named in a private fixture manifest. It uses the registered
App's private JWK to obtain renewable installation credentials through the public
SDK; it never discovers personal credentials or accepts a static bearer token.
The manifest contains version/run ID, Organization, API/auth URLs, sink ID,
`resources.{project_id,application_id,installation_id}` and `provisioned: true`.
Keep the JWK file and its parent private; never put it in the manifest or repository.

```sh
cargo run -p o11y-storage --example qualify_logs -- \
  /private/path/owned-fixture/manifest.json \
  /private/path/application-private.jwk.json \
  https://scandal.spiraldb.dev
```

The example creates and publishes one empty `logs_qualification` Table binding on
`main`, or reuses that binding within the same owned fixture Project. It appends
two distinctive one-record batches with `SpiralLogsWriter`. A separately constructed
renewable SDK connection reopens the same Table ID and scans at most 100 rows,
checking native body/service/time/severity and official LogRecord/Resource/Scope
protobuf decoding, including an integer above JavaScript's exact integer range.
Each run adds two records. The overall service deadline is 120 seconds; expiry
or failure never establishes that a remote commit did not happen. Errors identify
only the failed stage and never print keys, tokens, payloads or raw SDK errors.
It leaves fixture resources intact for a shared integration run; their owner must
coordinate Project/App/Workload cleanup. Never use this fixture scan as a production
search implementation or run it on an unrelated/customer Project.

This path passed against the authorized Organization's existing development API,
`https://api.spiraldb.dev`, authorization service `https://auth.spiraldb.com`, and
remote ScanDAL `https://scandal.spiraldb.dev` on 2026-11-07 (America/New_York), using
the pinned SDK source above. The first run created one Table; the final assertion
rerun reused it. This is evidence for real SDK writes/commits and independent reads
on that service pair, not Collector/HTTP intake, performance, failover, ambiguous
response fault injection or production qualification. It performs no GCP deployment.
