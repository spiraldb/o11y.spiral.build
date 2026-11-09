# Renewable Collector producer credentials

A producer uses a dedicated Spiral **Workload** credential for one canonical sink audience,
`https://YOUR_O11Y_HOST/sinks/SINK_UUID`. Add that Workload ID to the sink's allowed producers
and configure its permitted audience in Spiral. A producer credential cannot query logs.
Do not give the Collector an Application signing key, an installation writer credential,
or a user's interactive token.

## Configure the stock Collector with a Workload key

Use OpenTelemetry Collector Contrib `v0.165.0`. Its `oauth2client` extension can sign an
[RFC 7523 JWT bearer grant](https://www.rfc-editor.org/rfc/rfc7523#section-2.1) and obtain
a fresh access token when needed. Spiral stores the Workload's public key. Keep its private
RSA PEM key in the Collector's secret mount. See
[Spiral's Workload key guide](https://docs.spiraldb.com/docs/services/workloads/private-keys)
for key creation and public key registration.

1. Give the Workload the exact HTTPS sink audience shown in **Manage → Collector setup**.
   Allow that Workload in the sink's **Producer Workload IDs**.
2. Register the RSA public key on the Workload and record its key ID (`kid`). Mount the
   private PEM read-only at `/etc/otelcol/collector.pem` with read access for the Collector's
   runtime user. The extension requires RSA PEM without a passphrase. Spiral's default
   generated P-256 JWK is for other clients.
3. Select **Copy Collector configuration** and run it with the contrib Collector. Set
   `SPIRAL_WORKLOAD_KEY_ID` to the registered `kid` in the Collector's environment. If
   the configuration references `SPIRAL_WORKLOAD_ID`, set it to the allowed Workload ID
   to use. Copy the configuration again after enabling another signal.

The generated exporter uses `oauth2client/spiral`. The assertion names the Workload ID
as issuer and subject and names Spiral's authorization server token endpoint as its audience
(`https://auth.spiraldb.com/oauth/token` for the hosted service). The extension sends a
fresh assertion ID on each exchange. The separate `endpoint_params.resource` names the
exact sink URL. The resulting Spiral access token has that sink URL as its audience.
The generated `expiry_buffer: 10s` lets the Collector reuse short-lived tokens until
they are close to expiry. See the
[Collector JWT grant implementation](https://github.com/open-telemetry/opentelemetry-collector-contrib/blob/v0.165.0/extension/oauth2clientauthextension/jwtbearergranttype.go).

The generated configuration accepts OTLP HTTP and gRPC on loopback and forwards
uncompressed OTLP HTTP to the app with TLS verification. Adjust the receiver network
configuration if the application sending telemetry cannot reach those loopback
listeners. Use the [persistent queue reference](../deploy/local/collector-qualification.md)
when you need an exporter queue and restart tolerance.

## Use Cloud Run service identity

Attach a trust policy to the producer Workload for issuer `https://accounts.google.com`.
Match the `sub` claim to the numeric `uniqueId` of the Cloud Run service account. Leave the
policy audience unset or set it to the Spiral token endpoint. Add the Workload to the exact
sink's allowed producers and configure its permitted sink audience as above. See
[Spiral's platform identity guide](https://docs.spiraldb.com/docs/services/workloads/platform-identity).

```sh
spiral workloads trust add "$WORKLOAD_ID" --gcp-service-account "$GCP_SERVICE_ACCOUNT_UNIQUE_ID"
```

Cloud Run containers in the same service use the same service account. Matching its
`sub` trusts every deployment that uses that account. Use a dedicated source service account
when the trust should cover only one source. A Collector listening on loopback limits network
access to that Cloud Run instance, while the trust policy follows the service account.

The stock Collector's `googleclientauth` extension can attach a Google ID token to an
exporter request. The sink requires a Spiral access token. Run the helper below to get the
Google ID token from [Cloud Run metadata](https://docs.cloud.google.com/run/docs/authenticating/service-to-service#use_the_metadata_server)
and exchange it using the RFC 7523 JWT bearer grant. The Google token's audience is
`https://auth.spiraldb.com/oauth/token` on hosted Spiral. The exchange's `resource` is the
exact sink URL, such as `https://o11y.spiral.build/sinks/SINK_UUID`. The Collector reads the
resulting short-lived Spiral access token from a watched file.

## Run the token-file helper

Build the Unix helper against the repository's pinned public SDK source. Choose GCP service
identity explicitly with `--gcp`, or pass the path to a private Workload JWK. The helper uses
the selected credential source and the given Workload ID without falling back to environment
credentials. Both modes use stock `bearertokenauth` to read the renewed token file.

```sh
# Prepare the pinned SDK source as described in the repository setup instructions.
cargo build -p o11y-ingest --example renew_collector_token
install -d -m 700 /PRIVATE/PATH/o11y-token
./target/debug/examples/renew_collector_token \
  https://auth.spiraldb.com \
  "$WORKLOAD_ID" \
  --gcp \
  https://o11y.spiral.build/sinks/SINK_UUID \
  /PRIVATE/PATH/o11y-token
```

### Use a private JWK with older Collectors

The contrib Collector 0.139.0 `oauth2client` extension supports client secrets. Use the
helper when supplying a private Workload JWK to that Collector. See the pinned
[OAuth extension configuration](https://github.com/open-telemetry/opentelemetry-collector-contrib/blob/v0.139.0/extension/oauth2clientauthextension/config.go)
and [bearer extension implementation](https://github.com/open-telemetry/opentelemetry-collector-contrib/blob/v0.139.0/extension/bearertokenauthextension/bearertokenauth.go).
Provision the Workload and key through Spiral's Workload administration flow.

```sh
chmod 600 /PRIVATE/PATH/workload-private.jwk.json
./target/debug/examples/renew_collector_token \
  https://auth.spiraldb.com \
  work_YOUR_WORKLOAD_ID \
  /PRIVATE/PATH/workload-private.jwk.json \
  https://YOUR_O11Y_HOST/sinks/SINK_UUID \
  /PRIVATE/PATH/o11y-token
```

### Renewal behavior

Use the actual authorization service for your stack. The helper requires HTTPS for auth and
sink audience URLs. Keep one helper per output directory. It publishes `access.token` using a
0600 temporary file, file sync, atomic rename, and directory sync. The output directory must
already exist with private permissions (0700); a symlink directory or JWK file is rejected.
The process emits static lifecycle messages and never prints the token, key, or SDK error body.

The authorization server chooses the token lifetime. The helper refreshes halfway through
the reported remaining lifetime, capped at five minutes; a token with 59 seconds remaining is
refreshed after about 29.5 seconds. It rejects newly received tokens with less than ten seconds
remaining, avoiding unusable credentials and busy polling. Each exchange has a ten-second
deadline; five attempts use bounded exponential delays (1, 2, 4, 8 seconds), then the process
exits with an error. An outage can outlast a short token's remaining lifetime during these
retries; there is no guarantee of uninterrupted authorization. SIGINT/SIGTERM cancels exchange/backoff/sleep promptly. Supervise it and monitor
failure. The last complete token remains on disk after failure or shutdown and eventually
expires; the helper does not delete a credential while the Collector is using it.

### Configure the bearer token file

For a dedicated Collector, start the helper and wait for the first successful renewal before
starting the Collector. For a shared Collector, use the
[non-blocking startup settings](../deploy/container/README.md#run-a-cloud-run-token-sidecar-with-the-stock-collector).

Mount the **whole token directory** read-only at `/var/run/o11y-token`, not just `access.token`:
an individual file bind mount pins the replaced inode. Give the Collector's runtime UID read
access. The example's 0700 directory and 0600 files normally require the helper and Collector
to use the same UID. On Cloud Run, both containers can mount a
[shared in-memory volume](https://docs.cloud.google.com/run/docs/configuring/services/in-memory-volume-mounts).
Create a private subdirectory in that volume for the token. Keep any private Workload JWK
outside the shared volume. For renewal between requests, the running helper needs CPU
[allocated while the instance is idle](https://docs.cloud.google.com/run/docs/configuring/billing-settings).

Use [the auth configuration example](../deploy/collector/workload-token.yaml) with
`O11Y_SINK_ENDPOINT=https://YOUR_O11Y_HOST/sinks/SINK_UUID`. The standard OTLP HTTP exporter
adds `/v1/logs`. TLS certificate verification remains enabled. `compression: none` matches
the current intake's uncompressed protobuf support. Local OTLP receiver network access needs
its own deployment configuration.

That example covers authentication, not a complete resilience deployment. Combine its
extension/exporter auth with the bounded persistent queue and retry configuration in
[the Collector qualification reference](../deploy/local/collector-qualification.md). Keep requests batched
upstream if relying on export-queue acceptance; an asynchronous batch processor changes the
receiver acknowledgment boundary. Tokens stay out of queue records and configuration exports.

Renewal normally prevents expiry gaps. An OTLP 401 is a permanent exporter failure: data sent
with an invalid/revoked token can be dropped even with a queue. The rotation test verifies
recovery for subsequent requests, not replay of permanently rejected requests. Sink suspension,
removed producer permission, or revoked Workload credentials must remain denied. At-least-once
retries can produce duplicates after an ambiguous publication response.

### Legacy qualification and limits

```sh
uv run --script scripts/collector_credential_qualification.py
cargo test -p o11y-ingest --example renew_collector_token
cargo clippy -p o11y-ingest --example renew_collector_token -- -D warnings
```

The Docker qualification starts an isolated stock contrib 0.139.0 Collector and a private
synthetic TLS/auth OTLP target. It uses official Python OTLP protobuf classes and distinctive
per-request resource attributes. Three exact typed payloads are accepted; two attempts with
a now-invalid credential are denied and never accepted. Two atomic token-file replacements
are observed by the same running Collector container, with zero restarts. It verifies ownership
before cleanup and removes only its own containers/network and private temporary files.

This passed locally on Docker 29.8.2 arm64, with Collector image digest
`sha256:faf125d656fa47cea568b2f3b4494efd2525083bc75c1e96038bc23f05cd68fd`. It proves stock file-watcher reload and subsequent
HTTP export recovery, not real Spiral authentication, JWT expiry handling, gRPC, publication,
or platform permission enforcement. Tokens and the backend in this test are synthetic. The
Rust tests separately cover atomic/private replacement, rejected malformed tokens, insecure
directory rejection, and lifetime-relative renewal scheduling.

The separate [configured traces runtime proof](traces-runtime-qualification.md) also passed
against actual Spiral Workload tokens with approximately 60-second lifetimes. The unchanged
Collector remained running past the original token's expiry while this helper performed
three atomic replacements over 66 seconds. New non-empty HTTP and gRPC exports then published
four spans, independently verified through native trace-ID predicates and official protobuf
roundtrips. That probe could neither mint credentials nor replace the token file. The real
proof uses the corrected half-life policy in `ddb2457` and covers private-key Workload
authentication. Cloud Run service identity and recovery from authorization service outages
require separate qualification.

These qualification records describe the token-file flow. The historical proof used SDK
source `effb33017ee6039e2b0a69528200df81ec61e19d`. See
[the current source pin](../toolchains/spiral-source.json) when building the helper.
