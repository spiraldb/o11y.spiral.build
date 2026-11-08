# Configured native resource-column qualification

This opt-in harness seeds one disposable PostgreSQL sink using committed migrations and
public state types. A stock Collector 0.139.0 sends official OTLP HTTP protobuf through a
local TLS proxy to the configured native app. The backend publishes one stable customer
logs Table with renewable installation authority. This is seeded configuration/data-path
qualification, not a positive delegated-human configuration or search API proof.

```sh
uv run scripts/qualify_resource_runtime.py --prepare --artifacts /private/tmp/o11y-resource-artifacts-RUN
uv run scripts/qualify_resource_runtime.py --artifacts /private/tmp/o11y-resource-artifacts-RUN --organization-id ORG
```

Preparation requires the actual clean app checkout and clean pinned SDK. It uses the reviewed
artifact-copy/preflight mechanics with a distinct static resource-proof profile, builds the
main, renewal helper and qualifier in the ordinary native target, and freezes all three bytes.
The manifest records source/pin/locks/toolchain/build commands/platform and hashes. The live
runner validates the entire bundle before credential discovery or provisioning. Provenance
records observed source/build/bytes; it is not a hermetic or cross-machine reproducibility claim.
Historical proofs and their sources are unchanged.

One uniquely named owned Project/Application/installation/Workload is allowed. There is one
stable logs Table, one PG sink and at most 138 published logs. The scenario has a 300-second
budget excluding artifact builds/cleanup. The Collector has no batch processor, queue or retry;
its exporter is synchronous. Independent exact-version reads establish publication rather
than treating a receiver acknowledgment alone as storage evidence.

Two logs arrive at revision 1; one already contains the selected attribute. The qualifier
pins their exact version and all twenty canonical values, publishes a nullable `attr_customer`
field through public `alter_schema`, then CAS-replaces the seeded PG mapping at revision 2.
It sends 130 earlier nonmatches and six later cases: string, empty, whitespace, absent key,
integer and present AnyValue with no value. The independent renewable-installation reader
requires the complete unique marker set, all twenty canonical columns and known official protobuf/
resource/scope context, native strings/nulls and original row/processor/schema revisions.
Original ingestion time must fall between the recorded pre-seed clock and independent read clock;
its exact original values are also retained in the old-version comparison.
Old rows stay native-null despite the original source attribute, so no backfill is implied.
Both retained PG mappings and the old two-row whole schema/values must remain readable.

The public native log searcher applies exact predicates before N+1. Its unfiltered small-limit
control excludes the later target. Each later string/empty/whitespace query must return exactly
one expected marker with no truncation; nulls must not match empty equality. These are
installation-SDK mechanics, not delegated-query authorization proof. Producer credentials must
receive 401 from the generated interactive API and a wrong-sink OTLP request. A direct duplicate
selected-key request must return 400, followed by the same independent Table version/rows.

Only exact missing-marker status is polled. Invalid schema/context, duplicate markers, SDK
errors and other failures stop. Evidence records owned IDs/manifest, source/artifact identities,
static diagnoses and cleanup. Cleanup previews then executes the provisioner's public APIs,
requires fresh 404 reads for all four identities, an empty owned manifest and empty owned local
process/container/network/volume state before destroying generated keys/tokens/certificates.
Project removal is lifecycle removal; physical GC is not established.

No physical-file rewrite/amplification, maintained enrichment, hosted schema optimization,
capacity/latency/RSS, positive human OAuth or browser-pixel claim follows. Source tests for
generated delegated configuration/search are separately owned by the application integration.

## Evidence

The live result is pending. No live resource has been created by this source checkpoint yet.
