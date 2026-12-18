# Deploy o11y to Cloud Run

The V0 service runs the nginx web container and Rust backend in one Cloud Run revision.
It can also run a pinned Cloud SQL Auth Proxy sidecar. Spiral owns Application sign-in,
installation and producer credentials, and the Tables that hold telemetry. PostgreSQL holds
o11y configuration and state.

## Prepare the first service

1. Pick the GCP service name and canonical HTTPS origin. Use the same origin for the
   browser build, backend and Spiral Application registration. Register
   `<origin>/oauth/callback` on the managed Application. The backend uses its public OAuth
   registration for user sign-in and refresh.
   Use a dedicated Application key and a dedicated PostgreSQL database.
2. Build the two Linux/amd64 images from one commit with the
   [container build instructions](../container/README.md), including the public browser
   settings below. Run the paired smoke test and push the images to the selected Artifact
   Registry repository. Use the resolved image digests for the first revision.
3. Create the Cloud Run service with the runtime settings below. Give the runtime service
   account Secret Manager access on the backend secrets and Cloud SQL Client access where
   required. For Cloud SQL, enable its Admin API. Use the managed socket mounted on
   `backend` or configure the loopback Auth Proxy described below.
   [Connect Cloud Run to Cloud SQL](https://docs.cloud.google.com/sql/docs/postgres/connect-run).
4. Initialize the database with this image's committed migrations in a private backend
   startup with `O11Y_DATABASE_MIGRATIONS=apply`. Stage the same image pair with
   `O11Y_DATABASE_MIGRATIONS=verify` and confirm readiness. Pin traffic to that exact revision
   and enable public ingress. Check the canonical origin's `/api/readiness` and `/docs`, then install the
   Application in a test organization and confirm a stock Collector's OTLP HTTP/protobuf
   export appears in Logs. The nginx ingress forwards OTLP HTTP/protobuf to the backend.

Use synchronous writes for the initial hosted smoke. For the US-East logs mirror,
follow the [Table ingest and Pub/Sub drain procedure](../../docs/runtime.md#buffered-ingestion).

### Runtime settings

| Setting | Value |
| --- | --- |
| Ingress container | `web` on port `8080`, dependent on `backend` |
| Web backend address | `O11Y_BACKEND_ORIGIN=http://127.0.0.1:8081` |
| Sidecar | `backend`, with `O11Y_BIND=0.0.0.0:8081` and an HTTP startup probe on port `8081` at `/api/readiness` |
| Spiral configuration | `O11Y_APP_CLIENT_ID`, `O11Y_PUBLIC_ORIGIN`, `O11Y_PLATFORM_API_URL` (API endpoint, also the default OAuth audience), optional `O11Y_PLATFORM_RESOURCE_URL` (OAuth audience) and `O11Y_PLATFORM_AUTH_URL` (issuer, also displayed in Collector setup) and optional `O11Y_APP_AUDIENCE` (producer audience, default `<O11Y_PLATFORM_API_URL>/apps/<O11Y_APP_CLIENT_ID>`). Set `O11Y_SCANDAL_URL` if the stack uses a different query endpoint. |
| Backend secrets | Pinned Secret Manager versions for `O11Y_APP_JWK_JSON`, `O11Y_BROWSER_COOKIE_KEY` (64 random bytes, standard base64) and `O11Y_DATABASE_URL` |
| Database transport | Set `host=/cloudsql/PROJECT:REGION:INSTANCE` for the managed socket or `host=127.0.0.1 port=5432` for the proxy. Store the database name, user and password with it in the DSN secret. Both connectors encrypt the remote connection. |
| Database startup | `O11Y_DATABASE_MIGRATIONS=verify` after initialization |

For the explicit proxy, add a container named `cloud-sql` with a digest-pinned official
Cloud SQL Auth Proxy image and no ingress port. Pass the instance connection name and
`--address=127.0.0.1 --port=5432 --health-check --http-address=0.0.0.0 --http-port=9090`.
Configure an HTTP startup probe on port `9090` at `/startup` and make `backend` depend on
`cloud-sql`. Give the runtime service account Cloud SQL Client access. The proxy uses that
identity to connect to Cloud SQL, while the backend reads the database login from Secret Manager.
Automatic releases preserve the proxy's image and settings.
[Cloud SQL Auth Proxy](https://github.com/GoogleCloudPlatform/cloud-sql-proxy).

The canonical origin and candidate traffic-tag URLs must be reachable over HTTPS by GitHub
Actions without Cloud Run IAM credentials. The app enforces Spiral authorization on its
control and ingestion routes. Keep the Cloud Run default URL enabled for tag probes.
[Cloud Run container configuration](https://docs.cloud.google.com/run/docs/configuring/services/containers),
[public ingress](https://docs.cloud.google.com/run/docs/authenticating/public),
[runtime secrets](https://docs.cloud.google.com/run/docs/configuring/services/secrets).

Set an explicit Cloud Run instance limit for the pilot. Browser sessions renew their
rotating grant per instance, so more than one instance can occasionally sign a person out
([delegated auth](../../docs/delegated-auth.md)); use one instance or `--session-affinity`
until the Worker holds sessions. Each backend instance defaults to
four PostgreSQL connections and permits 256 simultaneous OTLP requests, including up to
256 for one installation or sink. Set Cloud Run request concurrency to 256 with
`--concurrency=256`; automatic releases preserve it. Leave database
capacity for both the serving and staged revisions, as well as administration. The
[runtime reference](../../docs/runtime.md) describes the other limits and worker settings.

## Enable releases from GitHub

Create a `gcp` GitHub environment restricted to `develop`, then set these environment variables.

| Variable | Value |
| --- | --- |
| `GCP_PROJECT`, `GCP_REGION`, `GCP_CLOUD_RUN_SERVICE` | The prepared service's coordinates |
| `GCP_ARTIFACT_REGISTRY` | `REGION-docker.pkg.dev/PROJECT/REPOSITORY` in that project and region |
| `GCP_WORKLOAD_IDENTITY_PROVIDER` | Full `projects/NUMBER/locations/global/workloadIdentityPools/POOL/providers/PROVIDER` resource |
| `GCP_DEPLOY_SERVICE_ACCOUNT` | Dedicated deploy service account email |
| `O11Y_PUBLIC_ORIGIN`, `O11Y_APP_CLIENT_ID` | The public HTTPS origin and Application ID |
| `O11Y_TRACE_COLLECTOR_IMAGE`, `O11Y_TRACE_KEY_SECRET` | Optional pair: pinned Collector digest and the numeric Secret Manager version of its key. The release ships [its configuration](self-traces-collector.yaml); see [self tracing](../../docs/self-tracing.md). |
| `O11Y_PLATFORM_AUTH_URL` | Public auth issuer used in Collector setup instructions |
| `O11Y_APP_AUDIENCE` | Optional. The app audience shown in Collector setup; empty means `https://api.spiraldb.dev/apps/<O11Y_APP_CLIENT_ID>`. Set it, and the backend's `O11Y_APP_AUDIENCE`, only for another stack. |

The GitHub environment variables are public configuration. Keep the
database DSN, Application signing key and browser cookie sealing key in Secret Manager.

Federate GitHub's OIDC issuer `https://token.actions.githubusercontent.com`. Map
`google.subject=assertion.sub` and `attribute.repository_id=assertion.repository_id`.
For the canonical repository, use this provider condition and allow only the matching
repository ID principal set to impersonate the deploy account.

```cel
assertion.repository_owner_id == '119983202' &&
assertion.repository_id == '1447737818' &&
assertion.ref == 'refs/heads/develop' &&
assertion.event_name in ['workflow_run', 'workflow_dispatch'] &&
assertion.workflow_ref == 'spiraldb/o11y.spiral.build/.github/workflows/deploy.yml@refs/heads/develop' &&
assertion.environment == 'gcp'
```

`deploy.yml` runs from `develop` after CI (`workflow_run`) or by hand (`workflow_dispatch`); the
`gcp` environment admits only `develop`.

Grant that account Artifact Registry Writer on the image repository, Cloud Run Developer
on the prepared service and Service Account User on its runtime account. Grant the
federated repository principal set Workload Identity User on the deploy account.
[Federation for deployment pipelines](https://docs.cloud.google.com/iam/docs/workload-identity-federation-with-deployment-pipelines).

## Automatic rollout

`.github/workflows/deploy.yml` starts when a `CI` run for a `develop` push passes, and can be run
by hand. When its job starts, it pins the newest `develop` commit with a passing `CI` push run,
by ancestry rather than by when the run finished, and builds and rolls out that commit. GitHub
keeps one active deploy and one pending one; a newer green commit replaces the pending run, and
whichever CI run queued it, it ships the newest green commit.
[GitHub Actions concurrency](https://docs.github.com/en/actions/how-tos/write-workflows/choose-when-workflows-run/control-workflow-concurrency).
[CI and deploys](../../docs/ci.md) describes the CI run it waits for.

The deploy job reads the exact revision serving 100% of traffic. If it already serves the
pinned commit, the job checks public readiness and docs and skips the build. It requires
a forward Git ancestry relationship before building or staging a newer source. New revisions
record their full release SHA in `o11y-release-sha`, which the job verifies on the candidate
revision before promotion. Previously deployed revisions resolve their recorded short SHA
against Git history.

The backend's binaries compile on the runner (`deploy/container/build-images.sh`), restoring the
release build from GitHub's Actions cache. Only `develop` writes those entries; no pull request
can, so a pull request cannot change what a deploy compiles. `backend.Dockerfile` then assembles
the runtime image from the binaries.

When changes are limited to `apps/web/index.html` and files under `apps/web/src/` or
`apps/web/public/`, the job can reuse the exact Linux/amd64 backend digest from the revision
serving 100% of traffic. It requires the reviewed backend build recipe (`REVIEWED_BACKEND_RECIPE`
in `release.py`, a hash of the files that decide how the backend is built) and compares the pinned
source with the build commit recorded in the image. Changes outside those paths or an
unverifiable serving image or provenance require both images to be built.

The job always builds web and smoke-tests the pair before publishing. It rechecks any reused
backend against the serving revision before staging the pair in a tagged revision with zero
service traffic. It checks the tagged revision's database readiness and docs before switching
traffic. If the public-origin smoke fails, it restores the prior exact revision provided no
other actor has changed the service.

Run schema changes as a separate maintenance operation with a database backup and a compatible
recovery plan. An automatic release whose migration ledger differs fails candidate startup
before traffic moves. Updating secrets or Cloud Run runtime settings also belongs in a
separate operator change.
