# Operational nullable schema and RowID backfill qualification

This opt-in proof exercises public SDK operational Table changes alongside the real
`SpiralLogsWriter`. It does not implement or qualify configured app promotion, metadata-based
authority, additional-Table enrichment, maintenance/policies, a delegated human workflow,
raw-file no-rewrite behavior or physical garbage collection. Task #14 remains broader.

The pinned SDK (`effb33017ee6039e2b0a69528200df81ec61e19d`) exposes these distinct operations:

- `alter_schema` adds a nullable field in a successor version; publication is separate.
- `column_writer` adds new fields and can fill fragments or selected real RowIDs. It cannot
  backfill a field already added by `alter_schema`, because its setup adds that field again.
- `Table::writer().patch_rows` patches an existing field using a non-null UInt64 `s:row_id`
  and typed Arrow value columns. `finish` creates a successor; `update_table`/`publish`
  updates the pinned Catalog namespace.
- `add_columns` computes new columns with expressions over complete source fragments.

The example uses the first and third paths for one operational nullable Utf8 field,
`qualification_customer_tier`. Arbitrary Arrow field metadata is not treated as an app
promotion declaration or authority claim.

## Bounded sequence

One uniquely owned Project/Application/installation/Workload fixture holds one stable logs
Table. Two independent renewable installation SDK clients perform writes and reads; no
ambient personal credential is used for the data path. The existing user SDK login is used
only to provision and clean the owned fixture. No PostgreSQL, control API, Collector or
background promotion scheduler is involved.

The planned workload publishes twelve logs:

1. Publish two three-log batches through the actual app writer; retain the exact six-row
   version and all canonical Arrow values/known protobuf/context bytes keyed by real RowIDs.
2. Add the nullable field operationally and publish. Existing rows must read null.
3. Append two logs through the schema-aware app writer. All eight rows must remain null in
   the added field, and old canonical values/RowIDs must remain unchanged.
4. Prepare a two-RowID patch while another two-log app append runs. After that append is
   acknowledged, publish the patch's deliberately stale pinned Catalog commit. Require a
   definite conflict/branch-moved outcome, not an ambiguous error interpreted as rejection.
5. Read the latest ten-row version: rejected patch values must not appear. Repin, recreate
   the bounded patch with the same real RowIDs, finish and publish. Exactly two rows are
   filled; every other row remains null.
6. Append two more logs. The twelve-row version must preserve the two filled values and
   leave ten unfilled rows null. Independently reopen the old six-row and eight-row exact
   versions to verify their schemas, values and null coverage remain distinct and valid.

The concurrency claim is deliberately narrow: patch version preparation and app append are
concurrent futures; stale Catalog publication is attempted after the app acknowledgment.
This is not a simultaneous Catalog-publish race, throughput benchmark or exactly-once claim.
Unpublished patch versions may exist after the definite conflict.

## Physical-layout limit

Public `Scan::splits` can report optional stable fragment UUIDs/ranges. The proof records
those UUIDs when available. They do not identify raw data files. The public Tables version
read returns Project/root/parent/sequence metadata, not per-column file identities; public
scan diagnostics/counters are not such identities either. Therefore unchanged values,
RowIDs, exact snapshots or fragment UUIDs do **not** prove existing raw files were not
rewritten. The SDK documents metadata-only additions and patch files beside existing data,
but this proof does not inspect private Arbor manifests, read backing object paths or make
a deployed no-rewrite/file-amplification claim. That acceptance gate remains open.

## Opt-in execution and provenance

Prepare the pinned clean SDK source as documented in the repository, commit the qualification
source, and use a clean app checkout. The harness performs a locked native Cargo build in the
ordinary target directory, selects the exact Cargo-reported executable, freezes it before
provisioning, and records clean source/pin/lock/toolchain identity and the observed binary
hash. It never relabels earlier mixed-signal proof records as schema/backfill qualification.

```bash
uv run scripts/qualify_schema_backfill.py --organization-id "$SPIRAL_TEST_ORG"
```

The harness uses the existing owned fixture provisioner, previews cleanup, deletes only its
recorded resources, verifies all four public reads return 404 and its manifest is empty, then
destroys generated private keys. Project lifecycle deletion is not physical GC proof. The
frozen public executable and filtered nonsensitive evidence remain for review; credentials
and raw SDK errors are not printed. If cleanup fails, keys remain private and the owned
manifest/evidence identify the resources requiring cleanup.

The new Arrow tests isolate UInt64 RowID/value pairing and partial/null coverage. They are
not substitutes for installed-service execution. Actual execution results and any failure
must be recorded separately after running this source checkpoint.

## Recorded first execution and oracle correction

Source `c738b08a3328ceb3cb69c513701db25253368cd0`, frozen binary SHA-256
`66f83ade20a4b91e15cfa1cfdd97cc95ae964cb17fe64fdb11fb37a024287fa8`, exercised all
operational steps on a fresh owned fixture. It observed the definite stale Catalog conflict,
two filled real RowIDs, ten null values in the final twelve rows, retained exact snapshots
and unchanged canonical values for retained RowIDs. Public fragment IDs stayed unchanged
across schema addition and the patch, which remains weaker than raw-file identity.
All four resources returned 404, its manifest emptied, and generated keys were destroyed.

The first oracle verified expected-marker membership and total cardinality, but did not
reject duplicate markers masking a missing expected marker. Its filtered record in
[schema-backfill-evidence.json](schema-backfill-evidence.json) is retained as limited-oracle
mechanics, not relabelled as the final complete-marker proof. A separate source checkpoint
adds unique and complete expected-marker checks with a duplicate/missing regression. A
fresh bounded execution of that corrected checkpoint is required for the stronger result.
