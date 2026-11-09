# Renewable Collector producer credentials

A producer uses a dedicated Spiral **Workload** credential for one canonical sink audience,
`https://YOUR_O11Y_HOST/sinks/SINK_UUID`. Add that Workload ID to the sink's allowed producers
and configure its permitted audience in Spiral. A producer credential cannot query logs.
Do not give the Collector an Application signing key, an installation writer credential,
or a user's interactive token.

## Configure the stock Collector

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
Set `SPIRAL_AUTH_TOKEN_URL` to your authorization server's token endpoint, `O11Y_SINK_ENDPOINT`
to the exact HTTPS sink URL, and `SPIRAL_WORKLOAD_ID` and `SPIRAL_WORKLOAD_KEY_ID` to the
registered producer and key. The Collector reads the private PEM from the same path as the
generated configuration.

## Qualification

```sh
uv run --script scripts/collector_credential_qualification.py
```

CI runs the pinned stock Collector against a synthetic TLS token issuer and OTLP receiver on
one loopback-only network namespace. The issuer verifies the assertion's signature, claims,
unique ID and exact sink resource. The test checks recovery after temporary token endpoint
failure, token reuse, renewal after expiry without a Collector restart, and exact accepted
OTLP payloads. This fixture exercises the stock grant and OTLP transport. The separate
[Spiral Auth qualification](https://github.com/spiraldb/o11y.spiral.build/issues/17)
covers actual Spiral issuance and sink authorization.

The earlier Collector 0.139.0 token-file flow is retained in the
[historical configured Linux proof](../deploy/container/configured-linux.md) and
[the original credential guide](https://github.com/spiraldb/o11y.spiral.build/blob/12efb6465d5907fb757bdaea4139de2fe84747f4/docs/collector-credentials.md)
for reproduction with its recorded artifact.
