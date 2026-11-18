use super::*;
use o11y_telemetry::otlp::collector::logs::v1::{
    ExportLogsServiceRequest, logs_service_client::LogsServiceClient,
};
use o11y_telemetry::otlp::collector::trace::v1::{
    ExportTraceServiceRequest, ExportTraceServiceResponse, trace_service_client::TraceServiceClient,
};
use tonic::Request as GrpcRequest;
use tonic::transport::Channel;

pub(super) struct Server(pub(super) tokio::task::JoinHandle<()>);
impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}
pub(super) async fn serve(router: Router) -> (Server, Channel) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    use tracing::instrument::WithSubscriber as _;
    let dispatch = tracing::dispatcher::get_default(Clone::clone);
    let router = router.layer(axum::middleware::from_fn(
        move |request: axum::extract::Request, next: axum::middleware::Next| {
            next.run(request).with_subscriber(dispatch.clone())
        },
    ));
    let server = Server(tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    }));
    let channel = Channel::from_shared(endpoint)
        .unwrap()
        .connect()
        .await
        .unwrap();
    (server, channel)
}
pub(super) fn authorized<M>(message: M, sink: &SinkId, token: &str) -> GrpcRequest<M> {
    let mut request = GrpcRequest::new(message);
    request
        .metadata_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    request
        .metadata_mut()
        .insert("x-o11y-sink-id", sink.to_string().parse().unwrap());
    request
}
fn trace_payload() -> &'static [u8] {
    include_bytes!("../../../fixtures/otel/traces.pb")
}

#[tokio::test]
async fn generated_clients_publish_both_signals_and_http_traces_preserves_bytes() {
    let fixture = Fixture::with_traces(Publisher::default(), IntakeLimits::default(), true).await;
    let (_server, channel) = serve(fixture.router.clone()).await;
    let response = LogsServiceClient::new(channel.clone())
        .export(authorized(
            ExportLogsServiceRequest::decode(payload()).unwrap(),
            &fixture.snapshot.reference.id,
            &fixture.token,
        ))
        .await
        .unwrap();
    assert!(response.into_inner().partial_success.is_none());
    let response = TraceServiceClient::new(channel)
        .export(authorized(
            ExportTraceServiceRequest::decode(trace_payload()).unwrap(),
            &fixture.snapshot.reference.id,
            &fixture.token,
        ))
        .await
        .unwrap();
    assert!(response.into_inner().partial_success.is_none());
    let mut raw = trace_payload().to_vec();
    raw.extend_from_slice(&[0xf8, 0x07, 0x01]); // Unknown top-level field 127.
    let request = HttpRequest::post(format!(
        "/sinks/{}/v1/traces",
        fixture.snapshot.reference.id
    ))
    .header(header::CONTENT_TYPE, "application/x-protobuf")
    .header(header::AUTHORIZATION, format!("Bearer {}", fixture.token))
    .body(Body::from(raw.clone()))
    .unwrap();
    let response = fixture.send(request).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        ExportTraceServiceResponse::decode(to_bytes(response.into_body(), 1024).await.unwrap())
            .unwrap()
            .partial_success
            .is_none()
    );
    let captures = fixture.publisher.captured.lock();
    assert_eq!(captures.len(), 3);
    assert_eq!(
        captures[0].raw,
        ExportLogsServiceRequest::decode(payload())
            .unwrap()
            .encode_to_vec()
    );
    assert_eq!(
        captures[1].raw,
        ExportTraceServiceRequest::decode(trace_payload())
            .unwrap()
            .encode_to_vec()
    );
    assert_eq!(captures[2].raw, raw);
    assert!(
        captures
            .iter()
            .all(|capture| capture.snapshot == fixture.snapshot)
    );
    assert_eq!(*fixture.repository.reads.lock(), 3);
}

#[tokio::test]
async fn grpc_awaits_publication_and_shares_concurrency_with_http() {
    let publisher = Publisher {
        block: true,
        ..Default::default()
    };
    let fixture = Fixture::with_traces(
        publisher.clone(),
        IntakeLimits::new(1024 * 1024, 1, Duration::from_secs(5)).unwrap(),
        true,
    )
    .await;
    let (_server, channel) = serve(fixture.router.clone()).await;
    let request = authorized(
        ExportTraceServiceRequest::decode(trace_payload()).unwrap(),
        &fixture.snapshot.reference.id,
        &fixture.token,
    );
    let mut client = TraceServiceClient::new(channel.clone());
    let pending = tokio::spawn(async move { client.export(request).await });
    publisher.started.notified().await;
    assert!(!pending.is_finished());
    let error = LogsServiceClient::new(channel)
        .export(authorized(
            ExportLogsServiceRequest::default(),
            &fixture.snapshot.reference.id,
            &fixture.token,
        ))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Code::Unavailable); // Retryable OTLP overload, not permanent ResourceExhausted.
    let response = fixture.send(fixture.request(payload())).await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    publisher.release.notify_one();
    pending.await.unwrap().unwrap();
    assert_eq!(publisher.captured.lock().len(), 1);
}

#[tokio::test]
async fn grpc_authentication_and_publication_errors_are_opaque() {
    let fixture = Fixture::with_traces(Publisher::default(), IntakeLimits::default(), true).await;
    let (_server, channel) = serve(fixture.router.clone()).await;
    let mut client = TraceServiceClient::new(channel);
    for request in [
        GrpcRequest::new(ExportTraceServiceRequest::default()),
        authorized(
            ExportTraceServiceRequest::default(),
            &fixture.snapshot.reference.id,
            "invalid",
        ),
    ] {
        assert_eq!(
            client.export(request).await.unwrap_err().code(),
            Code::Unauthenticated
        );
    }
    let mut duplicate = authorized(
        ExportTraceServiceRequest::default(),
        &fixture.snapshot.reference.id,
        &fixture.token,
    );
    duplicate.metadata_mut().append(
        "authorization",
        format!("Bearer {}", fixture.token).parse().unwrap(),
    );
    assert_eq!(
        client.export(duplicate).await.unwrap_err().code(),
        Code::Unauthenticated
    );
    let mut compressed = authorized(
        ExportTraceServiceRequest::default(),
        &fixture.snapshot.reference.id,
        &fixture.token,
    );
    compressed
        .metadata_mut()
        .insert("grpc-encoding", "gzip".parse().unwrap());
    assert_eq!(
        client.export(compressed).await.unwrap_err().code(),
        Code::Unimplemented
    );
    // Unsupported tonic compression is rejected after verified pre-body admission.
    assert_eq!(*fixture.repository.reads.lock(), 1);
    *fixture.installation.0.lock() = Err(AdmissionError::NotFound);
    let error = client
        .export(authorized(
            ExportTraceServiceRequest::default(),
            &fixture.snapshot.reference.id,
            &fixture.token,
        ))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Code::NotFound);
    assert_eq!(error.message(), "resource not found or not authorized");
    assert!(fixture.publisher.captured.lock().is_empty());
    for (failure, code) in [
        (PublishError::Invalid, Code::InvalidArgument),
        (PublishError::NotFound, Code::NotFound),
        (PublishError::Unavailable, Code::Unavailable),
        (PublishError::Ambiguous, Code::Unavailable),
    ] {
        let fixture = Fixture::with_traces(
            Publisher {
                error: Some(failure),
                ..Default::default()
            },
            IntakeLimits::default(),
            true,
        )
        .await;
        let (_server, channel) = serve(fixture.router.clone()).await;
        let error = TraceServiceClient::new(channel)
            .export(authorized(
                ExportTraceServiceRequest::default(),
                &fixture.snapshot.reference.id,
                &fixture.token,
            ))
            .await
            .unwrap_err();
        assert_eq!(error.code(), code);
    }
}

#[tokio::test]
async fn grpc_bounds_reject_before_effects_and_deadline_is_retryable() {
    let fixture = Fixture::with_traces(
        Publisher::default(),
        IntakeLimits::new(16, 1, Duration::from_secs(5)).unwrap(),
        true,
    )
    .await;
    let (_server, channel) = serve(fixture.router.clone()).await;
    let error = TraceServiceClient::new(channel)
        .export(authorized(
            ExportTraceServiceRequest::decode(trace_payload()).unwrap(),
            &fixture.snapshot.reference.id,
            &fixture.token,
        ))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Code::ResourceExhausted);
    assert!(fixture.publisher.captured.lock().is_empty());
    assert_eq!(*fixture.repository.reads.lock(), 1);
    let fixture = Fixture::with_traces(
        Publisher {
            block: true,
            ..Default::default()
        },
        IntakeLimits::new(1024, 1, Duration::from_millis(100)).unwrap(),
        true,
    )
    .await;
    let (_server, channel) = serve(fixture.router.clone()).await;
    let error = TraceServiceClient::new(channel)
        .export(authorized(
            ExportTraceServiceRequest::default(),
            &fixture.snapshot.reference.id,
            &fixture.token,
        ))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Code::DeadlineExceeded);
}

#[tokio::test]
async fn grpc_signal_not_configured_is_concealed_without_publication() {
    let mut fixture =
        Fixture::with_traces(Publisher::default(), IntakeLimits::default(), true).await;
    let mut repository = fixture.repository.clone();
    repository
        .snapshot
        .destinations
        .retain(|destination| destination.signal == Signal::Logs);
    let auth = ProducerAuthenticator::new(
        "https://o11y.example",
        AppTokenVerifier::new(
            reqwest::Client::new(),
            "https://o11y.example",
            fixture._server.uri().parse().unwrap(),
        ),
        repository,
        fixture.installation.clone(),
    )
    .unwrap();
    fixture.router = signals_router(
        auth,
        fixture.publisher.clone(),
        fixture.publisher.clone(),
        IntakeLimits::default(),
    );
    let (_server, channel) = serve(fixture.router.clone()).await;
    let error = TraceServiceClient::new(channel.clone())
        .export(authorized(
            ExportTraceServiceRequest::default(),
            &fixture.snapshot.reference.id,
            &fixture.token,
        ))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Code::NotFound);
    assert!(fixture.publisher.captured.lock().is_empty());
    LogsServiceClient::new(channel)
        .export(authorized(
            ExportLogsServiceRequest::default(),
            &fixture.snapshot.reference.id,
            &fixture.token,
        ))
        .await
        .unwrap();
    assert_eq!(fixture.publisher.captured.lock().len(), 1);
}

#[tokio::test]
async fn grpc_body_transport_failure_and_slow_body_are_retryable_before_publication() {
    let fixture = Fixture::with_traces(
        Publisher::default(),
        IntakeLimits::new(1024, 1, Duration::from_millis(100)).unwrap(),
        true,
    )
    .await;
    let failed = Body::from_stream(futures::stream::once(async {
        Err::<Bytes, _>(std::io::Error::other("private transport details"))
    }));
    let pending = Body::from_stream(futures::stream::pending::<Result<Bytes, std::io::Error>>());
    for (body, expected) in [
        (failed, Code::Unavailable),
        (pending, Code::DeadlineExceeded),
    ] {
        let request =
            HttpRequest::post("/opentelemetry.proto.collector.trace.v1.TraceService/Export")
                .header(header::CONTENT_TYPE, "application/grpc")
                .header("x-o11y-sink-id", fixture.snapshot.reference.id.to_string())
                .header(header::AUTHORIZATION, format!("Bearer {}", fixture.token))
                .body(body)
                .unwrap();
        let response = fixture.send(request).await;
        let status = tonic::Status::from_header_map(response.headers()).unwrap();
        assert_eq!(status.code(), expected);
        assert!(!status.message().contains("private"));
    }
    assert_eq!(*fixture.repository.reads.lock(), 2);
    assert!(fixture.publisher.captured.lock().is_empty());
}

#[tokio::test]
async fn grpc_requires_one_canonical_sink_routing_header() {
    let fixture = Fixture::with_traces(Publisher::default(), IntakeLimits::default(), true).await;
    let (_server, channel) = serve(fixture.router.clone()).await;
    let mut client = LogsServiceClient::new(channel);
    for value in [
        None,
        Some("not-a-uuid"),
        Some("00000000000000000000000000000001"),
    ] {
        let mut request = authorized(
            ExportLogsServiceRequest::default(),
            &fixture.snapshot.reference.id,
            &fixture.token,
        );
        request.metadata_mut().remove("x-o11y-sink-id");
        if let Some(value) = value {
            request
                .metadata_mut()
                .insert("x-o11y-sink-id", value.parse().unwrap());
        }
        assert_eq!(
            client.export(request).await.unwrap_err().code(),
            Code::InvalidArgument
        );
    }
    let mut request = authorized(
        ExportLogsServiceRequest::default(),
        &fixture.snapshot.reference.id,
        &fixture.token,
    );
    request.metadata_mut().append(
        "x-o11y-sink-id",
        fixture.snapshot.reference.id.to_string().parse().unwrap(),
    );
    assert_eq!(
        client.export(request).await.unwrap_err().code(),
        Code::InvalidArgument
    );
    let error = client
        .export(authorized(
            ExportLogsServiceRequest::default(),
            &SinkId(Uuid::new_v4()),
            &fixture.token,
        ))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Code::NotFound);
    assert_eq!(error.message(), "resource not found or not authorized");
    assert!(fixture.publisher.captured.lock().is_empty());
}
