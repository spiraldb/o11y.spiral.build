//! Explicit, bounded-cardinality application spans. No events or diagnostic log bridge.
use opentelemetry::{
    Context, global,
    trace::{FutureExt, TraceContextExt, Tracer},
};
use std::future::Future;

/// Run one stage with the current request as parent, ending even on cancellation.
pub async fn stage<T>(name: &'static str, future: impl Future<Output = T>) -> T {
    let context = Context::current();
    if context.is_telemetry_suppressed() || !context.has_active_span() {
        return future.await;
    }
    let span = global::tracer("o11y.intake").start_with_context(name, &context);
    let context = context.with_span(span);
    let result = future.with_context(context.clone()).await;
    context.span().end();
    result
}

/// Suppression applies on every poll, including all awaited downstream work.
pub async fn suppress<T>(future: impl Future<Output = T>) -> T {
    future
        .with_context(Context::current().with_telemetry_suppressed())
        .await
}
