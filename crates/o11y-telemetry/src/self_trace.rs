//! A trace-only subscriber for explicitly authored application diagnostic spans.
use opentelemetry::{
    Context,
    trace::{FutureExt, TracerProvider},
};
use opentelemetry_sdk::trace::SdkTracerProvider;
use std::future::Future;
use tracing_subscriber::{Layer, layer::SubscriberExt};

/// Share the production layer with local request/Collector qualification.
pub fn subscriber(provider: &SdkTracerProvider) -> impl tracing::Subscriber + Send + Sync + use<> {
    tracing_subscriber::registry().with(
        tracing_opentelemetry::layer()
            .with_tracer(provider.tracer("o11y.intake"))
            .with_location(false)
            .with_threads(false)
            .with_filter(tracing_subscriber::filter::dynamic_filter_fn(
                |metadata, _| {
                    // Dynamic interest is essential: the same callsite can run inside trace intake.
                    metadata.is_span()
                        && metadata.target() == "o11y::self_trace"
                        && !Context::is_current_telemetry_suppressed()
                },
            )),
    )
}

/// Suppression applies on every poll, including all awaited downstream work.
pub async fn suppress<T>(future: impl Future<Output = T>) -> T {
    future
        .with_context(Context::current().with_telemetry_suppressed())
        .await
}
