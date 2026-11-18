//! Opt-in standard tracing spans through a bounded OTLP batch exporter.
use opentelemetry::KeyValue;
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::{
    Resource,
    trace::{BatchConfigBuilder, BatchSpanProcessor, SdkTracerProvider},
};
use std::time::Duration;

/// Install only the application trace layer; the caller shuts down after draining requests.
pub fn init() -> Result<Option<SdkTracerProvider>, &'static str> {
    let endpoint = match std::env::var("O11Y_SELF_TRACE_ENDPOINT") {
        Ok(endpoint) => endpoint,
        Err(std::env::VarError::NotPresent) => return Ok(None),
        Err(_) => return Err("invalid self trace endpoint"),
    };
    install(&endpoint).map(Some)
}

fn install(endpoint: &str) -> Result<SdkTracerProvider, &'static str> {
    let provider = provider(endpoint)?;
    tracing::subscriber::set_global_default(o11y_telemetry::self_trace::subscriber(&provider))
        .map_err(|_| "could not install self trace subscriber")?;
    Ok(provider)
}

fn provider(endpoint: &str) -> Result<SdkTracerProvider, &'static str> {
    let url = url::Url::parse(endpoint).map_err(|_| "invalid self trace endpoint")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.path().ends_with("/v1/traces")
    {
        return Err("invalid self trace endpoint");
    }
    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_protocol(opentelemetry_otlp::Protocol::HttpBinary)
        .with_endpoint(endpoint)
        .with_timeout(Duration::from_secs(1))
        .build()
        .map_err(|_| "could not initialize self tracing")?;
    let processor = BatchSpanProcessor::builder(exporter)
        .with_batch_config(
            BatchConfigBuilder::default()
                .with_max_queue_size(2048)
                .with_max_export_batch_size(128)
                .with_scheduled_delay(Duration::from_secs(1))
                .build(),
        )
        .build();
    Ok(SdkTracerProvider::builder()
        .with_span_processor(processor)
        .with_resource(
            Resource::builder_empty()
                .with_attributes([
                    KeyValue::new("service.name", "o11y"),
                    KeyValue::new("service.version", env!("CARGO_PKG_VERSION")),
                ])
                .build(),
        )
        .build())
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn configured_exporter_sends_real_otlp_without_feedback_and_shutdown_is_bounded() {
        // Exercise the actual global subscriber on the BSP thread without racing other tests.
        if std::env::var_os("O11Y_SELF_TRACE_ISOLATED_TEST").is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "self_trace::tests::configured_exporter_sends_real_otlp_without_feedback_and_shutdown_is_bounded", "--nocapture"])
                .env("O11Y_SELF_TRACE_ISOLATED_TEST", "1").status().unwrap();
            assert!(status.success());
            return;
        }
        let receiver = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/traces"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&receiver)
            .await;
        let provider = install(&format!("{}/v1/traces", receiver.uri())).unwrap();
        {
            let _span = tracing::info_span!(target: "o11y::self_trace", "test.otlp_export");
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if receiver.received_requests().await.unwrap().len() == 1 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let requests = receiver.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].headers["content-type"],
            "application/x-protobuf"
        );
        assert!(!requests[0].headers.contains_key("content-encoding"));
        let batch = o11y_telemetry::otlp::collector::trace::v1::ExportTraceServiceRequest::decode(
            requests[0].body.as_slice(),
        )
        .unwrap();
        let names = batch
            .resource_spans
            .iter()
            .flat_map(|resource| &resource.scope_spans)
            .flat_map(|scope| &scope.spans)
            .map(|span| span.name.as_str())
            .collect::<Vec<_>>();
        assert!(names.contains(&"test.otlp_export"));
        // Failure diagnostics and outbound client work must not become new spans.
        tokio::time::sleep(Duration::from_millis(2200)).await;
        assert_eq!(receiver.received_requests().await.unwrap().len(), 1);
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(503).set_delay(Duration::from_secs(5)))
            .with_priority(1)
            .mount(&receiver)
            .await;
        for _ in 0..4096 {
            let _span = tracing::info_span!(target: "o11y::self_trace", "test.shutdown");
        }
        let start = std::time::Instant::now();
        let _ = provider.shutdown_with_timeout(Duration::from_secs(3));
        assert!(start.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn endpoint_rejects_credentials_and_query_values() {
        for endpoint in [
            "file:///tmp/traces",
            "http://secret@localhost/v1/traces",
            "http://localhost/v1/traces?token=secret",
        ] {
            assert!(provider(endpoint).is_err());
        }
    }
}
