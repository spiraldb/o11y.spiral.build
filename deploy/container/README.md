# Linux container builds

These images package the configured Rust backend and static public TypeScript UI. Building
the backend currently uses pinned Spiral source for the contract transport and SDK features
used by the app.

See the [Cloud Run deployment guide](../gcp/README.md) for the GCP service and
automatic releases from `develop`.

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
`cargo build --locked --release -p o11y --bin o11y` plus the locked release
`o11y-ingest` renewal example. The SDK has default features disabled;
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
Both images built and passed the paired smoke on linux/amd64 at app revision
`97583a62d1ad6cf2076d80f082dc9410bbaf49e4`. A configured run with PostgreSQL 17.6
and a loopback Application startup fixture returned readiness 200, then 503 while
PostgreSQL was stopped, then 200 after restart. The same backend process served
liveness throughout. The migration ledger matched before and after the restart.
The earlier configured Spiral intake qualification used linux/arm64. See
[the deployment task](https://github.com/spiraldb/o11y.spiral.build/issues/22) for
artifact identities and the remaining live Spiral qualification.

## Runtime boundaries

The backend runs as UID/GID 65532 and listens on `0.0.0.0:8080`; its entrypoint is the Rust
process. SIGTERM and SIGINT enter Axum graceful shutdown. Configure it with the variables in
[the runtime reference](../../docs/runtime.md), delivered by the operator at runtime. Mount the
Application JWK read-only with matching UID/private permissions, or inject it from the runtime
secret store as `O11Y_APP_JWK_JSON`.

### Run the producer renewal executable

The backend image also contains `/usr/local/bin/o11y-renew-collector-token`, built from the
public SDK Workload renewal example with locked dependencies. The default entrypoint remains
the backend. To run the helper as a separate process/container, explicitly override it:

```sh
# The host paths already exist: private token directory 0700 and producer JWK 0600.
# Use the non-root operator UID owning those files; Collector must be able to read its token.
docker run --rm --user "$(id -u):$(id -g)" \
  --entrypoint /usr/local/bin/o11y-renew-collector-token \
  --mount type=bind,src=/PRIVATE/PATH/workload-private.jwk.json,dst=/run/workload-private.jwk.json,readonly \
  --mount type=bind,src=/PRIVATE/PATH/o11y-token,dst=/var/run/o11y-token \
  o11y-backend:local \
  https://auth.spiraldb.com work_YOUR_PRODUCER_WORKLOAD_ID \
  /run/workload-private.jwk.json \
  https://YOUR_APP_ORIGIN/sinks/SINK_UUID /var/run/o11y-token
```

Use only that producer Workload's private key, never an Application/installation or user
credential. The helper's token directory mount is writable for atomic replacement. Mount
that **whole directory** read-only into the stock Collector, and start the Collector only after
the helper publishes `access.token`. Do not mount the JWK into the Collector. Helper and
Collector permissions must allow reading the 0600 file; the commands do not create identities,
change grants, or orchestrate the two services. The helper handles SIGTERM itself. See
[renewal semantics and stock Collector config](../../docs/collector-credentials.md), including
half-life refresh for short tokens, bounded retry, and permanent OTLP auth failures.

### Run a Cloud Run token sidecar with the stock Collector

Build the opt-in helper image using the prepared Spiral source context above. This target
packages the renewal executable and runs as UID/GID `10001:10001`, matching the stock
Collector Contrib `0.163.2` image used by the source deployment.

```sh
docker buildx build --load --platform linux/amd64 --target collector-token \
  --build-context spiral-source=/PRIVATE/NEW/spiral-linux-source \
  -f deploy/container/backend.Dockerfile -t o11y-collector-token:local .
```

Mount a shared Cloud Run in-memory volume at `/var/run/o11y-credentials`, writable by UID
`10001` in the helper. Set `SPIRAL_WORKLOAD_ID` and `O11Y_SINK_ENDPOINT` for the exact producer
and sink. Run the script below as the argument to `/bin/sh -ec` in the helper container.

```sh
token_directory=/var/run/o11y-credentials/token
install -d -m 0700 "$token_directory"
exec /usr/local/bin/o11y-renew-collector-token \
  https://auth.spiraldb.com "$SPIRAL_WORKLOAD_ID" --gcp \
  "$O11Y_SINK_ENDPOINT" "$token_directory"
```

For a Collector shared with Datadog, configure `bearertokenauth` to load the file in the
background. The Collector can then start while the extension waits for Spiral credentials.

```yaml
filename: /var/run/o11y-credentials/token/access.token
wait_for_token_file: false
retry_on_failure: {enabled: true, interval: 1s, max_retries: 90}
```

Early Spiral exports can fail before the first token loads. If startup retries run out,
the extension logs an error, reports a permanent component error, and stops waiting for the
file. The helper exits after five failed exchanges. Before sharing a production Collector
with an optional mirror, qualify cold starts and recovery from prolonged Spiral auth outages
while verifying Datadog continues to export. A dedicated Collector can set
`wait_for_token_file: true` to make token availability a startup requirement.
[Collector startup implementation](https://github.com/open-telemetry/opentelemetry-collector-contrib/blob/v0.163.0/extension/bearertokenauthextension/bearertokenauth.go#L114-L142)
· [Workload trust and renewal instructions](../../docs/collector-credentials.md#use-cloud-run-service-identity).

### Run the credentialless Prometheus worker

The backend image also packages `/usr/local/bin/o11y-prometheus` from
[the focused official evaluator adapter](../../adapters/prometheus/README.md).
Its separate official Go 1.27.3 builder image is pinned by index digest; the module/checksums
are locked and the Linux executable is built with `CGO_ENABLED=0`, `GOTOOLCHAIN=local`,
`-mod=readonly` and `-trimpath`. Only adapter `.go`, `go.mod` and `go.sum` source inputs are
admitted through `.dockerignore`; no host executable, cache or credential directory is copied.

The default entrypoint remains the Rust backend, with no worker-path environment setting
in the image. Set `O11Y_PROMETHEUS_WORKER=/usr/local/bin/o11y-prometheus` alongside the
ordinary runtime settings to enable the [bounded generated evaluation APIs](../../docs/metrics-evaluation.md).
Merely packaging the utility does not enable evaluation or change unconfigured health-only startup.
Direct CLI checks can explicitly override the entrypoint with no network or credentials:

```sh
docker run --rm --network none --read-only --cap-drop ALL \
  --security-opt no-new-privileges \
  --entrypoint /usr/local/bin/o11y-prometheus o11y-backend:local \
  plan --query 'rate(requests_total[5m])' --time-ms 1700000000000

# Stdin is ordinary official OTLP zero-point descriptor protobuf, not credentials.
docker run --rm -i --network none --read-only --cap-drop ALL \
  --security-opt no-new-privileges \
  --entrypoint /usr/local/bin/o11y-prometheus o11y-backend:local \
  describe --raw-metric-name latency --complete-input \
  < /PRIVATE/RUN/complete-empty-point-descriptors.pb
```

Plan and describe responses carry the worker protocol, engine and mapping version IDs.
Description aliases come from the official translator, including sorted histogram family
aliases. Source authorization, complete input, immutable Table provenance, process bounds and
hard cancellation are implemented by the [Rust execution host](../../crates/o11y-query/README.md). This helper does
not open a TSDB, start a server, discover tokens or call Spiral services.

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

Nginx uses SIGQUIT for graceful shutdown. `/healthz` checks the static server, and
`/api/health` checks backend process liveness through the proxy. `/api/readiness` reports
whether the configured backend can access its PostgreSQL state. See the
[runtime reference](../../docs/runtime.md#database-and-runtime-boundaries) for probe timing
and response codes.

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

The follow-up build from integrated app checkpoint `efe1eda` includes the renewal executable
and the short-token half-life policy from `ddb2457`. Both locked Linux arm64 builds passed
again, and the same credential-free health/static/shutdown smoke passed. Local image identities:

- Backend: `sha256:6fe010be2f4096a89089b22771a1e8c65091986ebfd1945baed40be154d7df63`.
- Web: `sha256:5d71744f580c3c4f33024c575dd549f54a4f46fcbfe07ff35cb04a59fd9b99bf`.

The backend default entrypoint remained `/usr/local/bin/o11y` at UID/GID 65532. Separate
network-disabled, read-only-container helper invocations produced the expected usage error
and rejected an Application ID before file access. No credentials or mounts were supplied;
those invocations prove executable packaging/CLI behavior, not real token exchange or renewal.
Live Spiral/Collector credential qualification is separate from these OCI smoke results.
All smoke containers and the private network were removed; local images/build cache remain.

### Metrics checkpoint

On 2026-11-08, both locked **linux/arm64** builds passed from app
`981649b6e9c9ba6be56d0e8034a639a5e2a80748`, including logs, traces and metrics runtime
composition and the idle Summary NaN compatibility fix. The reused clean SDK archive was
checked against pinned `effb33017ee6039e2b0a69528200df81ec61e19d`: all 6,085 tracked
file/symlink blobs matched Git, with only the preparation revision marker added. Host build
artifacts and the `.upstream` symlink were not build inputs.

The backend and renewal helper completed their locked release builds. Linux `npm ci`,
typecheck and Vite build passed with the public chart dependencies; Vite emitted a separate
`metrics-Ci-JQbzf.js` chunk (626.46 kB before gzip). Public smoke-only browser configuration
was supplied without credentials. The previously described upstream build warnings remain.
Local image identities are:

- Backend: `sha256:b239394ebef1541dc85cad1c00fe73246d9aa56db4dfa137f4d250bb2248e636`.
- Web: `sha256:588c06988ef9798448e1873174fc3637495ecd45cf007ee60b926730d556ff53`.

The existing credential-free smoke passed health, API proxying, callback fallback, initial
asset serving, missing-asset 404, non-root execution, and graceful exit `[0, 0]` after backend
SIGTERM and nginx SIGQUIT. Network-disabled, read-only helper invocations returned the
expected usage error and rejected an Application ID before key access (both exit 1).
All owned smoke containers and the private network were removed; images and build cache
remain. No cloud fixture or private credential directory was accessed or changed.

These results qualify Linux packaging and the unconfigured HTTP/static shell. They do not
exercise configured Linux PostgreSQL/Spiral access, signal publication, browser OAuth,
public gRPC ingress, or chart canvas rendering. The separately documented live service
qualification does not extend those claims to these Linux images.

### Prometheus worker checkpoint

On 2026-11-08, the locked **linux/arm64** backend build passed from app base `871cc07`
plus describe source commit `fee9cd1d7a6406fb0dc9dd43db1e1ea63958c2cd` and the packaging
change. All 6,085 reused archive blobs were revalidated against SDK source
`effb33017ee6039e2b0a69528200df81ec61e19d` before building. The Rust backend and renewal
example completed their locked release builds. The pinned official Go builder index was
`sha256:af1bfc2614ebb1dbd31af514b78740fd678850e76498762b425ecee4c5c6ea80`;
its build metadata confirmed Go 1.27.3, Linux/arm64 and `CGO_ENABLED=0`.

The local backend image identity is
`sha256:b7d91eae27f2b0b334b019369a497fcf062ce3d2951aa7c9a594fe06b8097c17`.
The unchanged web image from the metrics checkpoint was reused:
`sha256:588c06988ef9798448e1873174fc3637495ecd45cf007ee60b926730d556ff53`.
The existing ownership-checked smoke passed backend health 200, static health 204, proxied
API health 200, callback fallback 200, missing assets 404, non-root execution and graceful
exit `[0, 0]`. Its owned containers and private network were removed.

Separate network-disabled, read-only, capability-dropped invocations of the packaged worker
passed plan and describe checks. A synthetic descriptor was generated with official OTLP Go
protobuf types outside the build context. Responses verified protocol 1, engine
`prometheus-v0.316.0`, native plan bounds and sorted cumulative-histogram aliases. Image
configuration checks confirmed `/usr/local/bin/o11y` remained the default entrypoint at
UID/GID 65532, with no default `O11Y_PROMETHEUS*` environment setting. No credentials, cloud
fixture or private key directory was read; images/build cache remain local and no image was
pushed. These results cover executable packaging and the unconfigured shell, not Rust evaluator
wiring, configured source reads, interactive authorization or a deployment.

### Integrated Rust evaluator host checkpoint

On 2026-11-08, the locked **linux/arm64** backend build passed from pushed source
`a06a286f8285ea3560f4a808660216007d557e61`. This source includes the complete pinned metrics
reader, Rust query execution host, generated describe/range API handlers, optional worker-path
configuration, and the reviewed gauge-start/error-classification/CLI-argument fixes. The Linux
release build compiled `o11y-query` and the backend, then completed the locked producer renewal
example build. The packaged Go worker build confirmed Go 1.27.3, Linux/arm64 and `CGO_ENABLED=0`.

Before building, all 6,085 file/symlink blobs in the reused clean named SDK archive were
revalidated against `effb33017ee6039e2b0a69528200df81ec61e19d`; the revision marker was its
only additional file. The build used the Dockerfile's pinned base indexes:

- Rust builder: `sha256:f49565f188ee00bc2a18dd418183f2c5f23ef7d6e691890517ed341a598f67c3`.
- Go builder: `sha256:af1bfc2614ebb1dbd31af514b78740fd678850e76498762b425ecee4c5c6ea80`.
- Debian runtime: `sha256:a72b4433de1cf7d6bae0c4cee74d0547f58601a643b3375f070c51600d63b6b2`.

The local backend image `o11y-backend:query-integrated-a06a286` has identity
`sha256:11e8fd832c464d40e96478ed010de157c5a78cf6b5ba92839bcfde7427637629`.
The unchanged metrics UI image was reused only for static/proxy smoke:
`sha256:588c06988ef9798448e1873174fc3637495ecd45cf007ee60b926730d556ff53`.
The existing ownership-checked runner passed backend health 200, static health 204,
same-origin API proxy 200, callback fallback 200, missing assets 404, non-root execution,
and graceful backend/nginx exit `[0, 0]`.

Separate capability-dropped, read-only, **network-disabled** worker invocations passed plan
and describe checks using synthetic official zero-point histogram protobuf. Responses verified
protocol 1, engine `prometheus-v0.316.0`, expected lookback bounds and sorted official aliases.
Image inspection confirmed the default Rust entrypoint, UID/GID 65532, and no default
`O11Y_PROMETHEUS*` setting. Setting only
`O11Y_PROMETHEUS_WORKER=/usr/local/bin/o11y-prometheus` without App configuration exited 1
with a configuration error before listening, rather than enabling an anonymous query mode.

All helper containers were tracked by immutable ID and ownership label, then removed. The
health/static runner removed its owned containers and private network. Images and normal build
cache remain local; no image was pushed. No configured fixture, cloud resource, private key
or GCP service was accessed. This result mechanically qualifies the integrated Rust code and
worker as Linux artifacts plus the unconfigured HTTP/static shell. It does **not** qualify
configured Linux PostgreSQL/Spiral reads, authenticated end-to-end Linux evaluation, human
OAuth, the pending new UI image or browser rendering; those require separate evidence.


## Evaluated-range UI artifact — 2026-11-08

UI source `b902c13` built successfully with the committed web Dockerfile and npm lock for
linux/arm64. The local tag `o11y-web:range-b902c13` has image identity
`sha256:e6bba424c308ebfd81e2277d381ccaff08c3c48396942c4050852cffb36ff5ad`.
No public Application/browser settings were supplied to this build; sign-in remains unconfigured.
The artifact contains the real lazy metrics range UI and public Spiral chart packages, not
rendered or synthetic telemetry fixtures. Host typecheck, all 53 DOM tests, production build
and npm production audit (zero findings) passed for that UI source.

The ownership-labelled smoke paired it with the integrated backend
`o11y-backend:query-integrated-a06a286` above. Backend health 200, static health 204, same-origin
proxy/callback 200, missing assets 404, non-root users and graceful exits `[0,0]` passed.
All owned containers/network were removed. Both images and build cache remain local.
This qualifies current Linux artifacts and HTTP/static behavior. It does not qualify canvas
pixels, configured browser OAuth, authenticated Linux source evaluation or cloud deployment.
No image was pushed and no GCP operation occurred.

### Native discovery and service-selection checkpoint

On 2026-11-08, Orb Docker 29.8.2 / Buildx 0.37.2 built both **linux/arm64** images from
app `2b9b92035c25a549d6e56dcaa174fe963b38eeab`. This source includes native-only bounded
metric discovery, literal prefix filtering, exact resource-service selection through complete
input/evaluation, and the corresponding UI. All 6,085 file/symlink blobs in the reused clean
SDK archive were revalidated against `effb33017ee6039e2b0a69528200df81ec61e19d`; its revision
marker was the only extra file. No host `.upstream` symlink or native artifacts were inputs.
The Dockerfiles and their pinned base indexes remain unchanged from the preceding qualification.

The locked backend release build compiled the current storage/query/API code, then completed
the locked renewal-helper release build. The packaged Go worker's `-mod=readonly` stage reused
its unchanged build cache. Worker/helper sources and packaging are unchanged from `a06a286`,
so the preceding network-disabled CLI checks were reused. Linux `npm ci`, typecheck and Vite
build passed for the new UI; this artifact run did not repeat the separate broad test suites.
The lazy `metrics-Dku3vaFJ.js` bundle was emitted at 659.57 kB before gzip. Existing upstream
Vite and public `VITE_SPIRAL_AUTH_URL` name-based BuildKit warnings remain.

Local image identities:

- Backend `o11y-backend:native-2b9b920`:
  `sha256:8f11cec599be9889f04b592ee3b5c4896de9a3b598a21f636a296d5a8ff08c03`.
- Web `o11y-web:native-2b9b920`:
  `sha256:13ac5150a3cad7a174b6a55cdda11ae9f35251139084de3a6375d8662ad3aa4a`.

The ownership-checked paired smoke passed backend health 200, static health 204, same-origin
proxy 200, callback fallback 200, initial assets, missing assets 404, both non-root users and
graceful exits `[0, 0]` after backend SIGTERM/nginx SIGQUIT. An additional static fetch returned
200 for the lazy metrics bundle and confirmed its native-discovery UI text. Image inspection
confirmed `/usr/local/bin/o11y` remained the default entrypoint at UID/GID 65532 and no default
`O11Y_PROMETHEUS*` configuration was set. No browser Application settings or credentials were
supplied; the default health shell and optional evaluator configuration retain their behavior.

All owned smoke containers and their private network were removed and absence was verified.
Local images/build cache remain; no image was pushed. No private fixture, key directory, cloud
resource or GCP operation was used. This mechanically qualifies current Linux artifacts and
unconfigured HTTP/static behavior. Configured Linux PostgreSQL/Spiral authorization/evaluation,
browser OAuth and chart pixels remain separate, unqualified boundaries for this artifact run.

### Configured Linux intake checkpoint

The [opt-in configured harness and its exact scope](configured-linux.md) qualified backend
image `sha256:8f11cec599be9889f04b592ee3b5c4896de9a3b598a21f636a296d5a8ff08c03` from
`2b9b920` against real committed-migration PostgreSQL and owned public Spiral resources.
All three signals passed stock Collector HTTP/protobuf and gRPC publication before and after
backend restart, with Linux token-file renewal past original credential expiry. Independent
SDK native/protobuf reads matched 40 rows in the same three Tables. The
[filtered evidence record](configured-linux-evidence.json) contains IDs/checksums and completed
cleanup; generated private material and all owned local/cloud resources were removed.

This extends the earlier health/static artifact evidence to this configured Linux intake path.
It does not qualify later admission changes, remote PostgreSQL TLS, positive delegated-human
interactive evaluation/browser OAuth, browser pixels, crash recovery or performance. No image
was rebuilt/pushed and no GCP operation occurred for this proof.
