# infra

Local stack and GCP deployment for the logs app. [DESIGN.md](../DESIGN.md) describes the
pipeline; this page says how to run it.

| path | what |
|---|---|
| `collector/gateway.yaml` | OpenTelemetry Collector gateway: OTLP in, Pub/Sub topic `o11y-logs` out |
| `docker-compose.yaml` | local stack: Pub/Sub emulator, collector, writer, query service, Grafana |
| `Dockerfile.logs` | one image for the writer, the query service and the retention job |
| `pubsub/init.sh` | creates the topic and subscriptions on the emulator (the query service creates its own tail subscription) |
| `grafana/provisioning/` | the `Spiral Logs` Loki datasource |
| `gcp/` | gcloud scripts for project `spiral-o11y` |

## Stand-ins

Each piece below stands in for a platform feature and is deleted when that feature ships.

| stand-in | replaced by |
|---|---|
| Pub/Sub plus writer | live ingestion resource (ADR 074) |
| day tables plus bucket lifecycle rule | partition TTL (ADR 075) |
| query service fan-out and cache | hosted scan fleet with split-result cache (#8618) |
| Grafana | Studio charts (#9231) or `@spiraldb/react` |
| Cloud Scheduler alert evaluation (via Grafana for now) | Automations running user code |

## Run locally

Needs Docker and a Spiral Project you can write to.

```bash
cp infra/.env.example infra/.env     # set SPIRAL_TOKEN and O11Y_TARGET_PROJECT
docker compose -f infra/docker-compose.yaml up --build
scripts/send-sample-logs.sh          # 500 records from three services via telemetrygen
scripts/smoke-query.sh               # /ready, labels, and a query_range over the last hour
open http://localhost:3000/explore   # Grafana, anonymous admin, datasource "Spiral Logs"
```

Ports: OTLP gRPC 4317 and HTTP 4318 (collector), 8080 (query service), 3000 (Grafana),
8085 (Pub/Sub emulator). The writer commits every 15 s, so new records appear in queries
after one commit. `O11Y_DEBUG_VERBOSITY=detailed` on the collector prints every record.

## Environment

| variable | used by | meaning |
|---|---|---|
| `O11Y_APP_CLIENT_ID` | writer, query, retention | client ID (`client_...`) of the o11y Application (GCP default) |
| `O11Y_INSTALLATION_ID` | writer, query, retention | installation (`inst_...`) the services run as; set both or neither |
| `SPIRAL_AUTH_URL` | writer, query, retention | authorization server for the token exchange (default `https://auth.spiraldb.com`) |
| `SPIRAL_TOKEN` | writer, query, retention | Spiral credential (`spiral login`) without an installation: locally, and the GCP fallback from Secret Manager |
| `O11Y_TARGET_PROJECT` | writer, query, retention | Spiral Project that receives the day tables |
| `O11Y_RETENTION_DAYS` | retention | days of day tables to keep, counting today (default 7) |
| `O11Y_SCANDAL_URL` | writer, query, retention | ScanDAL the Spiral client uses (default `https://scandal.spiraldb.dev`; empty for embedded) |
| `O11Y_PROMOTED_ATTRIBUTES` | writer, query | comma-separated record attribute keys promoted to `attr_*` columns |
| `O11Y_PUBSUB_PROJECT` | collector, writer, query | GCP project of the topic (`local` with the emulator) |
| `O11Y_PUBSUB_TOPIC` | query | topic the per-process tail subscriptions attach to (default `o11y-logs`) |
| `O11Y_PUBSUB_SUBSCRIPTION` | writer | `o11y-logs-writer` |
| `O11Y_PUBSUB_TAIL_SUBSCRIPTION` | query | tail subscription prefix, or the fixed subscription's name (default `o11y-logs-tail`) |
| `O11Y_TAIL_SUBSCRIPTION_MODE` | query | `per-process` (default: each instance creates `<prefix>-<id>`) or `fixed` |
| `O11Y_QUERY_TOKEN` | query, Grafana | static bearer token Grafana sends; Secret Manager in GCP |
| `PUBSUB_EMULATOR_HOST` | writer, query | selects the Pub/Sub emulator (local only) |
| `PUBSUB_ENDPOINT`, `PUBSUB_INSECURE` | collector | Pub/Sub endpoint override and plaintext gRPC (local only) |
| `O11Y_QUERY_URL` | Grafana | query service base URL for the datasource |

## Deploy to GCP

The scripts default to `GCP_PROJECT=spiral-o11y` and `GCP_REGION=us-east4`; every setting
in [gcp/env.sh](gcp/env.sh) can be overridden from the environment. Run them in order:

```bash
infra/gcp/setup.sh       # APIs, topic, subscriptions, Artifact Registry repo o11y, service accounts, secrets
infra/gcp/build.sh       # Cloud Build -> us-east4-docker.pkg.dev/spiral-o11y/o11y/logs:<git sha>

export O11Y_APP_CLIENT_ID=<client id>        # see Spiral identity below
export O11Y_INSTALLATION_ID=<inst id>
export O11Y_TARGET_PROJECT=<spiral project id>
infra/gcp/deploy-collector.sh
infra/gcp/deploy-writer.sh
infra/gcp/deploy-query.sh
infra/gcp/scheduler.sh   # o11y-retention Cloud Run job, daily at 01:15 UTC
```

### Spiral identity

The writer, the query service and the retention job run as an installation of the o11y
Application, through the `o11y-logs` service account's Google identity; no Spiral secret is
stored. With `O11Y_APP_CLIENT_ID` and `O11Y_INSTALLATION_ID` set, each service fetches a Google ID
token from the metadata server (audience `https://auth.spiraldb.com/oauth/token`), exchanges it
for an app token, exchanges that for an installation token, and renews it before it expires
(installation tokens last at most an hour). The installation's approved projects are the ones the
services can read and write. Set it up once, after `setup.sh` has created the service account:

1. Register the Application in the owner project `o11y-142819` with scopes `projects:read`, `catalog:read`, `catalog:write`,
   `tables:read` and `tables:write`, and a JWT-bearer issuer `https://accounts.google.com` whose
   `sub` claim is the numeric uniqueId of the `o11y-logs` service account.
2. Request an installation of it in the target project's Organization, selecting the target
   project.
3. Approve the request as an Organization `owner`.
4. Set `O11Y_APP_CLIENT_ID` and `O11Y_INSTALLATION_ID` in [gcp/env.sh](gcp/env.sh) or the
   environment, then deploy.

[gcp/spiral-identity.py](gcp/spiral-identity.py) does steps 1 to 3 and is safe to re-run. It uses
`SPIRAL_TOKEN` or your `spiral login`, and prints the lines for step 4:

```bash
export GCP_SA_UNIQUE_ID="$(gcloud iam service-accounts describe \
  o11y-logs@spiral-o11y.iam.gserviceaccount.com --format='value(uniqueId)')"
export O11Y_TARGET_PROJECT=<spiral project id>
uv run python infra/gcp/spiral-identity.py   # -> O11Y_APP_CLIENT_ID=... and O11Y_INSTALLATION_ID=...
```

An Organization holds one installation per Application: running the script again with another
`O11Y_TARGET_PROJECT` (or a comma-separated list) requests and approves the approved projects plus
the new ones. `O11Y_OWNER_PROJECT` (default `o11y-142819`) and `O11Y_APP_NAME` (default
`o11y-logs`) override the owner project and the Application name. The Apps API requires at least
one redirect URI, so the registration carries `http://localhost:8080/callback`, which nothing
serves; the app's sign-in flow replaces it.

The fallback, for hosts without a GCP identity, is a stored token: leave both IDs empty and the
deploy scripts mount `SPIRAL_TOKEN` from the `o11y-spiral-token` secret instead:

```bash
printf %s "$SPIRAL_TOKEN" | gcloud --project=spiral-o11y secrets versions add o11y-spiral-token --data-file=-
```

Redeploying with the installation set removes a previously mounted `SPIRAL_TOKEN`.

### Services

- **Collector.** v0 serves OTLP/HTTP only (port 4318). Cloud Run exposes one port per service,
  so OTLP/gRPC needs a second service with `--use-http2 --port=4317`. The service requires a
  Google ID token by default; set `COLLECTOR_ALLOW_UNAUTHENTICATED=true` to accept anonymous
  OTLP. Point exporters at `<collector url>/v1/logs`.
- **Writer.** A Cloud Run worker pool with one instance. When `gcloud run worker-pools` is
  unavailable it falls back to a service with one instance, internal ingress and
  always-allocated CPU.
- **Query service.** Session affinity, at most `QUERY_MAX_INSTANCES` (4) instances, open
  Cloud Run IAM; the service checks the bearer token. Each instance creates its own live-tail
  subscription (`TAIL_SUBSCRIPTION_MODE=per-process`, the default), so `setup.sh` grants the
  logs service account the custom role `TAIL_ROLE` (`o11yTailSubscriptions`: create, get, pull
  and delete subscriptions, attach them to the topic) instead of `roles/pubsub.editor`. With
  `TAIL_SUBSCRIPTION_MODE=fixed`, `setup.sh` creates the shared `o11y-logs-tail` subscription
  instead; run one query instance then.
- **Retention.** `gcp/retention.py` drops day tables older than `O11Y_RETENTION_DAYS` with the
  Spiral SDK (the CLI has no table drop command). Run it by hand with `infra/gcp/retention.sh`
  (`O11Y_RETENTION_DRY_RUN=1` lists only). Dropping a table unbinds it; files on a customer
  bucket are removed by a lifecycle rule. Set the prefix in
  [gcp/gcs-lifecycle.json](gcp/gcs-lifecycle.json) to the target Project's table data, keep
  `age` at least two days past the retention, and apply it only to a prefix that holds nothing
  but that Project's day tables:

  ```bash
  gcloud --project=spiral-o11y storage buckets update gs://spiral-o11y-telemetry \
    --lifecycle-file=infra/gcp/gcs-lifecycle.json
  ```

## Grafana

There is no Grafana deploy script. Point Grafana Cloud or a self-hosted Grafana at the query
service: add a Loki datasource with URL `$(gcloud --project=spiral-o11y run services describe
o11y-logs-query --region=us-east4 --format='value(status.url)')` and a custom HTTP header
`Authorization: Bearer <token>`, where the token is
`gcloud --project=spiral-o11y secrets versions access latest --secret=o11y-query-token`.
A self-hosted Grafana can mount `grafana/provisioning/` with `O11Y_QUERY_URL` and
`O11Y_QUERY_TOKEN` set instead.
