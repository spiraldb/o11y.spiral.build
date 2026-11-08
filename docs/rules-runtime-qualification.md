# Rules-worker runtime qualification procedure

This opt-in harness is **not run or live-qualified yet**. It is source for a bounded proof of
the configured worker, public installation SDK, official Prometheus CLI and migrated PostgreSQL.
Source-only policy tests do not establish a real worker or remote authority result.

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

## Current validation status

The integration owner reports all three new offline Rust oracle tests and scoped all-target
clippy passing, including the nonsemantic lint correction at `b48de9b`. This agent did not build
Rust because its completed target was removed and cold builds are prohibited. Eleven local Python
policy tests pass, with scoped Ruff/typing checks. They cover manifest/profile isolation,
module/engine/dependency/VCS/native build identity, tamper/path validation, absence/error/episode
semantics, graceful worker termination, exact final snapshot/non-staleness and owned grant scope.
No live fixture, credentials, application worker/server or Docker resource has been created by
this source work. No live evidence exists yet.
