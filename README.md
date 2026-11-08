# o11y.spiral.build

One observability application installed into a Spiral Organization, with customer-owned
telemetry, configurable sinks and a native operating experience.

The clean-sheet implementation is tracked in
[Epic #1](https://github.com/spiraldb/o11y.spiral.build/issues/1).
It replaces [the prototype epic](https://github.com/spiraldb/spiraldb/issues/9790).
The accepted architecture is in [DESIGN.md](DESIGN.md); reusable platform ownership is in
[UPSTREAM.md](UPSTREAM.md).

## Current implementation

This branch is the implementation foundation, not a completed observability service.
It establishes Rust/TypeScript tooling, generated API bindings and a real health endpoint.
The browser shell uses the public `@spiraldb/react` theme and controls, with the generated
`@o11y/api` client for application-owned endpoints.
Installation, sink management, ingestion and signal queries are delivered by the epic's tasks;
their acceptance must be verified against real services before they are advertised as working.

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
