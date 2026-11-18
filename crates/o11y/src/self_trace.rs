//! Opt-in OTLP diagnostics, isolated from request publication and diagnostic logs.
use opentelemetry::{KeyValue, global};
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::{
    Resource,
    error::OTelSdkResult,
    trace::{BatchConfigBuilder, BatchSpanProcessor, SdkTracerProvider, SpanData, SpanExporter},
};
use std::time::Duration;

/// Owns the provider until the host has drained incoming requests.
pub struct SelfTracing(SdkTracerProvider);
impl SelfTracing {
    /// A complete HTTP/protobuf endpoint, normally a loopback stock Collector receiver.
    /// Disabled unless explicitly configured. Workload credentials belong to the Collector.
    pub fn from_env() -> Result<Option<Self>, &'static str> {
        let endpoint = match std::env::var("O11Y_SELF_TRACE_ENDPOINT") {
            Ok(endpoint) => endpoint,
            Err(std::env::VarError::NotPresent) => return Ok(None),
            Err(_) => return Err("invalid self trace endpoint"),
        };
        let tracing = Self::new(&endpoint)?;
        global::set_tracer_provider(tracing.0.clone());
        Ok(Some(tracing))
    }
    fn new(endpoint: &str) -> Result<Self, &'static str> {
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
        let processor = BatchSpanProcessor::builder(Retry(exporter))
            .with_batch_config(
                BatchConfigBuilder::default()
                    .with_max_queue_size(2048)
                    .with_max_export_batch_size(128)
                    .with_scheduled_delay(Duration::from_secs(1))
                    .build(),
            )
            .build();
        let provider = SdkTracerProvider::builder()
            .with_span_processor(processor)
            .with_resource(
                Resource::builder_empty()
                    .with_attributes([
                        KeyValue::new("service.name", "o11y"),
                        KeyValue::new("service.version", env!("CARGO_PKG_VERSION")),
                    ])
                    .build(),
            )
            .build();
        Ok(Self(provider))
    }
}
impl Drop for SelfTracing {
    fn drop(&mut self) {
        // The SDK's blocking BSP runs on its own thread. This bounds the host's wait;
        // the final queued batch may be lost if the deadline expires.
        if self
            .0
            .shutdown_with_timeout(Duration::from_secs(3))
            .is_err()
        {
            eprintln!("self tracing shutdown incomplete");
        }
    }
}

/// One bounded retry on the dedicated BSP thread, never a request executor thread.
/// No server-supplied Retry-After can extend the bound. Collector forwarding owns
/// longer retry policy. An ambiguous export can duplicate diagnostic spans.
#[derive(Debug)]
struct Retry<E>(E);
impl<E: SpanExporter> SpanExporter for Retry<E> {
    async fn export(&self, batch: Vec<SpanData>) -> OTelSdkResult {
        o11y_telemetry::self_trace::suppress(async {
            let result = self.0.export(batch.clone()).await;
            if result.is_ok() {
                return result;
            }
            std::thread::sleep(Duration::from_millis(100));
            self.0.export(batch).await
        })
        .await
    }
    fn set_resource(&mut self, resource: &Resource) {
        self.0.set_resource(resource);
    }
    fn shutdown_with_timeout(&self, timeout: Duration) -> OTelSdkResult {
        self.0.shutdown_with_timeout(timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentelemetry::trace::{Span, Tracer, TracerProvider};
    use prost::Message;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn configured_exporter_retries_real_otlp_and_shutdown_is_bounded() {
        let receiver = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/traces"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&receiver)
            .await;
        let tracing = SelfTracing::new(&format!("{}/v1/traces", receiver.uri())).unwrap();
        tracing
            .0
            .tracer("test.production_exporter")
            .start("test.otlp_retry")
            .end();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if receiver.received_requests().await.unwrap().len() == 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let requests = receiver.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].body, requests[1].body);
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
        assert!(names.contains(&"test.otlp_retry"));
        // Retry/failure diagnostics and outbound client work must not become new spans.
        tokio::time::sleep(Duration::from_millis(2200)).await;
        assert_eq!(receiver.received_requests().await.unwrap().len(), 2);
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(503).set_delay(Duration::from_secs(5)))
            .with_priority(1)
            .mount(&receiver)
            .await;
        for _ in 0..4096 {
            tracing
                .0
                .tracer("test.production_exporter")
                .start("test.shutdown")
                .end();
        }
        let start = std::time::Instant::now();
        drop(tracing);
        assert!(start.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn endpoint_rejects_credentials_and_query_values() {
        for endpoint in [
            "file:///tmp/traces",
            "http://secret@localhost/v1/traces",
            "http://localhost/v1/traces?token=secret",
        ] {
            assert!(SelfTracing::new(endpoint).is_err());
        }
    }
}
