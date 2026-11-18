//! Standard request spans with trace-intake feedback suppression.
use axum::{Router, extract::Request, middleware::Next, response::Response};
use opentelemetry::propagation::TextMapPropagator as _;
use opentelemetry_http::HeaderExtractor;
use opentelemetry_sdk::propagation::TraceContextPropagator;
use tower_http::trace::TraceLayer;
use tracing::Span;
use tracing_opentelemetry::OpenTelemetrySpanExt as _;

fn logs(request: &Request) -> bool {
    request.uri().path().ends_with("/v1/logs")
        || request.uri().path() == "/opentelemetry.proto.collector.logs.v1.LogsService/Export"
}

pub(super) fn trace_requests(router: Router) -> Router {
    router
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(|request: &Request| {
                    if !logs(request) {
                        return Span::none();
                    }
                    let span = tracing::info_span!(target: "o11y::self_trace", "o11y.logs.request",
                otel.kind = "server", http.response.status_code = tracing::field::Empty);
                    let _ = span.set_parent(
                        TraceContextPropagator::new().extract(&HeaderExtractor(request.headers())),
                    );
                    span
                })
                .on_request(())
                .on_response(|response: &Response, _, span: &Span| {
                    span.record(
                        "http.response.status_code",
                        i64::from(response.status().as_u16()),
                    );
                })
                .on_failure(()),
        )
        .layer(axum::middleware::from_fn(
            |request: Request, next: Next| async {
                if logs(&request) {
                    next.run(request).await
                } else {
                    o11y_telemetry::self_trace::suppress(next.run(request)).await
                }
            },
        ))
}
