# Historical configured metrics runtime qualification

> Historical qualification: the recorded runs used per-sink token audiences. Current fixtures
> request the static application origin and gRPC uses `x-o11y-sink-id`; these records do not
> qualify that migration. See [Collector credentials](collector-credentials.md).


This checkpoint uses a legacy token-file fixture. For current deployments, use the
[stock Collector credential guide](collector-credentials.md).

`qualify_metrics_runtime` is an opt-in bounded test of the actual configured server,
PostgreSQL sink directory, stock Collector and deployed public Spiral APIs. It
reuses a released owned points Table and creates only one empty logs Table in that
same owned Project. It does not provision identity, grant resources, alter an
existing sink or substitute personal credentials for installation writes.

The fixture provisioner manifest and `metrics-binding.json` identify the exact
Project, installation, Workload, sink, existing Table, branch/path, revision and
processing identities. Preparation checks the actual Table ID, owning Project,
schema and live exact active installation before using committed state APIs to
seed the local disposable database. The configured server uses the same database,
app client ID, canonical HTTPS origin and explicit private app key.

Create a private runtime directory (0700) below the generated fixture key directory,
with a private `token/` directory. Supply the same local `O11Y_DATABASE_URL` as the
server when preparing:

```sh
cargo run -p o11y --example qualify_metrics_runtime -- prepare \
  OWNED_MANIFEST APP_PRIVATE_JWK PRIVATE_RUNTIME_DIRECTORY METRICS_BINDING_JSON
```

Run the actual `renew_collector_token` helper with the fixture Workload key, exact
canonical `https://APP_ORIGIN/sinks/SINK_UUID` audience, and private `token/`
directory. Only that helper writes `access.token`; the qualifier never exchanges
or overrides a producer credential. Use its SDK-reported half-life renewal policy,
not a custom JWT expiry parser. Start it before Collector and keep it running.

Use stock contrib Collector `0.139.0` with separate OTLP/HTTP receiver ports feeding
its ordinary `otlp` gRPC and `otlphttp` metrics exporters. Both use the standard
`bearertokenauth` file extension and mount the whole token directory read-only.
The gRPC exporter requires TLS for those credentials. The local test uses the
[qualified TLS proxy/file-auth pattern](traces-runtime-qualification.md): nginx
`1.29.3-alpine`, a uniquely generated certificate trusted only by this Collector,
and a private labeled Compose network. gRPC uses the standard fixed MetricsService
method path; HTTP's base endpoint ends in `/sinks/SINK_UUID`. No batch processor,
export queue or retry is enabled during the controlled proof, and compression is
explicitly disabled. Receiver ports bind only loopback; no unrelated telemetry
export destination is configured.

Keep the same Collector running beyond the initial roughly 60-second token's
lifetime and observe atomic helper replacements. Then send one nonempty export
through each path and independently verify the result:

```sh
cargo run -p o11y --example qualify_metrics_runtime -- send \
  OWNED_MANIFEST APP_PRIVATE_JWK PRIVATE_RUNTIME_DIRECTORY \
  http://127.0.0.1:GRPC_PIPELINE_HTTP_PORT \
  http://127.0.0.1:HTTP_PIPELINE_HTTP_PORT http://127.0.0.1:APP_PORT
cargo run -p o11y --example qualify_metrics_runtime -- verify \
  OWNED_MANIFEST APP_PRIVATE_JWK PRIVATE_RUNTIME_DIRECTORY
```

The prepared payloads start with the independently protoc-generated five-family
fixture, use current point times and unique per-transport service/metric names,
and add i64 extrema, a NaN payload, negative zero, both infinities and a missing
stale value. Each has 15 raw points. Complete official OTLP responses are required.
The qualifier also requires 401 for the wrong sink audience and for producer access
to generated app `getSink`; it makes no positive delegated-user claim.

An independently constructed renewable installation SDK client reopens the same
stable Table. Native exact-service predicates run before a 41-row bound, excluding
the fixture's earlier noise rows. The verifier first matches the exact multiset of
metric names and known point protobufs; duplicate rows cannot mask missing points.
It then checks official empty-point Metric descriptors, resource/scope context,
canonical series/descriptor keys, exact native integer and float bits, missing-value
nulls, explicit/exponential histogram lists and ordered summary quantile lists.
The checked sink revision and Table/version are explicit. Original wire framing and
unknown future protobuf fields are outside this known-field qualification.

There is no automatic resend after a timeout or ambiguous publication. Ordinary
Collector retry may produce duplicate raw observations. The proof does not qualify
PromQL or another evaluator, metric rates/accumulation, deduplication, rollups,
complete streams, newest-first results, physical scan cost or throughput. Histogram
and summary data remain raw observations, not merge or percentile guarantees.
Human OAuth, delegated interactive search, cloud deployment and crash recovery
remain separate qualification boundaries.

After all shared fixture users finish, preserve nonsensitive proof/IDs and inspect
exact local resource labels and the Compose checksum before stopping the server,
renewal helper, Collector, proxy and disposable PostgreSQL. Preview then execute
`scripts/spiral_fixture.py cleanup` for only this fixture, confirm public reads of
its recorded identities/Project return 404, and only then destroy generated private
keys/tokens/certificates. Keep nonsensitive cleanup manifests; logical deletion is
not a direct object-storage deletion or physical reclamation claim.

## Recorded live evidence

On 2026-11-08, integration `1e7dbb0` using public SDK source `effb33017e` passed
against the actual configured server, committed-migration PostgreSQL and deployed
Spiral services. The shared owned Project was `o11y-fixture-028906`; its released
points Table `20a1f481-3896-4a2d-998c-6771ec47c067` remained at
`main/metrics_qualification`, sink revision 1 with the approved V1 processing IDs.
The qualifier created only empty logs Table `44733236-6071-4d76-9a0f-6d32a89c89a0`.

Stock Collector `0.139.0` and nginx `1.29.3-alpine` stayed running while the actual
SDK helper replaced the token twice during a 66-second observation. After the
original approximately 60-second credential expired, each standard TLS gRPC/HTTP
exporter published its distinct 15-point payload using only the renewed token file.
Both official responses were complete success; wrong-sink audience and producer
access to generated interactive `getSink` returned 401.

Independent exact-service-filtered reads before the 41-row limit matched all 30
expected point payloads and known descriptors/context, canonical identities, native
integer/float bits, stale nulls and histogram/exponential/summary lists at immutable
version `01a1b9b8-5cdf-7617-bde3-256485d9e358`. The run added only 30 points to the
storage worker's earlier 144, leaving 174 raw rows in the shared bounded fixture.
No duplicate masked a missing expected payload. No human OAuth, delegated search,
evaluator, rollup, scan-cost, benchmark, cloud deployment or crash-recovery claim
is made by this result.

## Final cleanup evidence

After the shared read-only pinned-input proof finished, the root coordinator released
cleanup on 2026-11-08. The provisioner's ownership-checked preview and execution
removed only this fixture's recorded resources. Subsequent public generated SDK
reads each returned 404:

- Project `o11y-fixture-028906`.
- Application `client_pihUaf0nb9Fa`.
- Installation `inst_xXQiOuGZ8cao`.
- Workload `work_DNLihPE9zSaL` (deactivated by the provisioner).

The owned manifest now contains `resources: {}`. The generated private metrics
key/token/certificate directory was destroyed only after those checks. Nonsensitive
proof, final cleanup evidence and the empty ownership manifest were preserved in
the fixture state directory. The ordinary saved SDK login was refreshed through
the public SDK when needed; no user credentials were copied or printed.

The previously removed owned server, renewal helper, Collector, TLS proxy,
PostgreSQL container/volume and private network remain absent. Recorded container
IDs and metrics resource names were rechecked, and local ports 18082, 32991, 32992
and 32993 were closed. Shared containers and unrelated resources were untouched.
Project removal is lifecycle deletion; this does not assert immediate physical
object-storage garbage collection or directly delete storage objects.
