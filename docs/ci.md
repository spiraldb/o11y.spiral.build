# CI and deploys

`.github/workflows/ci.yml` checks every pull request, every push to `develop` and, nightly, all
of `develop` from scratch. Its one required check is `CI`. `.github/workflows/deploy.yml` ships
`develop` to Cloud Run after a green `CI` run there ([deploy/gcp](../deploy/gcp/README.md)).

```text
plan ──► lint ─────────────────────────────────────────────┐
     ├─► rust-lint (RunsOn, 16 CPU, sccache on S3) ─────────┤
     ├─► rust-test (RunsOn, 32 CPU, sccache on S3) ─────────┤
     ├─► web-test, go-test ─────────────────────────────────┼─► ci-ok (the `CI` check)
     ├─► otlp-forwarder (Worker or API changes) ─────────────┤
     ├─► qualify (one leg per Docker qualification) ────────┤
     └─► image-test (when a change touches the images) ─────┘
```

| Job | Runs |
| --- | --- |
| `lint` | Everything that compiles nothing, at once: rustfmt, ruff, gofmt, shellcheck, actionlint and zizmor, the script and deploy helpers' unit tests and the planner's own checks |
| `rust-lint` | Clippy with warnings denied and `cargo deny` |
| `rust-test` | Every Rust test under nextest, including the ignored qualifications against the real Prometheus reference evaluator. PostgreSQL tests start their own containers. |
| `web-test` | The web app and generated client: typecheck, vitest and the production build |
| `otlp-forwarder` | [OTLP forwarder](../workers/otlp-forwarder/README.md) unit tests, Wasm Clippy, Wrangler dry run and local workerd smoke test |
| `go-test` | The Prometheus reference evaluator: `go mod verify`, vet, race tests and govulncheck |
| `qualify` | The local dependency stack, the stock Collector's persistent queue and its JWT bearer credentials, one Docker leg each |
| `image-test` | The image pair `deploy.yml` ships, built the same way and smoke-tested, without pushing |

Each job's commands are one `just ci-<job>` recipe in `tools/ci/ci.just`, so a job runs locally
as CI runs it. `mise install` installs the pinned tools (`mise.toml`); `just` lists the
repository's other recipes, such as `just lint`, `just test` and `just fmt`.

## The planner and the result cache

`plan` runs `tools/ci/planner.py plan --github` with plain `python3` on the smallest hosted
runner. It reads `tools/ci/jobs.toml`, which lists the files each job reads.

1. **Selection.** A job runs when the change touches one of its inputs: the diff of a pull
   request's merge commit against its base, or of a push against `before`. A change to the
   planner, the shared actions, the recipes or the tool pins selects every job. A change to one
   job's block in `ci.yml` selects that job; a change to the workflow's header selects every job.
   A push to `develop` selects every job except `image-test`, which `deploy.yml` builds anyway.
   Scheduled and manual runs select everything.
2. **Keys.** Each job's key hashes the blob IDs of every file it reads, its block in `ci.yml` and
   the workflow header. A rebase onto unrelated changes keeps the key.
3. **Result cache.** A job's last step, `.github/actions/record-pass`, uploads an artifact named
   after its key. The planner skips a selected job whose key already has one from this
   repository (not a fork), so no runner starts. Markers last 14 days. A pull request that passed
   usually makes the `develop` push of the same tree skip everything, so its deploy starts within
   a minute. The `ci:no-cache` label, the `no_cache` input of a manual run, scheduled runs and
   fork pull requests bypass the cache.
4. **Claims.** Every tracked file must be an input of some job, a planner file or listed in
   `files.inert`. `just ci-planner`, part of `lint`, fails on an unclaimed file and on a pattern
   that matches nothing, so a move cannot silently empty a job's inputs.

The step summary of `plan` lists each job with why it runs or was skipped. To see what a change
would run, use `just ci-plan` (against `origin/develop`), or
`python3 tools/ci/planner.py plan --base REV --lookup` to also look up passes.

`ci-ok` reads only `needs`: it passes when the planner succeeded, every planned job succeeded and
every other job was skipped. `supersede` cancels a pull request's older runs.

## Runners and caches

`rust-lint`, `rust-test` and `image-test` run on on-demand RunsOn machines (`spot=false`: a spot
reclaim would fail the gate). Each starts from an empty `target/` and compiles through sccache,
whose storage is RunsOn's S3 cache bucket (`.github/actions/setup-rust`). sccache keys each unit by
its compiler inputs and is shared across branches, so a run compiles only changed crates and their
dependents. It cannot cache procedural macros, build scripts or links, which every run repeats.
Both Rust jobs build under the `ci` cargo profile, without debuginfo or incremental compilation.
Clippy compiles dependencies to metadata only, so `rust-lint` and `rust-test` reuse their own
earlier units rather than each other's. Cargo's downloads, the toolchain and Go's modules come from
`actions/cache`, which RunsOn also keeps in S3.

The other jobs run on GitHub-hosted runners: their work takes seconds, and a hosted runner starts
faster. `mise-action` caches their tools.

Pull requests write the CI caches, so nothing that ships reads them. `deploy.yml` runs on a RunsOn
machine without the S3 cache and restores its release build from GitHub's Actions cache, whose
entries `develop` writes and pull requests cannot.

## Secrets

No CI job reads the private Spiral source: the Rust jobs build against the published Spiral
crates. The contract generator still runs from that source, so CI does not check the generated
bindings; run `just contracts-check` after changing `contracts/o11y.yaml` or the Spiral crates
([development](development.md#change-the-api)).

## Adding a job

Prefer adding a check to an existing job's recipe. Otherwise add a `[jobs.<job>]` table to
`tools/ci/jobs.toml` and a job to `ci.yml` with `needs: plan`,
`if: fromJSON(needs.plan.outputs.run)['<job>']`, a `just ci-<job>` step and a last
`./.github/actions/record-pass` step, and list it under `ci-ok`'s `needs`. `just ci-planner`
checks that the three agree.
