# OTLP intake

`router(authenticator, logs_publisher, limits)` remains the HTTP logs-only entry point.
`signals_router(authenticator, logs_publisher, traces_publisher, limits)` adds HTTP
traces and the official generated tonic logs/traces services on the same Axum router:

| Protocol | Endpoint |
| --- | --- |
| HTTP protobuf logs | `/sinks/{sink_id}/v1/logs` |
| HTTP protobuf traces | `/sinks/{sink_id}/v1/traces` |
| gRPC logs | `/opentelemetry.proto.collector.logs.v1.LogsService/Export` |
| gRPC traces | `/opentelemetry.proto.collector.trace.v1.TraceService/Export` |

Both use the standard `Authorization: Bearer …` header/metadata. The token audience
is exactly `https://YOUR_APP_ORIGIN/sinks/SINK_UUID`, regardless of transport.
For fixed gRPC service paths, the sink UUID is derived only after the public SDK has
verified the token. It must be a single exact canonical audience; descendants,
queries, fragments and additional audiences are rejected. No custom sink metadata
or custom Collector is needed. Producer Workload, installation, Organization,
allowlist, current lifecycle and live installation checks are shared across protocols.
The requested signal must be configured in the checked snapshot.

A normal stock Collector can use these exporter settings (supply renewable
short-lived credentials through the operator's standard configuration mechanism):

```yaml
exporters:
  otlp/o11y:
    endpoint: YOUR_APP_HOST:443
    headers:
      Authorization: "Bearer ${env:O11Y_PRODUCER_TOKEN}"
    compression: none
  otlphttp/o11y:
    endpoint: https://YOUR_APP_ORIGIN/sinks/SINK_UUID
    headers:
      Authorization: "Bearer ${env:O11Y_PRODUCER_TOKEN}"
    compression: none
```

Choose one exporter in the logs/traces pipeline and configure its bounded queue
and retry policy. The public host must support HTTP/2 for gRPC and enforce TLS,
raw connection/header limits and header-read timeouts. Local generated-client tests
use HTTP/2 on loopback. The library does not implement TLS or provision identities.

All composed protocols share the configured concurrent-request bound (default 16),
message byte bound (default 1 MiB) and full request deadline (default 30 seconds).
Overflow is rejected immediately without a queue. The gRPC middleware bounds the
complete unary body to the message limit plus its five framing bytes before tonic
decodes it. No gRPC request or response compression is enabled; HTTP accepts only
uncompressed protobuf. OTLP JSON and metrics are not implemented by this router.

Publishers receive the exact `AuthenticatedSink` snapshot checked for the request;
never reload current routing to select destinations. Success must mean that all
records/spans have finished real publication. No partial success, background task
handoff or additional buffer is supplied. Failed or ambiguous publication does not
produce a success response. Retrying after an ambiguous commit may duplicate data.
HTTP retains original protobuf bytes in its request wrapper. The official tonic
decoder normalizes known protobuf fields and discards unknown fields; gRPC wrapper
bytes are the normalized message, not the original wire payload. Canonical stored
rows retain the supported typed OTLP values, not arbitrary unknown wire fields.

Permanent malformed/oversized requests, credential/resource denials and unsupported
compression are non-retryable. HTTP overload/publication-unavailable/deadline errors
are 429/503/504 with Retry-After. gRPC overload/publication-unavailable returns
Unavailable; deadlines return DeadlineExceeded. Oversized bodies return
ResourceExhausted without RetryInfo, a permanent size failure. Resource denials use
opaque NotFound; invalid credentials use Unauthenticated. SDK error bodies and
credentials never appear in responses. Retry semantics follow the
[OTLP specification](https://opentelemetry.io/docs/specs/otlp/).

Tests use real generated tonic clients, signed producer JWTs and local OIDC/JWKS
servers through the public SDK verifier. They cover both signals, HTTP compatibility,
checked revisions, one repository lookup, byte/concurrency/deadline bounds, denied
credentials, disabled compression, publication waiting and opaque error mapping.
They qualify protocol/library behavior; they do not claim deployed Spiral trace
publication, stock Collector integration, cloud deployment or throughput results.
