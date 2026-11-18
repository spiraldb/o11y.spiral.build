//! Standard Tower request tracing with bounded fields and trace-intake suppression.
use axum::{Router, extract::Request, middleware::Next, response::Response};
use opentelemetry::{
    Context,
    propagation::{Extractor, TextMapPropagator},
};
use opentelemetry_sdk::propagation::TraceContextPropagator;
use std::time::Duration;
use tower_http::trace::TraceLayer;
use tracing::Span;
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

pub(super) fn trace_requests(router: Router) -> Router {
    router
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(make_span)
                .on_request(())
                .on_response(record_response)
                .on_body_chunk(())
                .on_eos(())
                .on_failure(()),
        )
        .layer(axum::middleware::from_fn(suppress_nonlogs))
}

fn is_logs(request: &Request) -> bool {
    let path = request.uri().path();
    path.ends_with("/v1/logs")
        || path == "/opentelemetry.proto.collector.logs.v1.LogsService/Export"
}

/// Wrap all downstream polls before the tracing layer can create spans.
async fn suppress_nonlogs(request: Request, next: Next) -> Response {
    if is_logs(&request) {
        next.run(request).await
    } else {
        o11y_telemetry::self_trace::suppress(next.run(request)).await
    }
}

fn make_span(request: &Request) -> Span {
    if !is_logs(request) {
        return Span::none();
    }
    let parent = TraceContextPropagator::new()
        .extract_with_context(&Context::new(), &Parent(request.headers()));
    let span = if request.uri().path().ends_with("/v1/logs") {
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
    span
}

fn record_response(response: &Response, _latency: Duration, span: &Span) {
    span.record(
        "http.response.status_code",
        i64::from(response.status().as_u16()),
    );
    if let Some(status) = response
        .headers()
        .get("grpc-status")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u8>().ok())
        .filter(|value| *value <= 16)
    {
        span.record("rpc.grpc.status_code", i64::from(status));
    }
}
