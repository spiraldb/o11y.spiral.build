# Historical configured traces runtime qualification

> Historical qualification: the recorded runs used per-sink token audiences. Current fixtures
> request the static application origin and gRPC uses `x-o11y-sink-id`; these records do not
> qualify that migration. See [Collector credentials](collector-credentials.md).


This checkpoint uses a legacy token-file fixture. For current deployments, use the
[stock Collector credential guide](collector-credentials.md).

The opt-in `qualify_traces_runtime` example uses public SDK clients, one explicitly
owned fixture from `scripts/spiral_fixture.py`, and a disposable local PostgreSQL
database. It creates exactly one logs Table and one spans Table in that fixture's
Project, checks actual Table metadata/schema and the live active installation, and
seeds the local sink through `PostgresSinkDatabase`. It never creates an application,
installation, Workload or grant, and refuses to overwrite an existing sink.

Use the same explicit app key, origin, app client ID and local `O11Y_DATABASE_URL`
for the configured server. `O11Y_DATABASE_URL` is required only for `prepare` and
must identify a loopback/Unix-socket database. Keep generated fixture keys and
artifacts in a real private directory; no saved user credential is copied.

```sh
cargo run -p o11y --example qualify_traces_runtime -- prepare \
  MANIFEST APP_PRIVATE_JWK PRODUCER_PRIVATE_JWK PRIVATE_RUN_DIRECTORY
```

Preparation writes the stable Table IDs, sink revision and two fresh trace IDs in
`trace-proof.json`, official OTLP exports in `grpc.pb` and `http.pb`, and a private
short-lived producer token in `token/access.token`. Retain this metadata before
cleanup. Preparation is not a delegated human configuration/API qualification.
It seeds a controlled runtime test, rather than pretending to perform browser OAuth.

Run the stock contrib Collector `0.139.0` with two OTLP/HTTP receivers on loopback
published ports. Pipeline one uses the standard `otlp` gRPC exporter; pipeline two
uses `otlphttp`. Both forward to the configured server, with no batch processor,
export queue, compression or retry during this controlled proof. The HTTP exporter
base URL ends in `/sinks/SINK_UUID`; the gRPC endpoint uses the standard fixed
service paths. Both authenticate with this extension:

```yaml
extensions:
  bearertokenauth/fixture:
    filename: /var/run/fixture/access.token
exporters:
  otlp/intake:
    endpoint: proxy:8443
    auth: {authenticator: bearertokenauth/fixture}
    tls: {ca_file: /etc/proxy/cert.pem}
    compression: none
    sending_queue: {enabled: false}
    retry_on_failure: {enabled: false}
  otlphttp/intake:
    endpoint: https://proxy:8443/sinks/SINK_UUID
    auth: {authenticator: bearertokenauth/fixture}
    tls: {ca_file: /etc/proxy/cert.pem}
    compression: none
    sending_queue: {enabled: false}
    retry_on_failure: {enabled: false}
service:
  extensions: [bearertokenauth/fixture]
```

Mount only the `token/` directory read-only into Collector. The gRPC file-auth
extension requires TLS. The local run used standard nginx `1.29.3-alpine` on the
owned Compose network with an ephemeral certificate whose SAN matched `proxy`;
Collector trusted only that fixture certificate. nginx forwarded the gRPC method
prefix `/opentelemetry.proto.collector.` through `grpc_pass` to the private h2c
server and HTTP through `proxy_pass`. No public listener or external telemetry
export destination was configured. All local containers/networks had exact owned
run labels and a Compose manifest/checksum, checked before cleanup.

After the server and Collector are ready, send each prepared export through its
respective Collector receiver, then independently read the actual spans Table:

```sh
cargo run -p o11y --example qualify_traces_runtime -- send \
  MANIFEST APP_PRIVATE_JWK PRODUCER_PRIVATE_JWK PRIVATE_RUN_DIRECTORY \
  http://127.0.0.1:GRPC_PIPELINE_HTTP_PORT \
  http://127.0.0.1:HTTP_PIPELINE_HTTP_PORT http://127.0.0.1:APP_PORT
cargo run -p o11y --example qualify_traces_runtime -- verify \
  MANIFEST APP_PRIVATE_JWK PRODUCER_PRIVATE_JWK PRIVATE_RUN_DIRECTORY
```

`send` refreshes the test token immediately before exporting and verifies its exact
scope using the public SDK verifier. It requires complete official OTLP responses,
401 for a wrong sink, and 401 when the producer calls generated app `getSink`.
`verify` creates a separate renewable installation SDK client, reopens the stable
Table, applies an exact native binary trace-ID filter before a three-row limit,
and checks the distinct root and child IDs, native name/revision, and complete
known official Span/event/link/resource/scope equality. A duplicate cannot mask a
missing expected span. An ambiguous failure is not automatically retried.

For actual credential rotation, run the ordinary `renew_collector_token` example
against this Workload and exact sink audience, writing to the same `token/`
directory. Keep Collector running beyond the first token's lifetime. `probe` does
not exchange credentials or replace the token file: it sends two new non-empty
trace exports using only the helper's renewed file, then independently verifies
them. Empty exports can be optimized by Collector and are not sufficient evidence.

```sh
cargo run -p o11y-ingest --example renew_collector_token -- \
  https://auth.spiraldb.com WORKLOAD_ID PRODUCER_PRIVATE_JWK \
  https://APP_ORIGIN/sinks/SINK_UUID PRIVATE_RUN_DIRECTORY/token
# After the original token expires, in another terminal:
cargo run -p o11y --example qualify_traces_runtime -- probe \
  MANIFEST APP_PRIVATE_JWK PRODUCER_PRIVATE_JWK PRIVATE_RUN_DIRECTORY \
  http://127.0.0.1:GRPC_PIPELINE_HTTP_PORT http://127.0.0.1:HTTP_PIPELINE_HTTP_PORT
```

Cleanup only after all shared fixture users finish: stop the exact owned server
and renewal processes; inspect ownership/checksum and remove the owned Collector,
proxy, network and PostgreSQL container; preview then execute the provisioner's
owned cloud cleanup. Verify recorded cloud resources are inactive/missing through
public reads. Preserve nonsensitive metadata/evidence and remove only this run's
generated private key/token directory. Project deletion follows platform lifecycle;
never delete storage objects directly.

## Recorded live evidence

On 2026-11-08, runtime integration `7d47251` with public SDK source `effb33017e`
and deployed Spiral services passed both stock Collector forwarding paths through
TLS to the actual configured PostgreSQL runtime. Project `o11y-fixture-004189`
contained logs Table `76db26e3-ae81-48ba-8c03-ebd674626e99` and spans Table
`969fa392-6e75-46b8-a335-d56974376c52`. Sink revision 1 routed to `main` /
`spans_qualification`. Independent native/protobuf checks read four matching spans
at version `01a1b98d-07e3-7471-91bc-bda3d69302cd` for trace IDs
`f504045a23bc446abc0291b96cf8efd1` and `70d309c6b7914878bfb2385075ff1379`.
Wrong-sink ingestion and producer access to generated app `getSink` both returned 401.

The deployed SDK token lifetime was approximately 60 seconds. An initial token
expired during setup and was explicitly rejected; that attempt is not successful
publication evidence. This identified the prior renewal helper's 120-second minimum
as incompatible with the deployed service. Helper revision `ddb2457` accepts usable
short lifetimes and refreshes halfway through remaining SDK-reported lifetime.

With that actual helper running, the unchanged Collector container remained up
past the original token's expiry; a 66-second observation saw three atomic token
file replacements. New non-empty gRPC and HTTP exports then published four more
spans at version `01a1b990-f658-7441-97fb-864f8e7b60bf`, for trace IDs
`98f81433f301462aabdc2b5ded296342` and `dc3562b84a8e4dd1993197ad792ea23d`.
A separate installation SDK client again verified exact binary-ID filtering and
full known span/event/link/context equality. The probe performed no producer token
exchange or file update: only the renewal helper supplied current credentials.
The shared run stayed bounded to 140 spans, including the companion storage/query
proof and an initial rotation response-check attempt preserved in private evidence.

This qualifies the configured local server/real PostgreSQL routing, actual
installation-authenticated synchronous publication, standard Collector gRPC/HTTP
forwarding over TLS, and this deployed short-lived credential renewal path. It
does not qualify delegated human OAuth, GCP deployment, crash recovery, throughput,
exactly-once delivery or uninterrupted operation through an authorization-server
outage. Ordinary retry can duplicate spans after an ambiguous response.

After both workers finished, the provisioner's ownership-checked cleanup preview
and execution succeeded. Public generated SDK reads for the recorded Project,
Application, installation and deactivated Workload all returned 404; the remaining
resource manifest was empty. The exact owned Collector/proxy/network and PostgreSQL
container were removed, server/renewal processes stopped, and only the generated
fixture key/token/certificate directory was destroyed. Nonsensitive qualification
and cleanup manifests were retained. This confirms logical resource cleanup, not
physical object reclamation outside the platform's lifecycle policies.
