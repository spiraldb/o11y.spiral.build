# Mixed-signal publication qualification

> Historical qualification: the recorded runs used per-sink token audiences. Current fixtures
> request the static application origin and gRPC uses `x-o11y-sink-id`; these records do not
> qualify that migration. See [Collector credentials](collector-credentials.md).


On 2026-11-08, three bounded native-host scenarios passed against public Spiral services.
Each used one uniquely owned Application/installation, two Projects, two sinks and six
stable Tables. The stock contrib Collector was pinned to 0.139.0. This proves installation
SDK publication/read mechanics; it does not qualify delegated-human OAuth or interactive
query authority, two installations, Linux configured artifacts, throughput, physical scan
bytes, hard RSS limits, power-loss durability or exactly-once delivery.

The filtered [evidence](mixed-publication-evidence.json) records Table/version identities,
counts, source/artifact identities and cleanup. Credentials and private paths are omitted.
The last live scenario's qualifier/harness source hashes identify the live-source checkpoint;
subsequent evidence-persistence edits are recorded separately. The live-source checkpoint is
`23782d820cec7a7b663823b7326be0e72a686515` on `agent/mixed-qualification`.

## Frozen-runtime queue and ambiguous-response scenario

The native macOS/arm64 backend and renewal helper were immutable copies built from
`93503810616923700d3051dbfafca2a9b7df403b`. Their SHA-256 values are in the evidence.

Both sinks accepted logs, traces and all five metric families through Collector pipelines
exporting standard HTTP protobuf and gRPC. Separate renewable installation SDK clients
reopened the stable Tables while writes ran. The readers checked every observed native
sink/service identity. Their read intervals overlapped successful intake requests in
24 observations per reader; this is concurrency evidence, not a benchmark.

The backend stopped before the next bounded batch. Collector acceptance at that point
meant persistent queue acceptance, **not an application publication acknowledgment**. The
Collector was killed with SIGKILL and replaced using its retained file-storage volume;
the native backend restarted against the same migrated PostgreSQL database. Independent
SDK reads then found the queued markers in the same six Tables.

A trusted local HTTP response proxy forwarded three distinctive requests, waited for real
application HTTP 200, and returned 503 downstream once for each request. The Collector
retried them. The oracle required at least two copies of **every** expected known payload
in that phase; repeated copies of one payload could not mask another missing payload.
The stored duplicates are ordinary at-least-once behavior. gRPC exports used the standard
TLS proxy without this response fault.

The original producer credential was admitted with 200 and later rejected with 401 after
its original lifetime plus verifier leeway. The same renewal-helper processes changed the
watched token files, and the unchanged restarted Collector delivered nonempty exports after
that expiry. Wrong-sink audience and generated interactive `getSink` probes with a producer
credential returned 401. Independent SDK reads verified native values, exact large integers
and double bits/nulls, typed record/point/span protobufs, resource/scope context and revision.
The native checks cover sink/service identity, time, revision, name and nullable numeric
values; family is checked for a valid range, not equality with the expected family. Native
schema/processor UUID columns and every other native field are not independently compared
by this harness. Exact known-protobuf equality is a separate check, not a substitute for
those omitted native assertions.

Final rows were `[9 logs, 9 spans, 72 points]` and `[6 logs, 6 spans, 48 points]`: **150 total**.
Each exporter used a 64 KiB byte-sized persistent sending queue, one consumer, `fsync: true`,
no asynchronous batch processor before storage, and retryable failures with bounded retry
intervals. Queue saturation and a host power failure were not exercised here.

## Actual Catalog-publication failure scenario

A separate fresh fixture ran the real configured router from `52eebfc`, using the public
`configured_router_with_http` host composition seam. The trusted test host retained canonical
public API/auth/ScanDAL origins, renewable installation credentials and HTTPS to Spiral.
It disabled SDK HTTP retries in this test transport so each application request had one
transport attempt; the stock Collector still owned its normal retry behavior.

Middleware returned 503 only for the exact owned Project's public Catalog publish POST.
It did not change audiences, proxy public capability endpoints or inject a product ENV
fault switch. The direct producer request returned **503**, and nine Catalog publication
attempts were intercepted. After the first failure wave the Collector was paused to bound
additional unpublished work while the oracle ran.

During the fault, independent SDK reads saw the original published versions and counts
`[2 logs, 2 spans, 16 points]` unchanged in that Project. The other Project successfully
published its own official payloads directly to the same runtime under its producer token;
this narrowly scoped control request bypassed the paused Collector. Removing the fault and
resuming the unchanged Collector published all queued requests. Final independent native
and known-protobuf/context equality held for `[4 logs, 4 spans, 32 points]` in each Project:
**80 published rows**. Table append can create unpublished versions before Catalog publication
fails; this proof does not claim failed requests have no storage effects or qualify garbage
collection of unpublished versions.

## SDK Catalog commit-response loss

A third fresh fixture used the same public test-host composition, with the Collector paused
and that Project's writes serialized. For each of logs, traces and metrics, middleware
forwarded the actual owned Catalog publication through canonical public HTTPS, received
HTTP 200, then replaced the response with 503 before the SDK received it. SDK transport
retries were disabled for this controlled host. The app returned **503 for all three**.

Before replay, independent SDK reads found new published Table versions and counts
`[3 logs, 3 spans, 24 points]`, versus the initial `[2, 2, 16]`. This namespace/version and
known-payload proof establishes committed data despite the non-success app response;
upstream HTTP 200 alone is not the oracle. After fault removal, the exact same three
OTLP protobuf byte payloads were replayed once. The strict oracle required exactly two
copies of each marked known payload. Final counts were `[4, 4, 32]` in the controlled
Project and `[2, 2, 16]` in the other: **60 total published rows**, including 20 rows across
the first controlled submissions and their replays. This separately qualifies SDK commit
acknowledgment loss; the earlier OTLP response-loss probe does not stand in for it.

All three successful scenarios together published **290 rows** in separately owned fixtures.
The publication-rejection scenario records library source `52eebfc` but has no qualifier-binary
hash; the final Catalog-response-loss scenario records its binary and exact live-source hashes.
That final checkpoint must not be presented as the exact helper version of earlier runs.
The third scenario also completed the same public-404, local-resource and secret cleanup.

## Reproduction and ownership

For a new fork/source commit, prepare native artifacts without credentials or cloud calls:

```bash
python3 scripts/setup-spiral.py --source /path/to/clean/pinned/spiraldb
# Commit fork changes first; both source checkouts must be clean.
python3 scripts/prepare_mixed_artifacts.py /absolute/existing-parent/new-artifact-bundle
python3 scripts/prepare_mixed_artifacts.py --validate /absolute/existing-parent/new-artifact-bundle
# Opt-in live qualification; creates new owned resources, then cleans them:
uv run scripts/qualify_mixed_runtime.py \
  --organization-id "$SPIRAL_TEST_ORG" \
  --artifacts /absolute/existing-parent/new-artifact-bundle
# Independent new fixtures for the other boundaries:
# Add --publication-only or --catalog-response-loss to the preceding command.
```

The preparer runs locked native Cargo builds in the ordinary `target` directory and selects
executables reported by those successful builds, including valid Cargo fingerprint reuse.
Only ordinary native `target/debug` output is supported; target-directory/environment
overrides and Cargo-configured cross-target output are rejected before provisioning.
It freezes main, renewal helper and qualifier copies in a new directory outside both
checkouts; the parent directory must already exist. The versioned
manifest records actual clean app/Spiral commits, pin/lock/toolchain hashes, observed
rustc/Cargo versions, native build platform, commands and executable sizes/SHA-256 values.
Source is checked before/after building and copying; inode/size/mtime checks reject copying
races. Files are published before an atomic manifest rename, so an interrupted preparation
is not a valid bundle. Existing directories and outputs inside either source tree are refused.

The runner validates schema, fixed artifact paths, ownership, file types, permissions,
platform/toolchain, hashes and actual matching clean checkout/pin/lock state **before**
credential discovery or provisioning. It uses the frozen qualifier too. Source unavailable,
changed commit, missing/tampered files and malformed metadata fail closed. Keep the checkout
at the recorded commit or prepare a new bundle. Artifact creation/validation is offline build
mechanics, not evidence that the new source has passed a live Spiral qualification. Each new
live run records its own bundle source for both main and the qualifier's library host.

This records clean source, tools, commands and observed bytes; it is not a signed attestation,
hermetic build, or promise of identical debug-binary hashes across machines. Cargo user
configuration and build environment can affect output. The host/toolchain and prepared
manifest remain trusted operator inputs. Native macOS/Linux are supported here; this does
not build OCI artifacts or resolve the private-source/released-dependency gate in Task #22.

An offline preparation check on macOS/arm64 built and froze all three executables from
clean source `dd7490ae4539f537d3f7772d71eb8e030295d305` with the clean pinned SDK. Strict
validation and independent rehashing passed. The frozen unconfigured app served health 200
and exited zero on SIGTERM; helpers rejected missing arguments without identity calls.
[Filtered preparation evidence](native-artifact-preparation-evidence.json) records the exact
source/lock/toolchain and binary hashes. This checks build/freeze/preflight mechanics, not a
configured runtime or new remote publication scenario. Later integrated source needs its own
new bundle before live qualification.

Historical 935 records above remain unchanged. Explicit compatibility mode validates the
original main/helper hashes and the retained exact qualifier binary from checkpoint
`23782d820cec7a7b663823b7326be0e72a686515` (SHA-256
`760eafa34422ed6fb89093edbc3b61b97de223a6df58b2e41cb79bdaf9127df0`). That qualifier's
library source is `52eebfcdd98a3d56dbc75cfe00c38e98f7b76503`, distinct from the main/helper
source `93503810616923700d3051dbfafca2a9b7df403b`. A newly compiled binary is not accepted
under these historical identities. There is no automatic historical fallback.

```bash
uv run scripts/qualify_mixed_runtime.py --historical-935 \
  --organization-id "$SPIRAL_TEST_ORG" \
  --artifacts /path/to/retained/frozen935-main-and-helper \
  --qualifier /path/to/retained/exact-23782d8-qualifier
# The same explicit historical flag is required with either fault mode.
```

The existing owned-fixture provisioner creates the first Project and identity set. An exact
public SDK installation grant extension adds the second owned Project. The review submits
the returned, validated requested grant so canonical ordering cannot break its CAS. No other
Organization is created. Only a dedicated missing-publication oracle condition is polled;
malformed, hidden, unauthorized or corrupt results fail the run. The mixed oracle reads up
to a 501-row sentinel and rejects its 500-row budget instead of accepting truncated data.

Two preliminary attempts also cleaned fully: an initial oracle raced Collector's asynchronous
queue, and a reconstructed grant ordering caused an installation-review conflict. These are
recorded as failed qualification attempts, not product passes. The successful scenarios
removed both Projects and all owned identity resources using public SDK calls, independently
verified their 404 responses and empty fixture resource manifests, stopped/reaped owned native
processes, removed exact owned containers/network/volumes, then destroyed generated keys,
tokens and certificates. Project deletion is lifecycle removal, **not physical GC proof**.
No live fixtures or local processes remain.

The shared helper extraction preserves the existing Linux qualifier's modes and payload
oracle; its thin wrapper remains separate from the native mixed scenario. Scoped Rust tests
and clippy, Python policy tests, ruff and ty cover the new source. The larger-row sentinel
was added after the first two successful scenarios and was present
for the SDK response-loss scenario. All live marker groups were below the former 20-row cap;
independent full-table readers corroborated final counts. Final evidence persistence was
subsequently hardened to survive a cleanup error; scoped checks cover those source-only edits.
