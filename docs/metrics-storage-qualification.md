# Metrics storage qualification

`crates/o11y-storage/examples/qualify_metrics.rs` is an opt-in, bounded real-service
storage check. It creates one stable points Table under a **fresh owned fixture Project**,
appends two batches through `SpiralMetricsWriter`, and uses an independent renewable
installation SDK client to reopen and read it. This qualifies fixture storage mechanics;
it does not qualify interactive delegated-user authorization, Collector delivery, metric
arithmetic, aggregation, physical pruning or production availability.

Prepare the pinned source and create a new Project/Application/approved installation/Workload
with [the owned fixture helper](spiral-fixture.md). Generate fresh ephemeral app and producer
keys using standard crypto tooling: private parent directory 0700 and files 0600. Supply only
public JWKs to the fixture helper. No saved user token is copied; ordinary SDK login refresh
is separate from this example. The example uses the registered private app JWK with the
public SDK `PrivateKeyJwtProvider` and `trusted_issuer(installation_id, source)`, never an
ambient personal credential or a static installation-token fallback.

```sh
cargo run -p o11y-storage --example qualify_metrics -- \
  /private/run/manifest.json /private/keys/app-private.json \
  https://scandal.spiraldb.dev \
  ad721eff-bf34-4ae2-9c0b-1d073219a0e9 \
  9f20d645-588c-4fd7-81f9-d63a7cba2795
```

The final arguments are the integration host's approved schema and processor UUIDs, not
resource authority. The example uses sink revision 1 from the manifest and creates the
`main/metrics_qualification` binding only in its explicit fixture Project. It verifies an
existing empty binding's schema and refuses a nonempty Table, so rerunning a partial
publication cannot silently grow load. Do not retry an ambiguous create/publish blindly.
It records the exact Table/branch/path/processing IDs in a new 0600 `metrics-binding.json`
beside the ownership manifest before publishing points. That metadata contains no credentials.
The fixture Project remains the cleanup ownership boundary even if the example fails.

The check writes 144 raw points: 128 noise points, one sparse exact integer, and 15 points
covering every official family plus numeric/list/staleness cases. It verifies:

- Native metric-name and binary canonical-series filters return the sparse row with a one-row
  limit beyond preceding noise. Time predicates are supplied before the native limit.
- Two publications retain the same Table ID and expose different immutable Table versions.
- Gauge/sum numbers preserve int64 separately from binary64, including `9007199254740993`,
  `i64::MIN`, infinities, a NaN payload and negative zero. Native floats use bit comparisons;
  known official protobufs use deterministic bytes, because NaN is unequal to itself in Rust.
- Explicit/exponential histograms and summaries retain typed ordered native list children;
  null parents, present empty lists, UInt64 count widths and quantile order stay distinct.
- Official point, empty-point Metric descriptor, Resource and InstrumentationScope bytes and
  canonical identities round-trip, including exemplars and typed point attributes.
- Duplicate source intervals remain distinct raw points with identical canonical series identity.
  A stale missing-value Number point retains null numeric fields, its flag and ignored gauge
  start time. Nothing is converted into a zero or accumulated.
- Bounded raw selection reports explicit point-limit truncation using native lookahead.

A whole-run deadline is 180 seconds; each search has a 20-second deadline and a 4 MiB
conservative response budget. The independent all-column scan is capped at 200 rows.
Errors print only an opaque stage, never keys, tokens, telemetry payloads or SDK error bodies.
The initial creation and each successful phase print only resource IDs and stage names.

## Observed service run

On 2026-11-08 (America/New_York), this check passed against
`https://api.spiraldb.dev`, `https://auth.spiraldb.com` and
`https://scandal.spiraldb.dev`. The source SDK pin was
`effb33017ee6039e2b0a69528200df81ec61e19d`; the client Vortex/Arrow pin was
`7d003295d19d3ba14cbf22e3cc556f656851c2a4`, with official OTLP protobuf
`opentelemetry-proto 0.32.0`. Deployed service source revisions were not exposed by this check.

The fresh owned Project was `o11y-fixture-028906`; the stable Table was
`20a1f481-3896-4a2d-998c-6771ec47c067` at `main/metrics_qualification`.
The first publication read version `01a1b9a9-4b45-7646-a8b9-3046bbf4d31b`;
the final independent read saw `01a1b9a9-617c-7337-8fee-206fd1d04303` and exactly 144 rows.
These are fixture evidence, not supported identifiers for future runs.

The fixture remains active for the separately coordinated configured PostgreSQL + stock
Collector qualification. No more writes come from this storage example after release.
The integration owner must coordinate cleanup after all shared runs: use the fixture helper's
exact ownership checks, verify expected lifecycle/read denials, stop only owned processes and
remove only the generated private keys. Never delete object paths or unrelated resources.
No GCP deployment, benchmark, metric evaluator or performance claim is part of this check.
