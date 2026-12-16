# Renewable Collector producer credentials

This page covers app sinks first, then [Project sinks](#project-sinks). An app sink's producer
uses a dedicated Spiral **Workload** credential for the audience Spiral assigns
this app, `<stack API>/apps/<app_id>` (`https://api.spiraldb.dev/apps/client_13lvvtewOAzy` for
the hosted app). Add that Workload ID to the sink's allowed producers. The Workload's
Organization's app access must admit the app; the Workload needs no audience setting of its own.
A producer credential cannot query logs. Tokens for the earlier origin audience,
`https://YOUR_O11Y_HOST`, are still accepted so existing Collectors keep working.
Do not give the Collector an Application signing key, an installation writer credential,
or a user's interactive token.

## Configure the stock Collector

Use OpenTelemetry Collector Contrib `v0.165.0`. Its `oauth2client` extension can sign an
[RFC 7523 JWT bearer grant](https://www.rfc-editor.org/rfc/rfc7523#section-2.1) and obtain
a fresh access token when needed. Spiral stores the Workload's public key. Keep its private
RSA PEM key in the Collector's secret mount. See
[Spiral's Workload key guide](https://docs.spiraldb.com/docs/services/workloads/private-keys)
for key creation and public key registration.

1. Open **Settings → Collector**, enter the **Collector Workload ID** and select
   **Allow Collector**. Manage additional producers under **General**.
2. Register the RSA public key on the Workload and record its key ID (`kid`). Mount the
   private PEM read-only at `/etc/otelcol/collector.pem` with read access for the Collector's
   runtime user. The extension requires RSA PEM without a passphrase. Spiral's default
   generated P-256 JWK is for other clients.
3. Select **Copy Collector configuration** and run it with the contrib Collector. Set
   `SPIRAL_WORKLOAD_KEY_ID` to the registered `kid` in the Collector's environment. If
   the configuration references `SPIRAL_WORKLOAD_ID`, set it to the allowed Workload ID
   to use. Copy the configuration again after enabling another signal.

The generated exporter uses `oauth2client/spiral`. The assertion names the Workload ID
as issuer and subject and names Spiral's authorization server issuer as its audience
(`https://auth.spiraldb.com` for the hosted service). The token request still goes to
`https://auth.spiraldb.com/oauth/token`. The extension sends a
fresh assertion ID on each exchange. The separate `endpoint_params.resource` names the
app's assigned audience. The resulting Spiral access token has that URL as its sole audience.
The exporter endpoint still names the sink, and the app checks its allowed Workloads.
The generated `expiry_buffer: 10s` lets the Collector reuse short-lived tokens until
they are close to expiry. See the
[Collector JWT grant implementation](https://github.com/open-telemetry/opentelemetry-collector-contrib/blob/v0.165.0/extension/oauth2clientauthextension/jwtbearergranttype.go).

GCP-hosted Spiral clients use the same grant with a Google metadata ID token as their
assertion. Spiral verifies the Workload's configured issuer and identity before issuing
its own access token. The stock Collector's Google client authenticator can attach a
Google ID token directly to a request. The Spiral sink requires the exchanged Spiral
token, so direct Google ID token forwarding does not authenticate the producer.

The generated configuration accepts OTLP HTTP and gRPC on loopback and forwards
uncompressed OTLP HTTP to the app with TLS verification. Adjust the receiver network
configuration if the application runs in a separate container or on another host.
For Docker port publishing, bind the receiver to the container interface and publish the
port only on the intended host interface. Use the [persistent queue reference](../deploy/local/collector-qualification.md)
when you need an exporter queue and restart tolerance.

For a logs-only deployment outside the UI, use the [stock Collector example](../deploy/collector/workload-token.yaml).
Set `SPIRAL_AUTH_URL` to your authorization server's issuer identifier without a trailing slash
(`https://auth.spiraldb.com` for the hosted service), `O11Y_SINK_ENDPOINT`
to the exact HTTPS sink URL, `O11Y_APP_AUDIENCE` to the app's assigned audience,
and `SPIRAL_WORKLOAD_ID` and `SPIRAL_WORKLOAD_KEY_ID` to the
registered producer and key. The Collector reads the private PEM from the same path as the
generated configuration.

To update an existing Collector, keep its Workload ID, registered key and sink endpoint.
Set `audience` to the issuer identifier and `endpoint_params.resource` to the assigned app
audience; `token_url` still ends in `/oauth/token`. When using the example file, replace
`SPIRAL_AUTH_TOKEN_URL` with `SPIRAL_AUTH_URL` set to the issuer. Verify an exported record
and a token renewal before retiring the previous configuration. No new Workload is required.

## Project sinks

A Project sink is three Tables on a Spiral Project's `main` branch, named `o11y_logs_TAG`,
`o11y_traces_TAG` and `o11y_metrics_TAG`. `TAG` is four lowercase letters or digits that o11y
chooses when it proposes the sink and that tell the sink apart from others in the same Project.
One Spiral Action, approved in Studio, creates or picks the Project, creates the Tables with
their fold and maintenance Automations, and creates the producer Workload. o11y then gives the
sink a random name, such as `brisk-heron`, which anyone who may write its Tables can change in
o11y. The name is o11y's own: Spiral does not store it. The o11y
intake writes each OTLP request into the signal's Table as one ingest segment, with the
request's own credential, and responds only after the segment commits. The Table's fold
Automation folds the segments into the Table; the intake submits no fold Tasks.

A top-level, nullable UTF-8 logs Table column named `resource.<attribute key>`, such as
`resource.deployment.environment`, holds that resource attribute's string value, or null when
the attribute is absent or not a string. The name is the whole mapping. A key that is empty,
longer than 1024 bytes or contains a control character makes the column misconfigured, and the
intake then refuses logs for the Table with 422. The intake reads the mappings from the Table's
columns at most a minute old, so adding one needs no restart.

### Endpoint

The sink's URL names its Project and tag, and how the bearer token is treated. A stock `otlphttp`
exporter's `endpoint` is the sink's URL; the exporter appends `/v1/logs`, `/v1/traces` and
`/v1/metrics`. `O11Y_HOST` is the app's public origin, the same one app sinks use.

| Sink URL | Bearer token |
|---|---|
| `https://O11Y_HOST/projects/PROJECT_ID/sinks/TAG/workloads/WORKLOAD_ID` | A platform identity token. The intake exchanges it at Spiral's token endpoint with the [RFC 7523 JWT-bearer grant](https://www.rfc-editor.org/rfc/rfc7523#section-2.1) for the Workload, and caches the Spiral token until shortly before it expires. The Workload must trust the token's issuer and claims. |
| `https://O11Y_HOST/projects/PROJECT_ID/sinks/TAG` | A Spiral access token the Collector obtained itself, used unchanged. |

The intake never decodes or logs the presented token; the URL alone chooses how it is used.
The exchange asks for a token whose resources are the stack API and ScanDAL, which the intake
needs to resolve the Tables and write their segments. The Project is in the URL because a
Workload token does not say which Project it may write; naming another Project fails closed. A
tag that is not four lowercase letters or digits is refused with 400.

gRPC method paths are fixed, so a gRPC exporter names the sink in metadata instead:
`x-o11y-project: PROJECT_ID` and `x-o11y-sink: TAG`, plus `x-o11y-workload: WORKLOAD_ID` for a
platform token. A
request that also names an app sink with `x-o11y-sink-id` is refused.

### Delivery

Delivery is at least once: a request that fails after its segment may have been stored returns
a retryable status, and the sender's retry may duplicate it. The intake keeps no queue and
shares no batch between requests, so keep the sender's retry enabled. It accepts uncompressed
OTLP protobuf up to 1 MiB per request, as app sinks do: set `compression: none`, and keep
batches below the limit.

| Response | Meaning | Sender |
|---|---|---|
| 200 | Written and committed | |
| 400, gRPC `InvalidArgument` | The telemetry or the identifiers in the URL cannot be used | Drops it |
| 401, gRPC `Unauthenticated` | No token, or Spiral refused to exchange the platform token (any 4xx but 429) | Drops it |
| 422, gRPC `FailedPrecondition` | The sink's Table does not match what o11y writes: another layout or schema, or misconfigured resource columns | Drops it; fix the Table |
| 404, gRPC `NotFound` | The Project or a Table does not exist, or the credential may not write it | Drops it |
| 413, 415 | Over 1 MiB, or not uncompressed protobuf | Drops it |
| 429, 503, gRPC `Unavailable` | Not written: overloaded, the token endpoint failed or throttled, or a transient Spiral failure | Retries |

### Platform identity

Studio's setup generates the Collector configuration for the identity the Workload trusts. On
Google Cloud, `googleclientauth` attaches a Google ID token for Spiral's authorization server:

```yaml
extensions:
  googleclientauth:
    token_type: id_token
    audience: "https://auth.spiraldb.com"
exporters:
  otlp_http/o11y:
    endpoint: "https://O11Y_HOST/projects/PROJECT_ID/sinks/TAG/workloads/WORKLOAD_ID"
    compression: none
    auth:
      authenticator: googleclientauth
    sending_queue:
      enabled: false
service:
  extensions: [googleclientauth]
```

On Kubernetes, project a service account token with Spiral's authorization server as its
audience, and send it with `bearertokenauth`, which rereads the file as Kubernetes rotates it.
GitHub Actions and other OpenID Connect issuers work the same way with a token file.

```yaml
# Pod spec
volumes:
  - name: spiral-token
    projected:
      sources:
        - serviceAccountToken:
            path: token
            audience: https://auth.spiraldb.com
            expirationSeconds: 3600
```

```yaml
# Collector
extensions:
  bearertokenauth:
    filename: /var/run/secrets/spiral/token
exporters:
  otlp_http/o11y:
    endpoint: "https://O11Y_HOST/projects/PROJECT_ID/sinks/TAG/workloads/WORKLOAD_ID"
    compression: none
    auth:
      authenticator: bearertokenauth
    sending_queue:
      enabled: false
service:
  extensions: [bearertokenauth]
```

### A private key instead

A Collector with no platform identity signs its own JWT-bearer assertion with a private key
registered on the Workload in Spiral, as [for app sinks](#configure-the-stock-collector), and
sends the Spiral access token to the Project's URL. It asks for the stack API and ScanDAL as
resources, as the intake's own exchange does. Studio's setup shows this configuration under
**Private key**.

```yaml
extensions:
  oauth2client/spiral:
    token_url: "https://auth.spiraldb.com/oauth/token"
    grant_type: urn:ietf:params:oauth:grant-type:jwt-bearer
    client_id: "WORKLOAD_ID"
    client_certificate_key_file: /etc/otelcol/collector.pem
    client_certificate_key_id: "${env:SPIRAL_WORKLOAD_KEY_ID}"
    audience: "https://auth.spiraldb.com"
    expiry_buffer: 10s
    endpoint_params:
      resource: ["https://api.spiraldb.dev", "https://scandal.spiraldb.dev"]
exporters:
  otlp_http/o11y:
    endpoint: "https://O11Y_HOST/projects/PROJECT_ID/sinks/TAG"
    compression: none
    auth:
      authenticator: oauth2client/spiral
    sending_queue:
      enabled: false
service:
  extensions: [oauth2client/spiral]
```

## Qualification

```sh
uv run --script scripts/collector_credential_qualification.py
```

CI runs the pinned stock Collector against a synthetic TLS token issuer and OTLP receiver on
one loopback-only network namespace. The issuer verifies the assertion's signature, claims,
unique ID and exact application resource. The test checks recovery after temporary token endpoint
failure, token reuse, renewal after expiry without a Collector restart, and exact accepted
OTLP payloads. This fixture exercises the stock grant and OTLP transport. The separate
[Spiral Auth qualification](https://github.com/spiraldb/o11y.spiral.build/issues/17)
covers actual Spiral issuance and sink authorization.

The earlier Collector 0.139.0 token-file flow is retained in the
[historical configured Linux proof](../deploy/container/configured-linux.md) and
[the original credential guide](https://github.com/spiraldb/o11y.spiral.build/blob/12efb6465d5907fb757bdaea4139de2fe84747f4/docs/collector-credentials.md)
for reproduction with its recorded artifact.

## gRPC sink routing

For direct gRPC export, use the stock `otlp` exporter with endpoint `YOUR_O11Y_HOST:443`,
the same `oauth2client/spiral` authenticator and the application resource above. Configure:

```yaml
headers:
  x-o11y-sink-id: "SINK_UUID"
```

Use exactly one lowercase hyphenated UUID. This selects a sink; its current allowed Workload,
installation and Organization checks still authorize intake. The HTTP exporter keeps the sink
in its endpoint and needs no routing header.

## Assigned app audience

Spiral now assigns the app `<stack API>/apps/<app_id>` and accepts the earlier origin audience
through an alias in the authorization server's configuration. The app accepts tokens for either.
Collector setup shows only the assigned audience. Move existing Collectors' `resource` to it;
Spiral removes the alias once its logs show no Collector still requesting the origin.

## Static audience rollout (historical)

Existing per-sink access tokens are rejected by the new verifier. Prepare by allowing
`https://o11y.spiral.build` on each producer Workload while its running Collector keeps
requesting the old sink resource. Prepare Collector configurations that request the origin,
but do not activate them against the old app. Keep the export endpoint and per-sink allowed
producers unchanged. Coordinate activation of the new app and Collector resources, or pause
and queue producers during the cutover. Old app revisions reject new origin tokens and new
app revisions reject old sink tokens; this implementation provides no dual-acceptance window
or zero-downtime sequential rollout. After all producers have switched,
remove retired sink entries from Workload audience lists. The live mirror configurations live
in `spiraldb/infra` under `config/otel-o11y-*.yaml`, not in this app repository.

A token now works on every sink that explicitly allows its Workload in the same installation
and Organization. Use separate Workloads when producers need separate sink permissions.
Historical qualification records below and on linked pages used sink audiences and do not
qualify this migration; rerun their current fixtures before claiming deployed qualification.
