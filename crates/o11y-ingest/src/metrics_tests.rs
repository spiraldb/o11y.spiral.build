use super::grpc_tests::{authorized, serve};
use super::*;
use o11y_telemetry::otlp::collector::metrics::v1::{
    ExportMetricsServiceRequest, ExportMetricsServiceResponse,
    metrics_service_client::MetricsServiceClient,
};

impl MetricsPublisher for Publisher {
    fn publish(
        &self,
        sink: AuthenticatedSink,
        metrics: Metrics,
    ) -> BoxFuture<'_, Result<(), PublishError>> {
        Box::pin(async move {
            self.captured.lock().push(PublishedRequest {
                signal: Signal::Metrics,
                snapshot: sink.snapshot().clone(),
                raw: metrics.raw().to_vec(),
            });
            self.started.notify_one();
            if self.block {
                self.release.notified().await;
            }
            self.error.map_or(Ok(()), Err)
        })
    }
}
async fn metrics_fixture(publisher: Publisher, limits: IntakeLimits, has_metrics: bool) -> Fixture {
    let mut fixture = Fixture::with_traces(publisher, limits, true).await;
    if has_metrics {
        let mut destination = fixture.snapshot.destinations[0].clone();
        destination.signal = Signal::Metrics;
        destination.table_id = TableId(Uuid::new_v4());
        fixture.snapshot.destinations.push(destination);
        fixture.repository.snapshot = fixture.snapshot.clone();
    }
    let auth = ProducerAuthenticator::new(
        "https://o11y.example",
        AppTokenVerifier::new(
            reqwest::Client::new(),
            "https://o11y.example",
            fixture._server.uri().parse().unwrap(),
        ),
        fixture.repository.clone(),
        fixture.installation.clone(),
    )
    .unwrap();
    fixture.router = all_signals_router(
        auth,
        fixture.publisher.clone(),
        fixture.publisher.clone(),
        fixture.publisher.clone(),
        limits,
    );
    fixture
}
fn metrics_payload() -> &'static [u8] {
    include_bytes!("../../../fixtures/otel/metrics.pb")
}
fn metrics_request(fixture: &Fixture, body: impl Into<Body>) -> HttpRequest<Body> {
    HttpRequest::post(format!(
        "/sinks/{}/v1/metrics",
        fixture.snapshot.reference.id
    ))
    .header(header::CONTENT_TYPE, "application/x-protobuf")
    .header(header::AUTHORIZATION, format!("Bearer {}", fixture.token))
    .body(body.into())
    .unwrap()
}

#[tokio::test]
async fn metrics_both_protocols_preserve_official_point_families_and_single_checked_revision() {
    let fixture = metrics_fixture(Publisher::default(), IntakeLimits::default(), true).await;
    let mut raw = metrics_payload().to_vec();
    raw.extend_from_slice(&[0xf8, 0x07, 0x01]);
    let response = fixture.send(metrics_request(&fixture, raw.clone())).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        ExportMetricsServiceResponse::decode(to_bytes(response.into_body(), 1024).await.unwrap())
            .unwrap()
            .partial_success
            .is_none()
    );
    let (_server, channel) = serve(fixture.router.clone()).await;
    let message = ExportMetricsServiceRequest::decode(metrics_payload()).unwrap();
    let response = MetricsServiceClient::new(channel)
        .export(authorized(
            message.clone(),
            &fixture.snapshot.reference.id,
            &fixture.token,
        ))
        .await
        .unwrap();
    assert!(response.into_inner().partial_success.is_none());
    let captures = fixture.publisher.captured.lock();
    assert_eq!(captures.len(), 2);
    assert!(
        captures.iter().all(
            |capture| capture.signal == Signal::Metrics && capture.snapshot == fixture.snapshot
        )
    );
    assert_eq!(captures[0].raw, raw);
    assert_eq!(
        ExportMetricsServiceRequest::decode(captures[1].raw.as_slice()).unwrap(),
        message
    );
    assert_eq!(*fixture.repository.reads.lock(), 2);
}

#[tokio::test]
async fn empty_metrics_still_authenticate_and_wait_for_publication() {
    let publisher = Publisher {
        block: true,
        ..Default::default()
    };
    let fixture = metrics_fixture(
        publisher.clone(),
        IntakeLimits::new(1024, 1, Duration::from_secs(5)).unwrap(),
        true,
    )
    .await;
    let (_server, channel) = serve(fixture.router.clone()).await;
    let request = authorized(
        ExportMetricsServiceRequest::default(),
        &fixture.snapshot.reference.id,
        &fixture.token,
    );
    let mut client = MetricsServiceClient::new(channel.clone());
    let pending = tokio::spawn(async move { client.export(request).await });
    publisher.started.notified().await;
    assert!(!pending.is_finished());
    let error = MetricsServiceClient::new(channel)
        .export(authorized(
            ExportMetricsServiceRequest::default(),
            &fixture.snapshot.reference.id,
            &fixture.token,
        ))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Code::Unavailable);
    assert_eq!(
        fixture.send(fixture.request(payload())).await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    publisher.release.notify_one();
    pending.await.unwrap().unwrap();
    assert_eq!(*fixture.repository.reads.lock(), 1);
    assert_eq!(publisher.captured.lock()[0].raw, Vec::<u8>::new());
    let mut pending = Box::pin(fixture.send(metrics_request(&fixture, Vec::new())));
    tokio::select! {_=publisher.started.notified()=>{},_=&mut pending=>panic!("HTTP acknowledged empty export before publisher completed")}
    publisher.release.notify_one();
    assert_eq!(pending.await.status(), StatusCode::OK);
    assert_eq!(publisher.captured.lock().len(), 2);
}

#[tokio::test]
async fn metrics_denials_never_publish_and_compatibility_routers_do_not_expose_metrics() {
    let fixture = metrics_fixture(Publisher::default(), IntakeLimits::default(), false).await;
    let response = fixture.send(metrics_request(&fixture, Vec::new())).await;
    status(response, StatusCode::NOT_FOUND).await;
    let (_server, channel) = serve(fixture.router.clone()).await;
    let mut client = MetricsServiceClient::new(channel);
    assert_eq!(
        client
            .export(authorized(
                ExportMetricsServiceRequest::default(),
                &fixture.snapshot.reference.id,
                &fixture.token
            ))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    assert_eq!(
        client
            .export(ExportMetricsServiceRequest::default())
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    assert_eq!(
        client
            .export(authorized(
                ExportMetricsServiceRequest::default(),
                &fixture.snapshot.reference.id,
                "invalid"
            ))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    assert!(fixture.publisher.captured.lock().is_empty());
    let fixture = metrics_fixture(Publisher::default(), IntakeLimits::default(), true).await;
    let wrong = HttpRequest::post(format!("/sinks/{}/v1/metrics", Uuid::new_v4()))
        .header(header::CONTENT_TYPE, "application/x-protobuf")
        .header(header::AUTHORIZATION, format!("Bearer {}", fixture.token))
        .body(Body::empty())
        .unwrap();
    status(fixture.send(wrong).await, StatusCode::NOT_FOUND).await;
    *fixture.installation.0.lock() = Err(AdmissionError::NotFound);
    let (_server, channel) = serve(fixture.router.clone()).await;
    assert_eq!(
        MetricsServiceClient::new(channel)
            .export(authorized(
                ExportMetricsServiceRequest::default(),
                &fixture.snapshot.reference.id,
                &fixture.token
            ))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );
    assert!(fixture.publisher.captured.lock().is_empty());
    for legacy in [
        Fixture::new(Publisher::default(), IntakeLimits::default()).await,
        Fixture::with_traces(Publisher::default(), IntakeLimits::default(), true).await,
    ] {
        assert_eq!(
            legacy
                .send(metrics_request(&legacy, Vec::new()))
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        let (_server, channel) = serve(legacy.router.clone()).await;
        assert!(
            MetricsServiceClient::new(channel)
                .export(authorized(
                    ExportMetricsServiceRequest::default(),
                    &legacy.snapshot.reference.id,
                    &legacy.token
                ))
                .await
                .is_err()
        );
        assert_eq!(*legacy.repository.reads.lock(), 0);
        assert!(legacy.publisher.captured.lock().is_empty());
    }
}

#[tokio::test]
async fn metrics_malformed_oversized_and_compressed_requests_never_publish() {
    let fixture = metrics_fixture(
        Publisher::default(),
        IntakeLimits::new(16, 2, Duration::from_secs(5)).unwrap(),
        true,
    )
    .await;
    status(
        fixture.send(metrics_request(&fixture, vec![0xff])).await,
        StatusCode::BAD_REQUEST,
    )
    .await;
    status(
        fixture
            .send(metrics_request(&fixture, metrics_payload()))
            .await,
        StatusCode::PAYLOAD_TOO_LARGE,
    )
    .await;
    let (_server, channel) = serve(fixture.router.clone()).await;
    let mut client = MetricsServiceClient::new(channel);
    assert_eq!(
        client
            .export(authorized(
                ExportMetricsServiceRequest::decode(metrics_payload()).unwrap(),
                &fixture.snapshot.reference.id,
                &fixture.token
            ))
            .await
            .unwrap_err()
            .code(),
        Code::ResourceExhausted
    );
    let mut compressed = authorized(
        ExportMetricsServiceRequest::default(),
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
    // Malformed wire cannot be emitted by a typed generated client. Exercise its actual server.
    let request =
        HttpRequest::post("/opentelemetry.proto.collector.metrics.v1.MetricsService/Export")
            .header(header::CONTENT_TYPE, "application/grpc")
            .header("x-o11y-sink-id", fixture.snapshot.reference.id.to_string())
            .header(header::AUTHORIZATION, format!("Bearer {}", fixture.token))
            .body(Body::from(vec![0, 0, 0, 0, 1, 0xff]))
            .unwrap();
    let response = fixture.send(request).await;
    let status = tonic::Status::from_header_map(response.headers()).unwrap();
    assert!(matches!(
        status.code(),
        Code::Internal | Code::InvalidArgument
    ));
    assert_eq!(*fixture.repository.reads.lock(), 5);
    assert!(fixture.publisher.captured.lock().is_empty());
}

#[tokio::test]
async fn metrics_publication_and_dependency_errors_have_protocol_retry_semantics() {
    for (failure, http_status, grpc_code) in [
        (
            PublishError::Invalid,
            StatusCode::BAD_REQUEST,
            Code::InvalidArgument,
        ),
        (
            PublishError::NotFound,
            StatusCode::NOT_FOUND,
            Code::NotFound,
        ),
        (
            PublishError::Unavailable,
            StatusCode::SERVICE_UNAVAILABLE,
            Code::Unavailable,
        ),
        (
            PublishError::Ambiguous,
            StatusCode::SERVICE_UNAVAILABLE,
            Code::Unavailable,
        ),
    ] {
        let fixture = metrics_fixture(
            Publisher {
                error: Some(failure),
                ..Default::default()
            },
            IntakeLimits::default(),
            true,
        )
        .await;
        status(
            fixture.send(metrics_request(&fixture, Vec::new())).await,
            http_status,
        )
        .await;
        let (_server, channel) = serve(fixture.router.clone()).await;
        let error = MetricsServiceClient::new(channel)
            .export(authorized(
                ExportMetricsServiceRequest::default(),
                &fixture.snapshot.reference.id,
                &fixture.token,
            ))
            .await
            .unwrap_err();
        assert_eq!(error.code(), grpc_code);
        assert!(!error.message().contains(&fixture.token));
    }
    let fixture = metrics_fixture(Publisher::default(), IntakeLimits::default(), true).await;
    *fixture.installation.0.lock() = Err(AdmissionError::Unavailable);
    status(
        fixture.send(metrics_request(&fixture, Vec::new())).await,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    let (_server, channel) = serve(fixture.router.clone()).await;
    assert_eq!(
        MetricsServiceClient::new(channel)
            .export(authorized(
                ExportMetricsServiceRequest::default(),
                &fixture.snapshot.reference.id,
                &fixture.token
            ))
            .await
            .unwrap_err()
            .code(),
        Code::Unavailable
    );
    assert!(fixture.publisher.captured.lock().is_empty());
}

#[tokio::test]
async fn metrics_deadline_never_acknowledges_a_blocked_publisher() {
    let fixture = metrics_fixture(
        Publisher {
            block: true,
            ..Default::default()
        },
        IntakeLimits::new(1024, 1, Duration::from_millis(150)).unwrap(),
        true,
    )
    .await;
    let (_server, channel) = serve(fixture.router.clone()).await;
    assert_eq!(
        MetricsServiceClient::new(channel)
            .export(authorized(
                ExportMetricsServiceRequest::default(),
                &fixture.snapshot.reference.id,
                &fixture.token
            ))
            .await
            .unwrap_err()
            .code(),
        Code::DeadlineExceeded
    );
    status(
        fixture.send(metrics_request(&fixture, Vec::new())).await,
        StatusCode::GATEWAY_TIMEOUT,
    )
    .await;
    assert_eq!(fixture.publisher.captured.lock().len(), 2);
}
