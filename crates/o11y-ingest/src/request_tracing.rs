//! Request contexts are established before intake authorization, body reads or publication.
use axum::{extract::Request, middleware::Next, response::Response};
use opentelemetry::{
    Context,
    propagation::{Extractor, TextMapPropagator},
};
use opentelemetry_sdk::propagation::TraceContextPropagator;
use tracing::Instrument as _;
use tracing_opentelemetry::OpenTelemetrySpanExt as _;

struct Parent<'a>(&'a axum::http::HeaderMap);
impl Extractor for Parent<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        // Do not accept baggage or arbitrary tracestate into this diagnostic pipeline.
        (key == "traceparent")
            .then(|| self.0.get(key)?.to_str().ok())
            .flatten()
    }
    fn keys(&self) -> Vec<&str> {
        vec!["traceparent"]
    }
}

pub(super) async fn request(request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let logs = path.ends_with("/v1/logs")
        || path == "/opentelemetry.proto.collector.logs.v1.LogsService/Export";
    if !logs {
        // Includes HTTP traces and gRPC TraceService.Export, even with a sampled parent.
        return o11y_telemetry::self_trace::suppress(next.run(request)).await;
    }
    let parent = TraceContextPropagator::new()
        .extract_with_context(&Context::new(), &Parent(request.headers()));
    let span = if path.ends_with("/v1/logs") {
        tracing::info_span!(target: "o11y::self_trace", "o11y.logs.request",
            otel.kind = "server", http.request.method = if request.method() == axum::http::Method::POST { "POST" } else { "_OTHER" },
            http.route = "/sinks/{sink_id}/v1/logs", http.response.status_code = tracing::field::Empty)
    } else {
        tracing::info_span!(target: "o11y::self_trace", "o11y.logs.request",
            otel.kind = "server", rpc.system = "grpc", rpc.method = "Export",
            rpc.service = "opentelemetry.proto.collector.logs.v1.LogsService",
            http.response.status_code = tracing::field::Empty, rpc.grpc.status_code = tracing::field::Empty)
    };
    let _ = span.set_parent(parent);
    let response = next.run(request).instrument(span.clone()).await;
    span.record("http.response.status_code", response.status().as_u16());
    if let Some(status) = response
        .headers()
        .get("grpc-status")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u8>().ok())
        .filter(|value| *value <= 16)
    {
        span.record("rpc.grpc.status_code", status);
    }
    response
}
