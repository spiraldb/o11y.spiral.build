# o11y.spiral.build

One observability application installed into a Spiral Organization, with customer-owned
telemetry, configurable sinks and a native operating experience.

The clean-sheet implementation is tracked in
[Epic #1](https://github.com/spiraldb/o11y.spiral.build/issues/1).
It replaces [the prototype epic](https://github.com/spiraldb/spiraldb/issues/9790).
The accepted architecture is in [DESIGN.md](DESIGN.md); reusable platform ownership is in
[UPSTREAM.md](UPSTREAM.md).

## Current implementation

The foundation includes generated Rust/TypeScript APIs, public `@spiraldb/react` controls,
PostgreSQL sink state, SDK producer verification and bounded synchronous OTLP HTTP logs intake.
The public SDK writer appends and publishes to stable customer-owned Tables. Intake checks the
live installation; write/publication operations enforce destination permissions.

The opt-in real-service example passes stock Collector -> authenticated intake -> Table
publication -> independent SDK read. Protocol fixtures and separate Collector persistent-queue
checks cover additional local behavior. These are scoped development results, not production
capacity or availability claims.

The default binary exposes health and the browser setup shell. Runtime configuration, browser
login, sink management and query UI remain in progress under the epic's tasks. App-owned browser
requests use the generated `@o11y/api` client.

The existing `apps/logs/`, `packages/otel_schema/` and `infra/` directories contain the historical
Python/GCP prototype. Its scripts are not the new app's startup or deployment procedure.
The reviewed prototype work is preserved separately on
`archive/prototype-review-20261107` at `c755dc8`.

## Development

Read [AGENTS.md](AGENTS.md) for task ownership and validation boundaries. Bootstrap and run
commands for the foundation are in [the development reference](docs/development.md).

Development may use a pinned local Spiral checkout through `.upstream/spiraldb`.
This is an explicit source dependency, not a released SDK. Container builds need a matching
Linux source build or released artifact.

Orb Docker is available for integration testing. The platform's temporary local stack is
started from the selected Spiral source checkout with `./spiraldb/local_up.sh --local`.
New app integration orchestration belongs under `deploy/local/`.

No GCP deployment is authorized before Monday, 2026-11-09, and renewed login.

## Backend development references

- [Domain contracts](docs/domain-contracts.md): sink revisions, authority, buffer ownership,
  public SDK recovery, query budgets and source-aligned enrichment boundaries.
- [Telemetry representation](docs/telemetry-model.md): official OTLP types, canonical metric
  identity, lossless fixtures and the columnar storage boundary.
- [Standard Collector qualification](deploy/local/collector-qualification.md): stock OTLP
  receivers, persistent export queues, overflow backpressure and exact acknowledged-request
  replay after restart. No broker is required.
- [Logs intake](docs/otlp-intake.md) and [Table writer](docs/storage-adapter.md): bounded
  synchronous HTTP/protobuf logs publication, conventional retries and searchable native fields.
- [Sink state](docs/state-adapter.md) and [producer authentication](docs/auth-adapter.md):
  immutable PostgreSQL revisions and public SDK credential verification with a mandatory
  current installation check and platform-enforced write authorization.
- [Owned Spiral fixtures](docs/spiral-fixture.md): opt-in real-service provisioning, ownership
  checks and cleanup limited to the run.
- [Optional backend experiments](docs/local-integration.md): isolated PostgreSQL/JetStream,
  real restart/capacity checks and ownership-checked cleanup.

