# Native metric selection qualification

`crates/o11y-query/examples/qualify_native_selection.rs` is an opt-in proof of bounded
native definition discovery and service-scoped complete input/core evaluation against real
public Spiral services. The example/support helpers take an explicit owned manifest and
private Application key; they discover no ambient credentials. They verify the exact active
installation/app/Org and fixture Project ownership before creating any Table.

The authority in this proof is a renewable **installation** fixture SDK Project. This is
execution/storage mechanics evidence, not a live delegated-human HTTP, browser OAuth or
interactive authority proof. App query routes retain their separate delegated user checks.
No extra catalog, index, broker, TSDB, evaluator or service is provisioned.

## Reproduce with a fresh fixture

Provision a uniquely owned Project/Application/installation/Workload using
[the public SDK fixture helper](spiral-fixture.md), previewing its new-Project-only grant.
Generate private keys in a 0700 directory with 0600 files; send only public JWKs to APIs.
Build the committed official worker, then opt into this one-shot example:

```sh
(cd adapters/prometheus && go build -o /private/tmp/o11y-prometheus .)
CARGO_UNSTABLE_BINDEPS=true cargo run -p o11y-query --example qualify_native_selection -- \
  OWNED_MANIFEST PRIVATE_APP_JWK /private/tmp/o11y-prometheus \
  https://scandal.spiraldb.dev
```

The example refuses an existing/unverified `main/native_selection` binding. It creates one
stable metrics-schema Table and publishes 129 noisy rows, followed by 14 target/control rows,
for **143 raw rows total**. No ambiguous write is automatically retried. It creates no
long-lived server, local database, container or token file. The trusted Go worker receives
only complete OTLP input, never the Application key or installation credential.

An independently constructed installation SDK client reopens the exact stable Table and scans
bounded native name/service/time/int64 columns. Its complete 143-row multiset must equal the
independent fixture expectation, including duplicates, null service and all controls. No row
order is assumed. The suite then verifies:

- Discovery with literal name prefix `r%_\雪`, exact resource service name `checkout_%\`,
  and a half-open 20-second time window returns only `alpha` and `beta` suffix definitions.
  The names' percent/underscore/backslash/Unicode characters remain literal. Other-service,
  null-service, wildcard-lookalike names, a point before the window and a point at its exclusive
  end are excluded. Five native descriptor fields are projected; no point/context protobuf or
  histogram arrays are requested. Three alpha rows collapse to one descriptor; the result has
  four inspected rows, two sorted definitions and exact Table/version provenance.
- A lowered eight-row post-filter cap permits that result despite earlier noisy rows. A
  one-row cap returns explicit `Rows` truncation and one inspected row. This proves bounded
  exploration; it is not a global catalog, global-first ordering or pagination claim.
- Complete input for `temperature` and the exact service retains all three matching raw points
  under a three-point budget. The unfiltered read fails that same budget. The empty-window
  metadata fallback for a nonexistent service returns zero points, zero metadata rows and
  no resource/context descriptors from other services.
- Real `QueryHost.describe_selection` returns official alias `temperature_celsius` from that
  service's same-version metadata. A nonexistent service is unsupported, with no leaked alias.
  Real `sum(temperature_celsius)` returns 7 and 9 at exact millisecond timestamps
  `1700000000001` and `1700000010001`. No noisy/null-service values enter evaluation, and the
  equivalent duplicate does not double-count. Protocol/engine/mapping and source IDs match.

Native service selection is an explicit source universe before translation. It is independent
of PromQL labels; the example adds no second alias translator or label interpretation.
All points remain raw in Spiral. Limits and truncation concern inspected candidates and
accounted input/results, not physical storage bytes scanned, indexing or a hard RSS bound.
No throughput, latency or cost measurement is claimed.

## Recorded live evidence and cleanup

On 2026-11-08, app `7e10ecd`, SDK pin `effb33017e`, and the worker built from that app
checkpoint passed all checks against the public deployed services. The unchanged engine
identifier was `prometheus-v0.316.0`, mapping `otlp-underscore-suffix-v1`, protocol 1.
Owned Project `o11y-fixture-658452` contained the one Table
`40524980-228e-4fde-a6b0-7905859604c9`, version
`01a1ba07-109f-7704-bad1-25945f4695f2`, at `main/native_selection`.
Nonsensitive IDs/results were saved in `native-selection-qualification.json` beside the
owned fixture manifest.

Ownership-checked cleanup preview and execution completed after the proof. Public generated
SDK reads returned 404 for the exact Project, Application `client_ZUAW60E7QS1O`, installation
`inst_oz0mp9QRZwJm`, and Workload `work_J6Md8prLbzpb`. The manifest has `resources: {}`.
Only then was the generated private key directory destroyed. Nonsensitive proof, cleanup
record and the empty manifest remain; no worker process remains. Unrelated resources and
user credential files were untouched. Project removal is lifecycle deletion, not a claim of
physical object-storage garbage collection.

The example built successfully; scoped all-target query clippy with warnings denied and
strict rustdoc passed. All nine query tests passed, including the opt-in real Go worker
plan/eval/describe test. No dependency, root workspace or lockfile changes were needed.
