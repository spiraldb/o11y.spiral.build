# o11y.spiral.build

One observability application installed into a Spiral Organization, with customer-owned
telemetry, configurable sinks and a native operating experience.

The clean-sheet implementation is tracked in
[Epic #1](https://github.com/spiraldb/o11y.spiral.build/issues/1).
It replaces [the prototype epic](https://github.com/spiraldb/spiraldb/issues/9790).
The accepted architecture is in [DESIGN.md](DESIGN.md); reusable platform ownership is in
[UPSTREAM.md](UPSTREAM.md).

## Current implementation

The configured Rust service exposes delegated sink create/read/update/list and bounded log
search, plus exact-sink-authenticated OTLP HTTP/protobuf logs intake. It uses PostgreSQL
configuration and renewable installation credentials to publish to stable customer-owned
Tables through the public SDK. Without runtime configuration, only liveness is usable and
tenant operations fail closed. The separate web app needs a registered Application to sign in.

The browser uses released public `@spiraldb/sdk` BrowserAuth and `@spiraldb/react` components
for sign-in, installation setup, Project selection, sink management and log exploration.
App-owned requests use the generated `@o11y/api` client and the same delegated user credential.
Interactive requests never use the broader background installation credential.

Real-service checks cover stock Collector -> authenticated intake -> Table publication ->
independent SDK reads, plus native time/service/severity/sink and literal text filters before
limits. A sparse record beyond 300 earlier rows is returned with a one-row limit. These checks
use an explicit installation fixture; human browser OAuth and live delegated-user exploration
remain separate qualification. Browser rendering has not been checked in the current locked
and browser-disabled environment.

Metrics/traces have official protocol models and fixtures, but their running intake/query/UI,
producer refresh inside a Collector, tail/pagination, production deployment and wider operational
capabilities remain under the epic's tasks. No capacity or production availability claim is made.

The existing `apps/logs/`, `packages/otel_schema/` and `infra/` directories contain the historical
Python/GCP prototype. Its scripts are not the new app's startup or deployment procedure.
The reviewed prototype work is preserved separately on
`archive/prototype-review-20261107` at `c755dc8`.

## Development

Read [AGENTS.md](AGENTS.md) for task ownership and validation boundaries. Bootstrap and run
commands are in [the development reference](docs/development.md). Configure the service using
[the runtime guide](docs/runtime.md) and browser settings in [the web guide](apps/web/README.md).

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
- [Control API](docs/control-api.md) and [delegated authentication](docs/delegated-auth.md):
  resource-scoped sink operations and user-authorized queries.
- [Logs intake](docs/otlp-intake.md) and [Table writer/search](docs/storage-adapter.md): bounded
  synchronous HTTP/protobuf logs publication, conventional retries and searchable native fields.
- [Sink state](docs/state-adapter.md) and [producer authentication](docs/auth-adapter.md):
  immutable PostgreSQL revisions and public SDK credential verification with a mandatory
  current installation check and platform-enforced write authorization.
- [Owned Spiral fixtures](docs/spiral-fixture.md): opt-in real-service provisioning, ownership
  checks and cleanup limited to the run.
- [Optional backend experiments](docs/local-integration.md): isolated PostgreSQL/JetStream,
  real restart/capacity checks and ownership-checked cleanup.
