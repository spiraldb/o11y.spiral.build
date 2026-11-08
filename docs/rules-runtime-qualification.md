# Rules-worker runtime qualification procedure

One bounded real-service run passed at clean app
`cc9f30e7a20f3e5fd8ca91cfc7c6a57b037b9fa5` and SDK
`60ab1a75bc127431fae15b66634251327e83536c`. It exercised the configured worker, renewable
installation SDK flow, official Prometheus CLI and migrated PostgreSQL. The
[filtered evidence](rules-runtime-evidence.json) separates that run from its failed saved-user
preflight and records exact source/artifact identities, observations and cleanup. This is seeded
configuration and installation-authorized execution, not a delegated-human API/browser proof.

The fixture owns one uniquely named Project/Application/installation/Workload, one stable
metrics-points Table and one seeded local sink/rule. At most two gauge points are sent (the
reserved limit is eight). There are no recording writes, silences, outbox or notification
sends. The 360-second scenario admission/polling budget excludes builds and mandatory cleanup.
Bounded in-flight SDK/Docker calls may finish later; elapsed time and any overrun are recorded. No GCP,
paid runner or positive delegated-human configuration/query/browser claim is in scope.

## Prepare exact artifacts

The integration owner prepares artifacts from a committed clean candidate using the ordinary
warm native target. This agent does not start a cold build or create another target directory.
The root's existing three-Rust-artifact manifest mechanics are reused with the explicit static
profile returned by `scripts/qualify_rules_runtime.py:artifact_profile()`:

- kind `o11y-rules-runtime-artifacts`;
- roles `o11y`, `renew_collector_token`, `qualify_rules_runtime`;
- the existing locked main/example and renewal-helper Cargo commands, with the new example name.

An additional `prometheus-worker` executable and `go-worker.json` live beside those artifacts.
The extension has exactly these fields (the hashes/values below are placeholders, not evidence):

```json
{
  "version": 1,
  "path": "prometheus-worker",
  "size": 1,
  "sha256": "<64 lowercase hex characters>",
  "source_app_commit": "<actual build source commit, 40 lowercase hex characters>",
  "source_tree_sha256": "<actual Go module tree digest>",
  "go_mod_sha256": "<actual go.mod digest>",
  "go_sum_sha256": "<actual go.sum digest>",
  "go_version": "go1.x.y"
}
```

`go_source_identity(commit)` computes the required identities from actual Git objects under
`adapters/prometheus`. The tree digest covers sorted tracked `.go`, `go.mod` and `go.sum` files;
for each it hashes the root-relative UTF-8 path, NUL, ASCII byte length, NUL and exact bytes.
The recorded build source must be present locally and its module must exactly match the current
candidate. This permits reuse of unchanged, separately frozen CLI bytes without relabelling
which source built them. Missing source, changed locks/module, wrong native build settings,
symlinks, malformed/duplicate manifest fields or changed hashes fail before credential discovery.
All executed paths are the same canonical absolute files that were validated. Go compiler
identity comes from `go version -m` and must match the extension; GOOS/GOARCH must match the native
Rust bundle. Build info must also identify the exact main module, pinned Prometheus 0.316.0
and translator 1.0.0 versions/checksums from go.sum, no replacements, trimpath, matching VCS
revision and a clean VCS build. This is observed source/build/bytes provenance, not a hermetic build attestation or
an OS sandbox for the trusted CLI.

Only after review, clean-source freeze and explicit live-run authorization:

```sh
uv run scripts/qualify_rules_runtime.py \
  --artifacts /private/tmp/o11y-rules-artifacts-RUN \
  --organization-id ORG
```

`--exercise-grant-change` additionally exercises the public owned-installation grant mutation
below. It is opt-in so unsupported platform grant behavior cannot be silently substituted with
a fake deny or a broader credential. An enabled case that fails is a failed attempt, with
cleanup and incomplete evidence retained.

## Scenario and independent oracles

The runner reuses owned PG/container/process/TLS/Collector helpers. A stock Collector sends
uncompressed official OTLP HTTP protobuf, with no batch processor, sending queue or retries.
Its bearer extension watches the whole token directory. Only tokens, trust certificate and
configuration are mounted into the Collector, not the Application private key. The actual native
HTTP process publishes points before acknowledgment; independent public SDK reads establish the
stored result.

1. Verify the current exact active installation and owned Project before creating the empty
   Table and seeded PG sink. Use committed migrations and typed state factories; no hand-built
   schema or application HTTP DTO is introduced. Installation authority is explicit and renewable.
2. Send gauge `o11y_rules_probe=1`. The complete resource/scope/point attribute identity is fixed
   for the run, including its fixture label. Independently read exact point/time/value/family,
   native provenance and canonical series key plus the official point/resource/scope protobufs.
   Require complete unique timestamp coverage and one series identity; only strict missing-point
   publication lag is pollable. Duplicates, unexpected points, schema/SDK errors and mismatches fail.
3. Use `QueryHost::describe_selection` with the real CLI and complete source to obtain the official
   alias; never implement another name translator. Seed an enabled rule for `alias > 0`, interval
   15 seconds and `for` 15 seconds. Start the actual `o11y rules-worker` process.
4. Observe a finalized healthy pending instance at a quiet checkpoint. SIGTERM/drain the worker,
   require successful worker exit code zero and unchanged persisted definition/schedule/evaluation
   state, then restart the same frozen
   worker. Require firing with identical full labels, original active-since/value and consistent
   firing origin. Every instance must exactly match the independent seven-label fixture oracle
   (official discovered metric alias, fixture ID, job/service name and scope name/version/schema).
   No definition edit or schedule/clock manipulation manufactures this transition.
5. Optionally remove only `tables:read` from this owned installation's approved scopes through
   generated public Apps request/review clients. Require the same installation ID, exact owned
   Project list and approved grant. An independent fresh installation SDK must actually observe
   an authorization denial; the worker must record `error/not_found` at a logical slot after
   successful grant approval, retaining the firing
   episode. Record elapsed observation time, not an immediate-revocation claim. Restore the exact
   original grant and require healthy firing recovery. Errors are never successful empty vectors.
6. Send gauge zero with **the same full series identity**, not a new phase-labelled series.
   Verify both native/protobuf points and the new immutable version. Require a healthy resolved
   instance from a logical evaluation time at or after the zero point, retaining episode identity. Its source must be the exact independently verified two-point
   version, and the first point must still be younger than the engine's five-minute lookback.
   The expression supplies the comparison; vector presence itself is never treated as truthiness.
7. Disable through a typed definition replacement. Require its new revision/reset-to-never state
   and unchanged disabled status for more than one interval. This is an intentional edit reset,
   distinct from restart/error preservation.

Observed successful sources must name the exact Table, a separately verified immutable data
version, admitted sink revision and the official protocol/engine/mapping from descriptor discovery.
The harness reads rule status through the scoped repository. It does not present an installation
credential as an interactive user, and the producer must receive 401 from the generated human API
and a wrong-sink OTLP request.

## Failure handling and cleanup

Every attempt records exact source/artifact identities, known fixture resource IDs and manifest
location, observations and static failure stage. Evidence writes are best-effort and cannot skip
cleanup. The scenario budget is checked before new phases and bounds subprocess/poll/readiness waits;
public SDK calls retain their own finite transport deadline. Cleanup is always allowed to finish.

Stop the worker/server/helper, remove only exact labelled containers/network/PG volume, then
preview and execute validated public SDK cleanup. A grant restoration failure cannot skip resource
cleanup. Require fresh 404 reads for each created identity, the actual empty fixture manifest and
empty local ownership state before deleting generated key/token/certificate material. Do not edit
a manifest to conceal a leak. This first harness deliberately leaves live uninstall-denial proof
out; normal cleanup uninstalls after the worker stops. Project lifecycle deletion is not physical GC.

## Recorded result

Two attempts used the same frozen app artifacts. Attempt `zq9lq7uu` stopped after 0.219 seconds
with a saved-user `AuthorizationServiceError`, before provisioning any resources. Its generated
private directory and Docker ownership state were independently verified clean. The public SDK
`DeviceAuthBuilder.refresh_tokens(None)` then refreshed the existing saved login. Temporary
helper/features/manifests were restored byte-for-byte before artifact/source revalidation. No
new interactive login or consent was used. This failed preflight is not a worker qualification.

Attempt `zcuk14ic` passed with the real grant-change option. The scenario took 110.210 seconds
and cleanup 2.607 seconds, with zero scenario-budget overrun. Exactly two gauge points and two
valid Collector exports were used. Two generated producer-to-interactive calls returned 401;
two separate empty wrong-sink OTLP requests also returned 401. These negative requests are not
additional published points.

The stable points Table was `e00a6450-56b3-4d45-92fb-f9bcf576ed36`. Independent renewable
installation reads verified selected native fields, exact known point/resource/scope protobufs,
complete unique timestamps and the same native series identity. The first one-point version was
`01a1bbd2-54a7-7530-b61b-76f3bb216d05`; the final two-point version was
`01a1bbd3-62e9-7537-9a8d-f33b554e0267`. This is not an all-canonical-metrics-column oracle.

Rule `5bc51860-d243-4bd6-b2d2-8c2f8b8ca57c` evaluated `o11y_rules_probe > 0` using the
officially discovered alias, interval 15 seconds and `for` 15 seconds. Its healthy pending slot was
`1794152505509` ms. Clean SIGTERM exited zero, and the entire stopped pending state/definition/
schedule matched the prior observation. The restarted worker fired at `1794152520509` ms with
the original active-since time and exact seven-label fixture map. All successful observations
identified the admitted sink revision, exact Table/version and protocol 1 /
`prometheus-v0.316.0` / `otlp-underscore-suffix-v1`.

The owned installation's read grant was reduced through the public Apps SDK. Direct SDK denial
was observed 0.295 seconds after successful approval, 1.037 seconds including the grant change
call. Those are observations from this run, not an immediate or universal revocation guarantee.
The worker's fresh post-approval slot `1794152535509` recorded `error/not_found`; its full firing
instance, last-success time and source stayed equal to the previous firing observation. Restoring
the original grant produced healthy firing at a fresh post-restoration slot without changing
episode identity.

The actual zero point resolved the instance at logical time `1794152565509` ms. Its source was
exactly the independently verified final two-point version, and the first point was only 82,306
ms old, within the five-minute lookback. Thus this observation does not rely on ordinary
staleness to explain absence. The resolved instance retains its last-present value `"1"`.
Disabling produced definition revision 2, reset state to `never` and stayed unchanged for more
than one interval while the worker remained alive.

The Rust main, renewal helper and qualifier were frozen from clean `cc9f30e`; hashes and
compiler/lock identities are in the filtered report. The Go worker deliberately retains its
actual earlier build source `8971a12e97736358eba24f04a8ad75e59dd969f3`, SHA-256
`188e76872425c967902de1f8f93f1aee7bc2c6450eed68e634863982ce26077d`, Go 1.27.3 and
`go build -trimpath` provenance. Its unchanged module tree, go.mod/go.sum, exact main module,
pinned Prometheus/translator build identities, clean VCS state and native settings all passed
validation against the live candidate. It was not rebuilt or relabelled as Go source `cc9f30e`.
These are native macOS/arm64 app artifacts with local Docker dependencies, not a configured
Linux or GCP deployment proof.

Cleanup previewed and removed only the owned Project/Application/installation/Workload. Four
fresh operator SDK reads returned 404; the integration owner independently verified the actual
empty manifest, absent generated private directory, all recorded PIDs gone and empty exact-owner
Docker container/volume/network state. No fixture remains. Project removal is lifecycle deletion,
not proof of physical garbage collection. Committed JSON omits operator paths, credentials and
raw SDK error bodies; raw local evidence and immutable artifacts remain separately retained.

## Validation and limits

The integration owner reported all three offline Rust oracle tests and scoped all-target clippy
passing. Eleven local Python policy tests, scoped Ruff/typing, formatting and diff checks passed
before the run. The report update itself uses only local evidence inspection and invariant/JSON
checks; it does not rebuild or repeat the live run.

This qualifies one seeded metrics-only sink/rule, a real renewable installation credential flow,
selected native/known-protobuf data, ordinary graceful restart, grant-denial recovery and alert
condition transitions. It does not qualify operation beyond the original installation-token
expiry, live uninstall denial, hard-crash/lease-expiry recovery, multiple replicas, all metric
families, capacity, all canonical metrics fields, delegated-human APIs/browser, outbox delivery,
silences, recording writes, GCP or physical GC. The broader Task #15 acceptance remains open.
