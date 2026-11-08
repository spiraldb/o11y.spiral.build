# Linux container builds

These images package the configured Rust backend and static public TypeScript UI. They are
local source-build artifacts while the generic Spiral contract tooling remains an unreleased
source dependency. No image is pushed by these commands.

## Prepare source and build

Use an authenticated operator checkout of Spiral at the revision in
`toolchains/spiral-source.json`. The preparation step verifies that revision and rejects tracked
modifications, then exports a Git archive into a **new** directory. Untracked files, local
credentials, `.git`, native build caches and the app's host `.upstream` symlink are not inputs.
It rejects archive links that escape the destination. Do not point the named context at a
working directory containing operator credentials.

```sh
python3 deploy/container/prepare_spiral_context.py \
  /PATH/TO/PINNED/SPIRAL_CHECKOUT /PRIVATE/NEW/spiral-linux-source

docker buildx build --load --platform linux/arm64 \
  --build-context spiral-source=/PRIVATE/NEW/spiral-linux-source \
  -f deploy/container/backend.Dockerfile -t o11y-backend:local .

docker buildx build --load --platform linux/arm64 \
  --build-arg VITE_SPIRAL_CLIENT_ID=client_YOUR_PUBLIC_APP_ID \
  --build-arg VITE_SPIRAL_API_URL=https://api.spiraldb.dev \
  --build-arg VITE_SPIRAL_AUTH_URL=https://auth.spiraldb.com \
  --build-arg VITE_SPIRAL_RESOURCE_URL=https://api.spiraldb.dev \
  --build-arg VITE_O11Y_ORIGIN=https://YOUR_APP_ORIGIN \
  -f deploy/container/web.Dockerfile -t o11y-web:local .
```

Run these commands at the app repository root. The root `.dockerignore` admits only build
source and excludes host `target`, `node_modules`, `.upstream`, local env files and private
JWKs. The Spiral context is named explicitly and materialized from Git, not followed through a
host symlink. Neither Dockerfile accepts credentials or copies a native SDK archive.

The backend build installs the exact channel/components in `rust-toolchain.toml` and uses
`cargo build --locked --release -p o11y --bin o11y`. The SDK has default features disabled;
`tables`, `ring`, `private-key-auth` and `app-token-verifier` use its remote public transports.
The `embedded` feature is absent, so no `libspiral` or local query engine is linked. The Linux
builder has a C/C++ toolchain, CMake and pkg-config for dependencies such as AWS-LC selected by
other dependencies. The tested graph needs no protoc, flatc, FFmpeg or CUDA installation.
`CARGO_UNSTABLE_BINDEPS` allows Cargo to parse the pinned upstream workspace manifests.

The UI uses Node 24.14.1, npm 11.11.0, `npm ci`, typecheck, and Vite build. Browser settings are
public build arguments compiled into JavaScript. Rebuild the UI to change them. Do not pass
JWKs, bearer tokens, database DSNs or private environment files as build arguments. An omitted
client ID produces the existing explicit "setup needed" screen. An omitted resource URL uses
the browser SDK configuration's API URL default. Supply the actual stack resource audience
when its grants differ. Register `/oauth/callback` and the UI's allowed CORS origin on the
Spiral Application; the callback is a public SPA route, not an app token endpoint.

Base image **index digests** and package/source locks are pinned in the Dockerfiles. Debian
APT package indexes remain live, so this is a repeatable locked-source build, not a claim of
bit-identical output or a vendored/offline build. Private source access is resolved before
building; Cargo's public registry/Git dependencies and public npm packages still need network.
Only linux/arm64 has been built locally; changing `--platform` requests a separate native or
emulated build and needs its own qualification. No cross-architecture performance claim is made.

## Runtime boundaries

The backend runs as UID/GID 65532 and listens on `0.0.0.0:8080`; its entrypoint is the Rust
process. SIGTERM and SIGINT enter Axum graceful shutdown. Configure it with the variables in
[the runtime reference](../../docs/runtime.md), delivered by the operator at runtime. Mount
only the required Application JWK read-only with matching UID/private permissions. There are
no default runtime credentials, personal login discovery, or build-time secret files.

Current database transport supports only loopback or a Unix socket, not remote PostgreSQL TLS.
An external database DSN is not made functional by these images. A reviewed colocated/proxy
connection or platform TLS support is still needed before qualifying such deployment. The
backend must actually start with all required configuration; health-only startup does not prove
that the configured platform/DB path works.

The web image uses unprivileged nginx UID/GID 101 on port 8080. Its runtime
`O11Y_BACKEND_ORIGIN` defaults to `http://backend:8080`; that host must resolve when nginx
starts. The operator supplies an internal backend origin if different. `/api/` and `/sinks/`
are proxied unchanged to it, while `/oauth/callback` and other SPA paths serve `index.html`.
Missing assets remain 404. UI and app routes therefore share the public origin; direct public
Spiral SDK calls retain their separately configured stack origin. Configure public HTTPS,
external routing and the canonical app origin outside these images. This nginx configuration
qualifies HTTP/protobuf forwarding only; it does not configure a public gRPC ingress. Public
gRPC ingestion needs a separate TLS ingress with HTTP/2 and ALPN plus gRPC-aware proxying
at the fixed standard OTLP service paths (for example,
`/opentelemetry.proto.collector.logs.v1.LogsService/Export` and
`/opentelemetry.proto.collector.trace.v1.TraceService/Export`). Use a standard TLS/gRPC
reverse proxy to the backend; do not route those paths through this HTTP SPA fallback or
disable transport security on the Collector's credential extension.

Nginx uses SIGQUIT for graceful shutdown. `/healthz` checks the static server only;
`/api/health` checks the backend shell through the proxy. Neither is a readiness proof of
live Spiral writes, queries, OAuth installation, or database availability. The image contains
no deployment orchestration, service credentials or cloud configuration.

## Local smoke qualification

```sh
python3 deploy/container/smoke.py \
  --backend o11y-backend:local --web o11y-web:local
```

The runner creates a uniquely named, ownership-labelled private Docker network and containers
with random loopback-only published ports. It supplies no credentials or runtime installation
configuration. It checks both runtime UIDs, health, same-origin API proxying, SPA callback
fallback, asset serving/404 behavior, and zero exit status after backend SIGTERM and nginx
SIGQUIT. Ownership is checked before removing only those resources. It does not stop or prune
shared containers/images. Images and normal Docker build cache remain available for review.

### Recorded local result

On 2026-11-08, Orb Docker 29.8.2 / Buildx 0.37.2 built both images for **linux/arm64** from
app base `7d472516c50d30b9b6782976378eb1f63acfa3ac` plus the SIGTERM lifecycle fix. The named
Spiral source context was `effb33017ee6039e2b0a69528200df81ec61e19d`. Rust installed
`1.101.0-nightly (7189d39d9 2026-10-22)` from `nightly-2026-10-23` and completed the locked
release build. UI `npm ci`, typecheck and build passed inside Linux.

The credential-free smoke passed backend health 200, static health 204, proxied API health 200,
callback fallback 200, missing assets 404, both non-root UIDs, and exit codes `[0, 0]` after
SIGTERM/SIGQUIT. Ownership-labelled containers and network were removed. Local image/build
cache remains; it is not a deployment or a published release. No configured installation,
PostgreSQL connection, ingestion, query, OAuth journey, or gRPC ingress was exercised here.

The UI build retains Vite's upstream `use client`/large-chunk warnings. BuildKit also flags
`VITE_SPIRAL_AUTH_URL` by name as potentially sensitive: it is an explicitly public OAuth
server URL, not a credential. No private values were supplied as build arguments.
