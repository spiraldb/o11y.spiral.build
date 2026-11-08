# Public SDK range execution qualification

`crates/o11y-query/examples/qualify_spiral_range.rs` is an opt-in, bounded proof of the
Rust execution host over actual Spiral Tables and the official Go Prometheus worker. It
uses a renewable **installation** fixture SDK Project solely to qualify execution mechanics.
It does not qualify delegated-human HTTP authorization, browser OAuth, interactive identity,
cloud deployment, scan cost or performance. Interactive requests must retain the separately
implemented delegated user authority; this example introduces no fallback for them.

## Reproduce in a fresh owned fixture

Use the public SDK [fixture provisioner](spiral-fixture.md) with uniquely named resources,
private generated Application/producer keys (0700 directory, 0600 files), and public JWKs
only in platform registration. Its Project-only grant and exact owned manifest are required.
No existing Project, Application or grant is overwritten. Build the committed worker and
supply its absolute path; no binary or credential is committed:

```sh
(cd adapters/prometheus && go build -o /private/tmp/o11y-prometheus .)
CARGO_UNSTABLE_BINDEPS=true cargo run -p o11y-query --example qualify_spiral_range -- \
  OWNED_MANIFEST PRIVATE_APP_JWK /private/tmp/o11y-prometheus \
  https://scandal.spiraldb.dev
```

The example checks the live exact active installation/app/Org binding and refuses an
existing or unverified `main/range_qualification` binding. It creates one empty metrics-schema
Table, publishes the binding, then appends and publishes exactly **15 points** through the
ordinary installation-authenticated metrics writer. Ambiguous publication is an error; the
example never automatically resends or overwrites data. It creates no long-lived server,
container, local database or token file. The ordinary Go worker children receive no SDK keys
or credentials and are reaped by the execution host.

An independently constructed renewable installation client reopens the actual stable Table.
Each host request opens one immutable SDK source; all result Table/version IDs must equal
the independently recorded fixture identity/version. The suite checks:

- Official `describe` maps Gauge `temperature`/unit `Cel` to `temperature_celsius`, with
  exact protocol, engine, mapping and source provenance.
- `temperature_celsius * 2` returns 4, 8 and 16 at exact 10-second steps starting at
  millisecond timestamp `1700000000001`. A repeated equivalent raw point does not duplicate
  the result; the missing-value stale point removes the final sample.
- Cumulative `requests_total` returns 10, 20, 5 and 15. Its changed start timestamp and
  decreasing value produce exactly one reset in `resets(requests_total[31s])`.
- Cumulative explicit histogram counts are 2, 4 and 6. Each has half its observations in
  the finite bucket with upper bound 1, so `histogram_quantile(0.5, latency_seconds_bucket)`
  is exactly 1. These are independent simple fixture expectations, not a second evaluator.
- A later empty window uses bounded same-version descriptor fallback and returns no invented
  samples. Legacy Summary evaluation and conflicting same-time Gauge observations fail.
- The actual complete SDK reader rejects a lowered one-point input budget instead of returning
  partial input. This does not claim the host's fixed 20,000-point ceiling was filled.

`range-qualification.json` records nonsensitive identities and passed checks next to the
owned manifest. Optional `--verify-only` rechecks the existing proof without writes and
requires its exact recorded Table/version; it is useful only while the owned fixture remains
active. That repeat mode compiled and passed scoped lint but was not exercised in this live run.
Conflicting input mapped to `Corrupt` at the observed checkpoint; the separately reviewed policy
maps it to `Unsupported`. The example accepts these two explicit refusal classifications,
never unavailability or successful/partial evaluation, across that policy change.

## Recorded result and cleanup

On 2026-11-08, app checkpoint `16f2ff0`, public SDK pin `effb33017e`, and the committed
worker source (unchanged from `fee9cd1`) passed the live suite. Owned Project
`o11y-fixture-349473` contained one metrics Table with 15 raw points,
`5ea0e7f8-7d9e-453e-b9c2-127219952c90`, version
`01a1b9e8-b93a-7270-82f9-8419e1c564d8`, at `main/range_qualification`.
No query-result approximation, truncated raw search input or personal credential substitution
was used. The proof stops at core execution; generated API/delegated authorization tests and
human OAuth remain separate evidence.

After the coordinator released the fixture, ownership-checked cleanup preview and execution
completed. Public generated SDK reads returned 404 for the exact Project above, Application
`client_GhsHkyDIipq9`, installation `inst_Uyt2qtZK5ApV`, and Workload `work_XsbcsHKtzIk0`.
The manifest has `resources: {}`. Only after those checks, the generated private key directory
was destroyed; nonsensitive proof, cleanup evidence and empty manifest remain. No worker child
remained. No shared containers, unrelated resources or user credential files were removed.
Project removal is lifecycle deletion, not an assertion of physical storage garbage collection.

The example compiled and scoped all-target clippy/strict rustdoc passed. Dependency cleanup,
licenses/bans and audit passed (only the existing allowed `paste` maintenance warning). The added dev-only
SDK auth feature and dependencies reuse existing pinned packages. No live delegated-human,
Linux configured execution, cloud deployment or benchmark claim is made.
