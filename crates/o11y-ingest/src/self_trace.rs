//! Request contexts are established before intake authorization, body reads or publication.
use axum::{extract::Request, middleware::Next, response::Response};
use opentelemetry::{
    Context, KeyValue, global,
    propagation::{Extractor, TextMapPropagator},
    trace::{FutureExt, SpanKind, TraceContextExt, Tracer},
};
use opentelemetry_sdk::propagation::TraceContextPropagator;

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
    let attributes = if path.ends_with("/v1/logs") {
        vec![
            KeyValue::new(
                "http.request.method",
                if request.method() == axum::http::Method::POST {
                    "POST"
                } else {
                    "_OTHER"
                },
            ),
            KeyValue::new("http.route", "/sinks/{sink_id}/v1/logs"),
        ]
    } else {
        vec![
            KeyValue::new("rpc.system", "grpc"),
            KeyValue::new("rpc.method", "Export"),
            KeyValue::new(
                "rpc.service",
                "opentelemetry.proto.collector.logs.v1.LogsService",
            ),
        ]
    };
    let span = global::tracer("o11y.intake")
        .span_builder("o11y.logs.request")
        .with_kind(SpanKind::Server)
        .with_attributes(attributes)
        .start_with_context(&global::tracer("o11y.intake"), &parent);
    let context = parent.with_span(span);
    let response = next.run(request).with_context(context.clone()).await;
    context.span().set_attribute(KeyValue::new(
        "http.response.status_code",
        i64::from(response.status().as_u16()),
    ));
    if let Some(status) = response
        .headers()
        .get("grpc-status")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u8>().ok())
        .filter(|value| *value <= 16)
    {
        context
            .span()
            .set_attribute(KeyValue::new("rpc.grpc.status_code", i64::from(status)));
    }
    context.span().end();
    response
}
