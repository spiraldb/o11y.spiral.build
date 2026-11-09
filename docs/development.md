# Application foundation

The Rust binary has a configured mode for delegated sink resource APIs, bounded log search
and synchronous OTLP HTTP/protobuf logs publication. See [runtime configuration](runtime.md).
Without those settings, liveness remains available and tenant operations fail closed.

App resource routes and Rust/TypeScript clients are generated from `contracts/o11y.yaml`.
OTLP retains its specified protocol types. The public SDK owns browser OAuth, while the
server verifies and forwards the original delegated user credential. Background ingestion
uses a separate renewable installation identity.

The HTTP runtime combines intake, publication and interactive queries. A separate
`rules-worker` command runs bounded durable alert evaluation; see [metric alert rules](alert-rules.md).
Local setup needs no GCP credentials and performs
no GCP deployment. Browser sign-in/rendering and deployed production behavior require their
own qualification.

## Preview and test the web client

From the app repository root, use the Node version in `.node-version` and the npm
version in `package.json`.

```sh
npm ci
npm run dev
```

Open `http://127.0.0.1:5183/docs` to preview the install, sink setup, Collector, and
log exploration guide. This preview and the web checks below use the checked-in
TypeScript client and public npm packages. They work without a Spiral source
checkout, a running backend, or an Application registration.

```sh
npm run typecheck
npm test
npm run build
```

## Prepare the Rust backend and contract tools

Use the pinned Rust toolchain in `rust-toolchain.toml`, the Node and npm versions
above, Python 3.12 or newer, and uv. Backend builds and contract regeneration
currently require access to the private Spiral source revision in
`toolchains/spiral-source.json`.

```sh
python3 scripts/setup-spiral.py --source /path/to/spiraldb
python3 scripts/contracts.py --check
```

The supplied Spiral checkout must have the pinned revision and no tracked changes.
The setup and generation commands reject dirty source by default; a matching HEAD
alone is insufficient. The setup script links the checkout at ignored
`.upstream/spiraldb` and leaves the checkout untouched. Alternatively,
`python3 scripts/setup-spiral.py --clone` prepares a separate pinned clone if Git
can access the private repository.

The Rust workspace explicitly excludes the source checkout so Cargo uses the
dependency's own workspace metadata. Version 0.1.14 of the Spiral Rust SDK and
`spiral-contract` is published. A source-free build of the app used staged packages
in the [release rehearsal](https://github.com/spiraldb/o11y.spiral.build/issues/22).
A full development setup using published dependencies still needs the public Axum
transport and versioned generator bundle tracked in
[Spiral #9828](https://github.com/spiraldb/spiraldb/issues/9828) and
[PR #9861](https://github.com/spiraldb/spiraldb/pull/9861).

## Run the application

```sh
cargo run --locked -p o11y
```

The default address is `127.0.0.1:8080`. Set `O11Y_BIND` to change it. A separate
terminal runs the browser UI after `npm ci`:

```sh
npm run dev
```

Vite serves the UI on `127.0.0.1:5183` and proxies `/api` and `/sinks` to
`http://127.0.0.1:8080`. `O11Y_API_ORIGIN` changes this development proxy target.
Production web serving is not configured by the Vite development proxy.

The web app uses released `@spiraldb/sdk` BrowserAuth/Client and `@spiraldb/react`
themes, controls, auth hooks and Project selection. It uses no private Studio packages.
Configure a registered Application using [the web guide](../apps/web/README.md); its client ID
must match the backend, and its exact callback/CORS origin must match the running UI.

## Change the API

Author changes in `contracts/o11y.yaml`, then regenerate all bindings:

```sh
python3 scripts/contracts.py
```

Commit the authored source, generated IR/OpenAPI, Rust models/interface/router/client,
and TypeScript package together. Do not edit generated files. Protocol-prescribed
OTLP and OAuth endpoints retain their standard bindings when implemented.

The shared model crate reuses generated sink identities, revisions, and signals.
Its buffer/replay/checkpoint and publication-ledger boundaries are internal domain
interfaces, not another HTTP representation. They are optional foundations for a future
asynchronous mode. Start with synchronous SDK publication before acknowledgment and
documented at-least-once retries; unknown commit responses may produce duplicates.
A separate buffer or app recovery ledger is not required. See
[domain contracts](domain-contracts.md) for the optional interfaces and their limits.

An accepted envelope contains the admitted OTLP subset after policy processing,
preserving the remaining types losslessly. Rejected records and pre-redaction values
must not remain in its payload. Its sink reference names a retained immutable revision, including
processor version, signal schema contract, and destination bindings. Implementations
must preserve it while backlog or publication recovery refers to it, even after
sink deletion. Retaining this snapshot must not extend current authorization.

Buffer positions include the stream, stream incarnation, routing partition, and
sequence. Incarnations survive ordinary restarts and change on recreation. Shared
streams can interleave sinks: A at sequence 1 and 3 cannot authorize trimming B at
sequence 2. The eventual replay/checkpoint protocol must enforce this isolation.

## Validate changes

```sh
python3 scripts/contracts.py --check
uv tool run ruff@0.17.4 format --check scripts/contracts.py scripts/setup-spiral.py scripts/spiral_source.py scripts/test_spiral_source.py
uv tool run ruff@0.17.4 check scripts/contracts.py scripts/setup-spiral.py scripts/spiral_source.py scripts/test_spiral_source.py
uv run --isolated --no-project --with opentelemetry-proto==1.38.0 python -m unittest discover -s scripts -p 'test_*.py'
cargo fmt --check
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
```

At a virtual workspace root, `cargo fmt` covers the application members. Avoid
`--all` for this source-linked development setup: it recursively discovers the
entire external Spiral workspace, including unrelated artifact dependencies.

Use crate/test-scoped Rust commands while iterating. The HTTP integration test
uses an ephemeral loopback port and the generated client against the generated
server. The TypeScript suite explicitly limits discovery to application packages,
excluding the linked upstream checkout.

The foundation workflow is `.github/workflows/foundation.yml`. It runs on pull
requests, pushes to `develop` and `feat/installed-observability`, and tag pushes.
Open a draft PR for branch feedback or run the workflow manually for full checks.
On a PR that changes only web source or static assets (`apps/web/src/`,
`apps/web/public/`, and `apps/web/index.html`), the Rust job skips backend setup
and checks; the web, script, and other CI jobs still run. Pushes to `develop` run
the full suite before qualifying a release.

The `web-and-scripts` job needs no private source credential. When the Rust job
runs its full checks, it checks out the pinned private source and requires a read-only
`SPIRAL_SOURCE_READ_TOKEN` Actions secret with access to `spiraldb/spiraldb`.
The ordinary repository token cannot read that repository. The Rust job fails
explicitly when the full checks need the credential and it is absent, including
fork pull requests that do not receive repository secrets. Do not copy personal
developer credentials into repository secrets. Release packaging in #9828 must
remove this private source prerequisite for an independently buildable public
fork. Local results do not imply the workflow has run or that this CI credential
has been configured.
