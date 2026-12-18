# Application foundation

The Rust binary has a configured mode for delegated sink resource APIs, bounded log search
and synchronous OTLP HTTP/protobuf logs publication. See [runtime configuration](runtime.md).
Without those settings, liveness remains available and tenant operations fail closed.

App resource routes and Rust/TypeScript clients are generated from `contracts/o11y.yaml`.
OTLP retains its specified protocol types. The Rust HTTP host handles the OAuth callback,
stores the user session in encrypted HttpOnly cookies and forwards the verified delegated
credential to Spiral. Background ingestion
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
above, Python 3.12 or newer, and uv. The backend depends on the published `spiral-sdk`,
`spiral-contract` and `spiral-contract-axum` crates, so building it needs no Spiral source.
Their features select no embedded runtime, so no native `libspiral` archive is needed either.

Contract regeneration and the [Spiral fixtures](spiral-fixture.md) run from the private
Spiral source revision in `toolchains/spiral-source.json`: the commit the published crates in
`Cargo.lock` were released from. Move it to the new release's commit (its `native-runtime.json`
`source_sha`) when the Spiral crates change.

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

The contract generator is not published yet; its versioned bundle is tracked in
[Spiral #9828](https://github.com/spiraldb/spiraldb/issues/9828).

## Run the application

```sh
cargo run --locked -p o11y
```

The default address is `127.0.0.1:8080`. Set `O11Y_BIND` to change it. A separate
terminal runs the browser UI after `npm ci`:

```sh
npm run dev
```

Vite serves the UI on `127.0.0.1:5183` and proxies `/session`, `/oauth/`, `/spiral/`, `/api/`,
`/sinks/` and `/projects/` to the app's Worker under `wrangler dev` at `http://127.0.0.1:8787`
([Worker](../apps/worker/README.md#local-development)). `O11Y_WORKER_ORIGIN` changes this
development proxy target. Production web serving is not configured by the Vite development proxy.

The web app renders through released `@spiraldb/appkit`'s `SpiralApp` and uses released
`@spiraldb/sdk` and `@spiraldb/react`. It uses no private Studio packages. Configure a registered
Application using [the web guide](../apps/web/README.md); its client ID must match the backend.
The Worker signs people in at the exact HTTPS `/oauth/cookie/callback` URL.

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

Use crate/test-scoped Rust commands while iterating. The HTTP integration test
uses an ephemeral loopback port and the generated client against the generated
server. The TypeScript suite explicitly limits discovery to application packages,
excluding the linked upstream checkout.

`mise install` installs the pinned tools in `mise.toml`, and `just` lists the repository's
recipes: `just fmt`, `just lint`, `just test`, `just test-web` and the `just ci-<job>` recipes
that CI's jobs run. [CI and deploys](ci.md) describes the workflow, which jobs a change runs and
the result cache.

CI needs no access to the Spiral source, so it does not run `python3 scripts/contracts.py --check`;
run it locally whenever a change touches the contract or the Spiral crates.
