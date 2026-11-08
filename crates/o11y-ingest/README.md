# OTLP intake

`router(authenticator, logs_publisher, limits)` remains the HTTP logs-only entry point.
`signals_router(authenticator, logs_publisher, traces_publisher, limits)` adds HTTP
traces and the official generated tonic logs/traces services. The backward-compatible
`all_signals_router(authenticator, logs_publisher, traces_publisher, metrics_publisher, limits)`
also enables HTTP metrics and the generated tonic MetricsService on that same Axum router:

| Protocol | Endpoint |
| --- | --- |
| HTTP protobuf logs | `/sinks/{sink_id}/v1/logs` |
| HTTP protobuf traces | `/sinks/{sink_id}/v1/traces` |
| HTTP protobuf metrics (all-signals router) | `/sinks/{sink_id}/v1/metrics` |
| gRPC logs | `/opentelemetry.proto.collector.logs.v1.LogsService/Export` |
| gRPC traces | `/opentelemetry.proto.collector.trace.v1.TraceService/Export` |
| gRPC metrics (all-signals router) | `/opentelemetry.proto.collector.metrics.v1.MetricsService/Export` |

Both use the standard `Authorization: Bearer …` header/metadata. The token audience
is exactly `https://YOUR_APP_ORIGIN/sinks/SINK_UUID`, regardless of transport.
For fixed gRPC service paths, the sink UUID is derived only after the public SDK has
verified the token. It must be a single exact canonical audience; descendants,
queries, fragments and additional audiences are rejected. No custom sink metadata
or custom Collector is needed. Producer Workload, installation, Organization,
allowlist, current lifecycle and live installation checks are shared across protocols.
The requested signal must be configured in the checked snapshot.

A stock Collector can use these exporter settings with the
[renewable credential file](../../docs/collector-credentials.md):

```yaml
extensions:
  bearertokenauth/o11y:
    filename: /var/run/o11y-token/access.token
exporters:
  otlp/o11y:
    endpoint: YOUR_APP_HOST:443
    auth:
      authenticator: bearertokenauth/o11y
    compression: none
  otlphttp/o11y:
    endpoint: https://YOUR_APP_ORIGIN/sinks/SINK_UUID
    auth:
      authenticator: bearertokenauth/o11y
    compression: none
service:
  extensions: [bearertokenauth/o11y]
```

Choose one exporter in each enabled logs/traces/metrics pipeline and configure its
bounded queue and retry policy. The public host must support HTTP/2 for gRPC and enforce TLS,
raw connection/header limits and header-read timeouts. Local generated-client tests
use HTTP/2 on loopback. The library does not implement TLS or provision identities.

All composed protocols share the configured concurrent-request bound (default 16),
message byte bound (default 1 MiB) and full request deadline (default 30 seconds).
After exact producer, current installation and enabled-signal checks, another shared gate
admits at most 16 normalized requests, 8 per installation and 4 per sink by default, before
body buffering or decoding. Custom concurrency bounds derive scope caps by successive
ceiling-halves; `IntakeLimits::with_scope_limits` validates explicit positive ordered caps.
Permits cover synchronous publication. Overflow is rejected immediately without a queue.
These are process-local concurrency bounds, not distributed quotas or fairness guarantees.
Fully buffered attempts also share input byte-rate buckets: 32 MiB/s global, 8 MiB/s per
installation and 4 MiB/s per sink, with matching bursts by default. Charging follows
current authority/body reception and precedes decode/publication. HTTP counts raw body
bytes; gRPC includes its five-byte frame. Malformed or retried input, failed publication
and cancellation keep the charge; failed/oversized reads are uncharged by this gate.
`IntakeLimits::with_byte_rate_limits` validates positive ordered policies and bursts large
enough for the framed message bound. Bounded registries never evict debt to reset quotas.
Pressure is retryable with no waiting; zero-byte HTTP requests cost no byte credit.
These are process-local input-attempt controls, not delivered bytes or billable usage.
See [operator configuration](../../docs/runtime.md#input-byte-rate-policy).
The gRPC middleware bounds the
complete unary body to the message limit plus its five framing bytes before tonic
decodes it. No gRPC request or response compression is enabled; HTTP accepts only
uncompressed protobuf. OTLP JSON is not implemented. Metrics routes require
`all_signals_router`; the existing logs-only and logs/traces router APIs do not
advertise or route metrics.

Publishers receive the exact `AuthenticatedSink` snapshot checked for the request;
never reload current routing to select destinations. Success must mean that all
records/spans/metric points have finished real publication. No partial success,
background task handoff or additional buffer is supplied. Failed or ambiguous publication does not
produce a success response. Retrying after an ambiguous commit may duplicate data.
HTTP retains original protobuf bytes in its request wrapper. The official tonic
decoder normalizes known protobuf fields and discards unknown fields; gRPC wrapper
bytes are the normalized message, not the original wire payload. Canonical stored
rows retain the supported typed OTLP values, not arbitrary unknown wire fields.

Permanent malformed/oversized requests, credential/resource denials and unsupported
compression are non-retryable. HTTP global overload returns 429; scoped pressure and
publication-unavailable return 503; deadlines return 504, all with Retry-After. gRPC overload/publication-unavailable returns
Unavailable; deadlines return DeadlineExceeded. Oversized bodies return
ResourceExhausted without RetryInfo, a permanent size failure. Resource denials use
opaque NotFound; invalid credentials use Unauthenticated. SDK error bodies and
credentials never appear in responses. Retry semantics follow the
[OTLP specification](https://opentelemetry.io/docs/specs/otlp/).

Tests use real generated tonic clients, signed producer JWTs and local OIDC/JWKS
servers through the public SDK verifier. They cover all three signals, HTTP compatibility,
checked revisions, one repository lookup, byte/concurrency/deadline bounds, denied
credentials, disabled compression, publication waiting and opaque error mapping.
Metrics tests also cover empty exports, malformed and oversized messages, all
official metric families, wrong-signal denial, publication/error behavior and
shared bounds. Intake does not aggregate, normalize or deduplicate metrics:
temporality, exemplars, descriptors and typed point values pass to the host
publisher in the official request wrapper. They qualify protocol/library behavior;
they do not claim deployed Spiral metrics or trace publication, stock Collector
integration, cloud deployment or throughput results.
