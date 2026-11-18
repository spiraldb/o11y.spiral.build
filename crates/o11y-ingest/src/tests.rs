use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_SHA256, RsaKeyPair};
use axum::body::Bytes;
use axum::http::Request as HttpRequest;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use o11y_auth::InstallationPermit;
use o11y_model::{
    ClientId, ContractVersion, CurrentSink, DomainError, InstallationScope, OrgId,
    ProcessingRevision, SignalDestination, SinkLifecycle, SinkReference, SinkRevision,
    SinkSnapshot, TableId, WorkloadId,
};
use parking_lot::Mutex;
use serde_json::json;
use spiral::auth::AppTokenVerifier;
use tokio::sync::Notify;
use tower::ServiceExt as _;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

use super::*;

#[derive(Clone)]
struct Repository {
    snapshot: SinkSnapshot,
    reads: Arc<Mutex<usize>>,
}
impl SinkRepository for Repository {
    fn current(&self, _: SinkId) -> BoxFuture<'_, Result<CurrentSink, DomainError>> {
        *self.reads.lock() += 1;
        let snapshot = self.snapshot.clone();
        Box::pin(async move {
            Ok(CurrentSink {
                snapshot,
                lifecycle: SinkLifecycle::Active,
            })
        })
    }
    fn retained(&self, _: SinkReference) -> BoxFuture<'_, Result<SinkSnapshot, DomainError>> {
        Box::pin(async { panic!("intake must not reload a retained snapshot") })
    }
}
#[derive(Clone)]
struct Installation(Arc<Mutex<Result<InstallationPermit, AdmissionError>>>);
impl InstallationAdmission for Installation {
    fn current<'a>(
        &'a self,
        _: &'a SinkSnapshot,
    ) -> BoxFuture<'a, Result<InstallationPermit, AdmissionError>> {
        let result = self.0.lock().clone();
        Box::pin(async move { result })
    }
}
#[derive(Debug, PartialEq)]
struct PublishedRequest {
    signal: Signal,
    snapshot: SinkSnapshot,
    raw: Vec<u8>,
}

#[derive(Clone, Default)]
struct Publisher {
    captured: Arc<Mutex<Vec<PublishedRequest>>>,
    started: Arc<Notify>,
    release: Arc<Notify>,
    block: bool,
    error: Option<PublishError>,
}
impl LogsPublisher for Publisher {
    fn publish(
        &self,
        sink: AuthenticatedSink,
        logs: Logs,
    ) -> BoxFuture<'_, Result<(), PublishError>> {
        Box::pin(async move {
            self.captured.lock().push(PublishedRequest {
                signal: Signal::Logs,
                snapshot: sink.snapshot().clone(),
                raw: logs.raw().to_vec(),
            });
            self.started.notify_one();
            if self.block {
                self.release.notified().await;
            }
            self.error.map_or(Ok(()), Err)
        })
    }
}

impl TracesPublisher for Publisher {
    fn publish(
        &self,
        sink: AuthenticatedSink,
        traces: Traces,
    ) -> BoxFuture<'_, Result<(), PublishError>> {
        Box::pin(async move {
            use opentelemetry::trace::{Span, Tracer};
            let mut span =
                opentelemetry::global::tracer("test.downstream").start("test.trace_downstream");
            tokio::task::yield_now().await;
            assert!(opentelemetry::Context::is_current_telemetry_suppressed());
            span.end();
            self.captured.lock().push(PublishedRequest {
                signal: Signal::Traces,
                snapshot: sink.snapshot().clone(),
                raw: traces.raw().to_vec(),
            });
            self.started.notify_one();
            if self.block {
                self.release.notified().await;
            }
            self.error.map_or(Ok(()), Err)
        })
    }
}

struct Fixture {
    _server: MockServer,
    signer: RsaKeyPair,
    router: Router,
    token: String,
    snapshot: SinkSnapshot,
    repository: Repository,
    installation: Installation,
    publisher: Publisher,
}
impl Fixture {
    async fn new(publisher: Publisher, limits: IntakeLimits) -> Self {
        Self::with_traces(publisher, limits, false).await
    }
    async fn with_traces(publisher: Publisher, limits: IntakeLimits, traces: bool) -> Self {
        let server = MockServer::start().await;
        let rsa = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
        Mock::given(method("GET"))
            .and(path("/.well-known/openid-configuration"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "issuer": server.uri(), "jwks_uri": format!("{}/keys", server.uri())
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET")).and(path("/keys"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"keys":[{
                "kty":"RSA", "kid":"fixture", "alg":"RS256",
                "n":URL_SAFE_NO_PAD.encode(rsa.public_key().modulus().big_endian_without_leading_zero()),
                "e":URL_SAFE_NO_PAD.encode(rsa.public_key().exponent().big_endian_without_leading_zero())
            }]}))).mount(&server).await;
        let scope = InstallationScope {
            organization_id: OrgId::from("org_fixture"),
            installation_id: ClientId::from("inst_fixture"),
        };
        let mut snapshot = SinkSnapshot {
            version: ContractVersion::V1,
            reference: SinkReference {
                id: SinkId(Uuid::new_v4()),
                revision: SinkRevision(7u64.into()),
            },
            installation: scope.clone(),
            destinations: vec![SignalDestination {
                signal: Signal::Logs,
                table_id: TableId(Uuid::new_v4()),
                processing: ProcessingRevision {
                    schema: Uuid::new_v4(),
                    processor: Uuid::new_v4(),
                },
            }],
            allowed_producer_ids: vec![WorkloadId::from("work_fixture")],
        };
        if traces {
            let mut destination = snapshot.destinations[0].clone();
            destination.signal = Signal::Traces;
            destination.table_id = TableId(Uuid::new_v4());
            snapshot.destinations.push(destination);
        }
        let expires = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 300;
        let token = signed_token(&server, &rsa, &snapshot, expires);
        let repository = Repository {
            snapshot: snapshot.clone(),
            reads: Arc::default(),
        };
        let installation = Installation(Arc::new(Mutex::new(Ok(InstallationPermit {
            scope,
            approved: None,
            expires_at_unix_nanos: expires * 1_000_000_000,
        }))));
        let verifier = AppTokenVerifier::new(
            reqwest::Client::new(),
            "https://o11y.example",
            server.uri().parse().unwrap(),
        );
        let auth = ProducerAuthenticator::new(
            "https://o11y.example",
            verifier,
            repository.clone(),
            installation.clone(),
        )
        .unwrap();
        Self {
            _server: server,
            signer: rsa,
            router: if traces {
                signals_router(auth, publisher.clone(), publisher.clone(), limits)
            } else {
                router(auth, publisher.clone(), limits)
            },
            token,
            snapshot,
            repository,
            installation,
            publisher,
        }
    }
    fn request(&self, body: impl Into<Body>) -> HttpRequest<Body> {
        HttpRequest::post(format!("/sinks/{}/v1/logs", self.snapshot.reference.id))
            .header(header::CONTENT_TYPE, "application/x-protobuf")
            .header(header::AUTHORIZATION, format!("Bearer {}", self.token))
            .body(body.into())
            .unwrap()
    }
    async fn send(&self, request: HttpRequest<Body>) -> Response {
        self.router.clone().oneshot(request).await.unwrap()
    }
}
fn signed_token(
    server: &MockServer,
    rsa: &RsaKeyPair,
    snapshot: &SinkSnapshot,
    expires: u64,
) -> String {
    let claims = json!({"iss":server.uri(), "sub":"work_fixture", "client_id":"work_fixture",
        "org_id":snapshot.installation.organization_id.as_str(),
        "aud":"https://o11y.example", "exp": expires});
    let input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(json!({"alg":"RS256","kid":"fixture"}).to_string()),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    );
    let mut signature = vec![0; rsa.public_modulus_len()];
    rsa.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        input.as_bytes(),
        &mut signature,
    )
    .unwrap();
    format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature))
}
fn payload() -> &'static [u8] {
    include_bytes!("../../../fixtures/otel/logs.pb")
}
async fn status(response: Response, expected: StatusCode) -> Status {
    assert_eq!(response.status(), expected);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/x-protobuf"
    );
    let status = Status::decode(to_bytes(response.into_body(), 8192).await.unwrap()).unwrap();
    assert_ne!(status.code, Code::Ok as i32);
    status
}

#[tokio::test]
async fn success_waits_for_publication_and_preserves_checked_snapshot_and_wire_bytes() {
    let fixture = Fixture::new(
        Publisher {
            block: true,
            ..Default::default()
        },
        IntakeLimits::default(),
    )
    .await;
    let mut request = Box::pin(fixture.send(fixture.request(payload())));
    tokio::select! {
        _ = fixture.publisher.started.notified() => {},
        _ = &mut request => panic!("responded before publication completed"),
    }
    assert_eq!(*fixture.repository.reads.lock(), 1);
    assert_eq!(
        fixture.publisher.captured.lock()[0],
        PublishedRequest {
            signal: Signal::Logs,
            snapshot: fixture.snapshot.clone(),
            raw: payload().to_vec()
        }
    );
    fixture.publisher.release.notify_one();
    let response = request.await;
    assert_eq!(response.status(), StatusCode::OK);
    let result =
        ExportLogsServiceResponse::decode(to_bytes(response.into_body(), 8192).await.unwrap())
            .unwrap();
    assert!(result.partial_success.is_none());
}

#[tokio::test]
async fn malformed_oversized_media_and_compression_never_publish() {
    let fixture = Fixture::new(
        Publisher::default(),
        IntakeLimits::new(1024, 1, Duration::from_secs(10)).unwrap(),
    )
    .await;
    status(
        fixture.send(fixture.request(vec![0xff])).await,
        StatusCode::BAD_REQUEST,
    )
    .await;
    status(
        fixture.send(fixture.request(vec![0; 1025])).await,
        StatusCode::PAYLOAD_TOO_LARGE,
    )
    .await;
    for (name, value) in [
        (header::CONTENT_TYPE, "application/json"),
        (header::CONTENT_ENCODING, "gzip"),
    ] {
        let mut request = fixture.request(payload());
        request.headers_mut().insert(name, value.parse().unwrap());
        status(
            fixture.send(request).await,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        )
        .await;
    }
    assert!(fixture.publisher.captured.lock().is_empty());
    assert_eq!(*fixture.repository.reads.lock(), 2);
}

#[tokio::test]
async fn exact_sink_and_current_installation_denials_never_publish() {
    let fixture = Fixture::new(Publisher::default(), IntakeLimits::default()).await;
    let mut missing = fixture.request(payload());
    missing.headers_mut().remove(header::AUTHORIZATION);
    status(fixture.send(missing).await, StatusCode::UNAUTHORIZED).await;
    let mut wrong_sink = fixture.request(payload());
    *wrong_sink.uri_mut() = format!("/sinks/{}/v1/logs", Uuid::new_v4())
        .parse()
        .unwrap();
    status(fixture.send(wrong_sink).await, StatusCode::NOT_FOUND).await;
    *fixture.installation.0.lock() = Err(AdmissionError::NotFound);
    let response = status(
        fixture.send(fixture.request(payload())).await,
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_eq!(response.message, "resource not found or not authorized");
    *fixture.installation.0.lock() = Err(AdmissionError::Unavailable);
    status(
        fixture.send(fixture.request(payload())).await,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    assert!(fixture.publisher.captured.lock().is_empty());
}

#[tokio::test]
async fn concurrent_request_is_rejected_without_waiting_or_publishing() {
    let fixture = Fixture::new(
        Publisher {
            block: true,
            ..Default::default()
        },
        IntakeLimits::new(1024, 1, Duration::from_secs(10)).unwrap(),
    )
    .await;
    let mut first = Box::pin(fixture.send(fixture.request(payload())));
    tokio::select! {
        _ = fixture.publisher.started.notified() => {},
        _ = &mut first => panic!("responded before publication"),
    }
    let overloaded = fixture.send(fixture.request(payload())).await;
    assert_eq!(overloaded.headers()[header::RETRY_AFTER], "1");
    status(overloaded, StatusCode::TOO_MANY_REQUESTS).await;
    assert_eq!(fixture.publisher.captured.lock().len(), 1);
    fixture.publisher.release.notify_one();
    assert_eq!(first.await.status(), StatusCode::OK);
}

#[tokio::test]
async fn deadline_covers_body_read_and_publication_without_success() {
    let fixture = Fixture::new(
        Publisher::default(),
        IntakeLimits::new(1024, 1, Duration::from_millis(50)).unwrap(),
    )
    .await;
    let body = Body::from_stream(futures::stream::pending::<Result<Bytes, std::io::Error>>());
    status(
        fixture.send(fixture.request(body)).await,
        StatusCode::GATEWAY_TIMEOUT,
    )
    .await;
    assert!(fixture.publisher.captured.lock().is_empty());
    let fixture = Fixture::new(
        Publisher {
            block: true,
            ..Default::default()
        },
        IntakeLimits::new(1024, 1, Duration::from_secs(1)).unwrap(),
    )
    .await;
    status(
        fixture.send(fixture.request(payload())).await,
        StatusCode::GATEWAY_TIMEOUT,
    )
    .await;
    assert_eq!(fixture.publisher.captured.lock().len(), 1);
}

#[tokio::test]
async fn permanent_and_retryable_publication_failures_are_standard_protobuf_errors() {
    for (error, expected) in [
        (PublishError::Invalid, StatusCode::BAD_REQUEST),
        (PublishError::NotFound, StatusCode::NOT_FOUND),
        (PublishError::Unavailable, StatusCode::SERVICE_UNAVAILABLE),
        (PublishError::Ambiguous, StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let fixture = Fixture::new(
            Publisher {
                error: Some(error),
                ..Default::default()
            },
            IntakeLimits::default(),
        )
        .await;
        status(fixture.send(fixture.request(payload())).await, expected).await;
    }
}

#[test]
fn zero_or_unrepresentable_limits_are_rejected() {
    assert!(IntakeLimits::new(0, 1, Duration::from_secs(1)).is_err());
    assert!(IntakeLimits::new(1, 0, Duration::from_secs(1)).is_err());
    assert!(IntakeLimits::new(1, Semaphore::MAX_PERMITS + 1, Duration::from_secs(1)).is_err());
    assert!(IntakeLimits::new(1, 1, Duration::ZERO).is_err());
}

#[tokio::test]
async fn failed_body_stream_is_retryable_and_unsupported_methods_use_protobuf() {
    let fixture = Fixture::new(Publisher::default(), IntakeLimits::default()).await;
    let body = Body::from_stream(futures::stream::once(async {
        Err::<Bytes, _>(std::io::Error::other("test transport failure"))
    }));
    status(
        fixture.send(fixture.request(body)).await,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    let mut request = fixture.request(payload());
    *request.method_mut() = axum::http::Method::GET;
    status(fixture.send(request).await, StatusCode::METHOD_NOT_ALLOWED).await;
    assert!(fixture.publisher.captured.lock().is_empty());
}

#[path = "grpc_tests.rs"]
mod grpc_tests;

#[path = "metrics_tests.rs"]
mod metrics_tests;

#[path = "scope_tests.rs"]
mod scope_tests;

#[tokio::test]
async fn self_traces_propagate_logs_and_suppress_trace_intake_downstream() {
    use opentelemetry::{global, trace::TraceId};
    use opentelemetry_sdk::{
        error::OTelSdkResult,
        trace::{SdkTracerProvider, SpanData, SpanExporter},
    };
    #[derive(Debug, Clone, Default)]
    struct Capture(Arc<Mutex<Vec<SpanData>>>);
    impl SpanExporter for Capture {
        async fn export(&self, batch: Vec<SpanData>) -> OTelSdkResult {
            self.0.lock().extend(batch);
            Ok(())
        }
    }
    let capture = Capture::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(capture.clone())
        .build();
    global::set_tracer_provider(provider.clone());
    let fixture = Fixture::with_traces(Publisher::default(), IntakeLimits::default(), true).await;
    let parent = "00-01010101010101010101010101010101-0202020202020202-01";
    let trace_id = TraceId::from_hex("01010101010101010101010101010101").unwrap();
    let mut request = fixture.request(payload());
    request
        .headers_mut()
        .insert("traceparent", parent.parse().unwrap());
    assert_eq!(fixture.send(request).await.status(), StatusCode::OK);
    let spans = capture
        .0
        .lock()
        .iter()
        .filter(|span| span.span_context.trace_id() == trace_id)
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(spans.len(), 3);
    let root = spans
        .iter()
        .find(|span| span.name == "o11y.logs.request")
        .unwrap();
    assert_eq!(root.parent_span_id.to_string(), "0202020202020202");
    for span in &spans {
        assert!(span.events.is_empty());
        assert!(span.links.is_empty());
        if span.name != "o11y.logs.request" {
            assert_eq!(span.parent_span_id, root.span_context.span_id());
        }
    }
    assert!(
        spans
            .iter()
            .any(|span| span.name == "o11y.logs.authorization")
    );
    assert!(spans.iter().any(|span| span.name == "o11y.logs.admission"));
    let relevant = |span: &&SpanData| {
        span.span_context.trace_id() == trace_id || span.name == "test.trace_downstream"
    };
    let count = capture.0.lock().iter().filter(relevant).count();
    for _ in 0..3 {
        let request = HttpRequest::post(format!(
            "/sinks/{}/v1/traces",
            fixture.snapshot.reference.id
        ))
        .header(header::CONTENT_TYPE, "application/x-protobuf")
        .header(header::AUTHORIZATION, format!("Bearer {}", fixture.token))
        .header("traceparent", parent)
        .body(Body::from(
            include_bytes!("../../../fixtures/otel/traces.pb").as_slice(),
        ))
        .unwrap();
        assert_eq!(fixture.send(request).await.status(), StatusCode::OK);
    }
    let (_server, channel) = grpc_tests::serve(fixture.router.clone()).await;
    use o11y_telemetry::otlp::collector::trace::v1::{
        ExportTraceServiceRequest, trace_service_client::TraceServiceClient,
    };
    let mut request = grpc_tests::authorized(
        ExportTraceServiceRequest::decode(
            include_bytes!("../../../fixtures/otel/traces.pb").as_slice(),
        )
        .unwrap(),
        &fixture.snapshot.reference.id,
        &fixture.token,
    );
    request
        .metadata_mut()
        .insert("traceparent", parent.parse().unwrap());
    TraceServiceClient::new(channel)
        .export(request)
        .await
        .unwrap();
    assert_eq!(capture.0.lock().iter().filter(relevant).count(), count);
    assert!(!opentelemetry::Context::is_current_telemetry_suppressed());
    provider.shutdown().unwrap();

    // A full, failing exporter queue cannot wait on the logs request path.
    use opentelemetry::trace::{Span, Tracer};
    use opentelemetry_sdk::{
        error::OTelSdkError,
        trace::{BatchConfigBuilder, BatchSpanProcessor},
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    #[derive(Debug, Clone)]
    struct Unavailable {
        started: Arc<AtomicBool>,
        release: Arc<AtomicBool>,
    }
    impl SpanExporter for Unavailable {
        async fn export(&self, _: Vec<SpanData>) -> OTelSdkResult {
            assert!(opentelemetry::Context::is_current_telemetry_suppressed());
            self.started.store(true, Ordering::SeqCst);
            while !self.release.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(OTelSdkError::InternalFailure(
                "test receiver unavailable".into(),
            ))
        }
    }
    let exporter = Unavailable {
        started: Arc::default(),
        release: Arc::default(),
    };
    let processor = BatchSpanProcessor::builder(exporter.clone())
        .with_batch_config(
            BatchConfigBuilder::default()
                .with_max_queue_size(2048)
                .with_max_export_batch_size(1)
                .with_scheduled_delay(Duration::from_millis(1))
                .build(),
        )
        .build();
    let provider = SdkTracerProvider::builder()
        .with_span_processor(processor)
        .build();
    global::set_tracer_provider(provider.clone());
    let tracer = global::tracer("test.overflow");
    tracer.start("test.block_exporter").end();
    tokio::time::timeout(Duration::from_secs(1), async {
        while !exporter.started.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    for _ in 0..4096 {
        tracer.start("test.fill_queue").end();
    }
    let before = fixture.publisher.captured.lock().len();
    let response = tokio::time::timeout(
        Duration::from_secs(1),
        fixture.send(fixture.request(payload())),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(fixture.publisher.captured.lock().len(), before + 1);
    exporter.release.store(true, Ordering::SeqCst);
    provider.shutdown().unwrap();
}

#[path = "self_trace_collector_test.rs"]
mod self_trace_collector_test;
