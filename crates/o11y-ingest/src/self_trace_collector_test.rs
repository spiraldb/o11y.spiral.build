//! Real stock Collector forwarding proof. The fixture publisher records acceptance only;
//! it does not qualify Spiral storage durability or delegated resource provisioning.
use super::*;
use opentelemetry::global;
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::trace::{BatchConfigBuilder, BatchSpanProcessor, SdkTracerProvider};
use std::process::Command;

struct Collector {
    name: String,
    config: std::path::PathBuf,
}
impl Drop for Collector {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "--force", &self.name])
            .output();
        let _ = std::fs::remove_file(&self.config);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires local Docker and stock Collector 0.165.0"]
async fn collector_loopback_has_no_second_generation() {
    let fixture = Fixture::with_traces(Publisher::default(), IntakeLimits::default(), true).await;
    let listener = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let router = fixture.router.clone();
    let server = super::grpc_tests::Server(tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    }));
    let name = format!("o11y-self-trace-{}", Uuid::new_v4());
    let config = std::env::temp_dir().join(format!("{name}.yaml"));
    std::fs::write(
        &config,
        format!(
            r#"receivers:
  otlp:
    protocols:
      http:
        endpoint: 0.0.0.0:4318
exporters:
  otlp_http/o11y:
    traces_endpoint: http://host.docker.internal:{port}/sinks/{}/v1/traces
    headers:
      Authorization: ${{env:O11Y_TEST_AUTH}}
    timeout: 1s
    compression: none
    sending_queue:
      queue_size: 16
    retry_on_failure:
      initial_interval: 100ms
      max_interval: 1s
      max_elapsed_time: 5s
service:
  telemetry:
    logs:
      level: warn
  pipelines:
    traces:
      receivers: [otlp]
      exporters: [otlp_http/o11y]
"#,
            fixture.snapshot.reference.id
        ),
    )
    .unwrap();
    let collector = Collector { name, config };
    let mount = format!(
        "{}:/etc/otelcol-contrib/config.yaml:ro",
        collector.config.display()
    );
    let output = Command::new("docker")
        .args([
            "run",
            "--detach",
            "--rm",
            "--name",
            &collector.name,
            "--publish",
            "127.0.0.1::4318",
            "--volume",
            &mount,
            "--env",
            "O11Y_TEST_AUTH",
            "otel/opentelemetry-collector-contrib:0.165.0",
        ])
        .env("O11Y_TEST_AUTH", format!("Bearer {}", fixture.token))
        .output()
        .unwrap();
    assert!(output.status.success(), "owned Collector must start");
    let output = Command::new("docker")
        .args(["port", &collector.name, "4318/tcp"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let address = String::from_utf8(output.stdout).unwrap().trim().to_owned();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if tokio::net::TcpStream::connect(&address).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_endpoint(format!("http://{address}/v1/traces"))
        .with_protocol(opentelemetry_otlp::Protocol::HttpBinary)
        .with_timeout(Duration::from_secs(1))
        .build()
        .unwrap();
    let processor = BatchSpanProcessor::builder(exporter)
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
        .build();
    global::set_tracer_provider(provider.clone());
    assert_eq!(
        fixture.send(fixture.request(payload())).await.status(),
        StatusCode::OK
    );
    let forwarded = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if fixture
                .publisher
                .captured
                .lock()
                .iter()
                .any(|request| request.signal == Signal::Traces)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    if forwarded.is_err() {
        let output = Command::new("docker")
            .args(["logs", &collector.name])
            .output()
            .unwrap();
        let diagnostics =
            String::from_utf8_lossy(&output.stderr).replace(&fixture.token, "[redacted]");
        panic!("Collector did not forward: {diagnostics}");
    }
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let captured = fixture.publisher.captured.lock();
    assert_eq!(
        captured
            .iter()
            .filter(|request| request.signal == Signal::Logs)
            .count(),
        1
    );
    let traces = captured
        .iter()
        .filter(|request| request.signal == Signal::Traces)
        .collect::<Vec<_>>();
    assert_eq!(
        traces.len(),
        1,
        "trace ingestion must not produce another export"
    );
    let traces = Traces::decode(traces[0].raw.clone()).unwrap();
    let names = traces
        .message()
        .resource_spans
        .iter()
        .flat_map(|resource| &resource.scope_spans)
        .flat_map(|scope| &scope.spans)
        .map(|span| span.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(names.len(), 3);
    assert!(names.contains(&"o11y.logs.request"));
    assert!(names.contains(&"o11y.logs.authorization"));
    assert!(names.contains(&"o11y.logs.admission"));
    drop(captured);
    provider.shutdown().unwrap();
    drop(collector);
    drop(server);
}
