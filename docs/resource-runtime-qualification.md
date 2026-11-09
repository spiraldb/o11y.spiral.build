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

Two logs arrive at revision 1; both already contain the selected attribute (gold/noise). The qualifier
pins their exact version and all twenty canonical values, publishes a nullable `attr_customer`
field through public `alter_schema`, then CAS-replaces the seeded PG mapping at revision 2.
It sends 130 earlier nonmatches and six later cases: string, empty, whitespace, absent key,
integer and present AnyValue with no value. The independent renewable-installation reader
requires the complete unique marker set, all twenty canonical columns and known official protobuf/
resource/scope context, native strings/nulls and original row/processor/schema revisions.
Original ingestion time must fall between the recorded pre-send fixture clock and independent read clock;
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

One live attempt passed from clean app `b043165673b3f6016298f3ad32aea9b524085c8d`
and clean Rust SDK `60ab1a75bc127431fae15b66634251327e83536c`. The reviewed harness source
was first committed as `2d5fe32`; integration retained it at `3d72735`. [Filtered evidence](resource-runtime-evidence.json)
records exact commands, source/locks/toolchain, three frozen binary hashes, literal clock
bounds, IDs/versions and cleanup. All three frozen files remain in
`/private/tmp/o11y-resource-artifacts-b043165`; this documentation commit does not relabel them.

The scenario took 30.117 seconds excluding artifact builds and cleanup. Two valid Collector
exports published 138 unique logs: two under revision 1 and 136 under revision 2. One additional
direct duplicate-key export contained one record and returned 400, so the record-attempt count
was 139. The two wrong-sink requests and two generated interactive API calls separately returned
401; they are not additional published records. The rejected export left the same immutable
Table version and complete 138-row oracle. No retry/queue/failure-capacity result is inferred.

Stable Table `05d543a4-e6a9-4178-af2b-e05ec6e8edd7` retained old version
`01a1bb4d-18e0-718f-979e-9a3f757f25b1` and published final version
`01a1bb4d-2e96-70c5-b7a5-6341fd4fcd94`. All twenty canonical fields, official known protobufs
and resource/scope context passed. Ingestion clocks lay within the recorded pre-send/read bounds;
the original old-row ingestion values stayed exactly equal. Retained PG revisions 1/2 and
processor `fe1aee8a-ae89-8a1d-8e0f-2938a5586c1c` matched the configured key/column definition.
The pre-existing selected attribute stayed native-null; new string/empty/whitespace values
matched exactly, while absent/non-string/present-empty-AnyValue remained null with their distinct
original protobufs. Each sparse native predicate returned exactly one expected marker, without
truncation, beyond 130 earlier nonmatches. The unfiltered one-row control excluded those targets.

The exact pinned images reported Collector 0.139.0, PostgreSQL 17.6 and nginx 1.29.3; Docker
client/server were 29.8.2 on Linux/arm64. The app executables were native macOS/arm64, not Linux
configured-runtime artifacts. Fixture provisioning imported public generated Python services
directly from clean SDK `60ab1a75`; `importlib.metadata` found no installed `spiral-sdk`
distribution in the isolated script environment. Its source project declares a dynamic version,
so no released Python SDK version is claimed. That environment reported opentelemetry-api 1.38.0
and cryptography 46.0.3, separately from the Rust data-path SDK provenance.

Initial read-only discovery returned 401. The already-authorized public SDK normal saved-login
refresh succeeded, and discovery then verified the existing Organization. No browser login,
consent, alternate identity or interactive authority fallback was used.

The harness previewed/executed exact-owned cleanup. Four fresh public reads returned 404, and a
second independent SDK pass repeated all four 404s. The actual owned manifest is empty, generated
private material is absent, recorded process IDs are no longer live and exact-owner Docker
container/volume/network queries are empty. The filtered record preserves nonsensitive local
manifest/state locations for independent verification. There is no retained cloud fixture.
Project removal establishes lifecycle removal, not physical garbage collection.

Five focused Rust oracle tests and five credential-free Python policy tests passed; scoped
example/tests clippy, Ruff, typing, formatting and diff checks passed. A 30-second run does not
qualify token renewal past original expiry; the helper was used normally without manual token
overrides. HTTP protobuf alone was exercised here. Positive delegated-human configuration,
search, UI, hosted schema optimization, physical rewrite/amplification, maintained enrichment
and capacity remain unqualified by this proof.
