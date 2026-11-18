//! Opt-in OTLP traces; the caller drains requests before shutting down the provider.
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::{Resource, trace::SdkTracerProvider};
use std::time::Duration;

pub fn init() -> Result<Option<SdkTracerProvider>, &'static str> {
    let Some(endpoint) = std::env::var_os("O11Y_SELF_TRACE_ENDPOINT") else {
        return Ok(None);
    };
    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_endpoint(endpoint.to_str().ok_or("invalid self trace endpoint")?)
        .with_protocol(opentelemetry_otlp::Protocol::HttpBinary)
        .with_timeout(Duration::from_secs(1))
        .build()
        .map_err(|_| "could not initialize self tracing")?;
    let provider = SdkTracerProvider::builder()
        .with_sampler(opentelemetry_sdk::trace::Sampler::AlwaysOn)
        .with_batch_exporter(exporter)
        .with_resource(Resource::builder_empty().with_service_name("o11y").build())
        .build();
    tracing::subscriber::set_global_default(o11y_telemetry::self_trace::subscriber(&provider))
        .map_err(|_| "could not install self trace subscriber")?;
    Ok(Some(provider))
}
