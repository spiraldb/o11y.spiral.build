//! Protocol tests use real signed producer JWTs and the public verifier, with explicit test
//! repository/current-installation/publisher adapters. They do not qualify live platform writes.
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::Poll;

use o11y_telemetry::otlp::collector::logs::v1::{
    ExportLogsServiceRequest, logs_service_client::LogsServiceClient,
};
use o11y_telemetry::otlp::collector::metrics::v1::{
    ExportMetricsServiceRequest, metrics_service_client::MetricsServiceClient,
};
use o11y_telemetry::otlp::collector::trace::v1::{
    ExportTraceServiceRequest, trace_service_client::TraceServiceClient,
};

use super::grpc_tests::{authorized, serve};
use super::*;

#[derive(Clone)]
struct MultiRepository(Vec<SinkSnapshot>);
impl SinkRepository for MultiRepository {
    fn current(&self, id: SinkId) -> BoxFuture<'_, Result<CurrentSink, DomainError>> {
        let snapshot = self
            .0
            .iter()
            .find(|snapshot| snapshot.reference.id == id)
            .cloned();
        Box::pin(async move {
            snapshot
                .map(|snapshot| CurrentSink {
                    snapshot,
                    lifecycle: SinkLifecycle::Active,
                })
                .ok_or(DomainError::NotFound)
        })
    }
    fn retained(&self, _: SinkReference) -> BoxFuture<'_, Result<SinkSnapshot, DomainError>> {
        Box::pin(async { panic!("scope admission must not reload a checked revision") })
    }
}
struct CurrentInstallation;
impl InstallationAdmission for CurrentInstallation {
    fn current<'a>(
        &'a self,
        snapshot: &'a SinkSnapshot,
    ) -> BoxFuture<'a, Result<InstallationPermit, AdmissionError>> {
        Box::pin(async move {
            Ok(InstallationPermit {
                scope: snapshot.installation.clone(),
                approved: None,
                expires_at_unix_nanos: (SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs()
                    + 300)
                    * 1_000_000_000,
            })
        })
    }
}
#[derive(Default)]
struct Hold {
    entered: Notify,
    release: Notify,
    exited: Notify,
    active: AtomicUsize,
}
struct Active(Arc<Hold>);
impl Drop for Active {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
        self.0.exited.notify_one();
    }
}
#[derive(Clone, Default)]
struct ControlledPublisher {
    captured: Arc<Mutex<Vec<PublishedRequest>>>,
    holds: Arc<Mutex<HashMap<Uuid, Arc<Hold>>>>,
    errors: Arc<Mutex<HashMap<Uuid, PublishError>>>,
}
impl ControlledPublisher {
    fn hold(&self, id: SinkId) -> Arc<Hold> {
        let hold = Arc::new(Hold::default());
        self.holds.lock().insert(id.0, hold.clone());
        hold
    }
    fn publish_signal(
        &self,
        sink: AuthenticatedSink,
        signal: Signal,
        raw: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), PublishError>> {
        Box::pin(async move {
            let id = sink.snapshot().reference.id.0;
            self.captured.lock().push(PublishedRequest {
                signal,
                snapshot: sink.snapshot().clone(),
                raw,
            });
            let hold = self.holds.lock().get(&id).cloned();
            if let Some(hold) = hold {
                hold.active.fetch_add(1, Ordering::SeqCst);
                let _active = Active(hold.clone());
                hold.entered.notify_one();
                hold.release.notified().await;
            }
            self.errors.lock().get(&id).copied().map_or(Ok(()), Err)
        })
    }
}
impl LogsPublisher for ControlledPublisher {
    fn publish(
        &self,
        sink: AuthenticatedSink,
        logs: Logs,
    ) -> BoxFuture<'_, Result<(), PublishError>> {
        self.publish_signal(sink, Signal::Logs, logs.raw().to_vec())
    }
}
impl TracesPublisher for ControlledPublisher {
    fn publish(
        &self,
        sink: AuthenticatedSink,
        traces: Traces,
    ) -> BoxFuture<'_, Result<(), PublishError>> {
        self.publish_signal(sink, Signal::Traces, traces.raw().to_vec())
    }
}
impl MetricsPublisher for ControlledPublisher {
    fn publish(
        &self,
        sink: AuthenticatedSink,
        metrics: Metrics,
    ) -> BoxFuture<'_, Result<(), PublishError>> {
        self.publish_signal(sink, Signal::Metrics, metrics.raw().to_vec())
    }
}
struct ScopedFixture {
    _issuer: Fixture,
    router: Router,
    snapshots: Vec<SinkSnapshot>,
    tokens: Vec<String>,
    publisher: ControlledPublisher,
}
impl ScopedFixture {
    async fn new(deadline: Duration) -> Self {
        let limits = IntakeLimits::new(1024 * 1024, 4, deadline)
            .unwrap()
            .with_scope_limits(2, Some(1))
            .unwrap();
        Self::with_limits(limits).await
    }
    async fn with_limits(limits: IntakeLimits) -> Self {
        let issuer = Fixture::with_traces(Publisher::default(), limits, true).await;
        let mut snapshots = Vec::new();
        for index in 0..4 {
            let mut snapshot = issuer.snapshot.clone();
            snapshot.reference.id = SinkId(Uuid::new_v4());
            if index == 3 {
                snapshot.installation.installation_id = ClientId::from("inst_other");
            }
            let mut metrics = snapshot.destinations[0].clone();
            metrics.signal = Signal::Metrics;
            metrics.table_id = TableId(Uuid::new_v4());
            snapshot.destinations.push(metrics);
            snapshots.push(snapshot);
        }
        let expires = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 300;
        let tokens = snapshots
            .iter()
            .map(|snapshot| signed_token(&issuer._server, &issuer.signer, snapshot, expires))
            .collect();
        let auth = ProducerAuthenticator::new(
            "https://o11y.example",
            AppTokenVerifier::new(
                reqwest::Client::new(),
                "https://o11y.example",
                issuer._server.uri().parse().unwrap(),
            ),
            MultiRepository(snapshots.clone()),
            CurrentInstallation,
        )
        .unwrap();
        let publisher = ControlledPublisher::default();
        let router = all_signals_router(
            auth,
            publisher.clone(),
            publisher.clone(),
            publisher.clone(),
            limits,
        );
        Self {
            _issuer: issuer,
            router,
            snapshots,
            tokens,
            publisher,
        }
    }
    fn request(&self, index: usize, signal: Signal, body: impl Into<Body>) -> HttpRequest<Body> {
        let signal = match signal {
            Signal::Logs => "logs",
            Signal::Traces => "traces",
            Signal::Metrics => "metrics",
            _ => unreachable!(),
        };
        HttpRequest::post(format!(
            "/sinks/{}/v1/{signal}",
            self.snapshots[index].reference.id
        ))
        .header(header::CONTENT_TYPE, "application/x-protobuf")
        .header(
            header::AUTHORIZATION,
            format!("Bearer {}", self.tokens[index]),
        )
        .body(body.into())
        .unwrap()
    }
    async fn send(&self, request: HttpRequest<Body>) -> Response {
        self.router.clone().oneshot(request).await.unwrap()
    }
}
fn poison() -> (Body, Arc<AtomicUsize>) {
    let polls = Arc::new(AtomicUsize::new(0));
    let captured = polls.clone();
    let body = Body::from_stream(futures::stream::poll_fn(move |_| {
        captured.fetch_add(1, Ordering::SeqCst);
        Poll::Ready(Some(Err::<Bytes, _>(std::io::Error::other(
            "body must not be polled",
        ))))
    }));
    (body, polls)
}

async fn entered(hold: &Hold) {
    timeout(Duration::from_secs(5), hold.entered.notified())
        .await
        .expect("verified request must enter the publisher");
}

#[test]
fn scope_defaults_allow_256_and_custom_caps_are_validated() {
    let defaults = IntakeLimits::default();
    assert_eq!(
        defaults.scope_limits,
        AdmissionLimits {
            global: 256,
            per_installation: 256,
            per_sink: Some(256)
        }
    );
    for n in 1..=9 {
        let limits = IntakeLimits::new(1, n, Duration::from_secs(1)).unwrap();
        assert_eq!(limits.scope_limits.per_installation, n.div_ceil(2));
        assert_eq!(
            limits.scope_limits.per_sink,
            Some(n.div_ceil(2).div_ceil(2))
        );
        if n >= 2 {
            assert!(limits.scope_limits.per_installation < n);
        }
    }
    for (installation, sink) in [(0, None), (257, None), (8, Some(0)), (8, Some(9))] {
        assert!(defaults.with_scope_limits(installation, sink).is_err());
    }
    assert_eq!(
        defaults
            .with_scope_limits(8, None)
            .unwrap()
            .scope_limits
            .per_sink,
        None
    );
}

#[tokio::test]
async fn default_intake_admits_256_requests_and_recovers_after_overflow() {
    let f = ScopedFixture::with_limits(IntakeLimits::default()).await;
    let sink = f.snapshots[0].reference.id.clone();
    let hold = f.publisher.hold(sink.clone());
    let mut requests = Vec::new();
    for _ in 0..256 {
        let request = f.request(0, Signal::Logs, payload());
        let router = f.router.clone();
        requests.push(tokio::spawn(async move {
            router.oneshot(request).await.unwrap()
        }));
        entered(&hold).await;
    }
    assert_eq!(hold.active.load(Ordering::SeqCst), 256);

    let (body, polls) = poison();
    let response = f.send(f.request(0, Signal::Logs, body)).await;
    assert_eq!(response.headers()[header::RETRY_AFTER], "1");
    status(response, StatusCode::TOO_MANY_REQUESTS).await;
    assert_eq!(polls.load(Ordering::SeqCst), 0);

    f.publisher.holds.lock().remove(&sink.0);
    hold.release.notify_waiters();
    for request in requests {
        assert_eq!(request.await.unwrap().status(), StatusCode::OK);
    }
    assert_eq!(hold.active.load(Ordering::SeqCst), 0);
    assert_eq!(
        f.send(f.request(0, Signal::Logs, payload())).await.status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn mixed_transports_and_signals_share_caps_without_reading_denied_bodies() {
    let f = ScopedFixture::new(Duration::from_secs(5)).await;
    let hold0 = f.publisher.hold(f.snapshots[0].reference.id.clone());
    let hold1 = f.publisher.hold(f.snapshots[1].reference.id.clone());
    let request = f.request(0, Signal::Logs, payload());
    let router = f.router.clone();
    let http = tokio::spawn(async move { router.oneshot(request).await.unwrap() });
    entered(&hold0).await;
    let (_server, channel) = serve(f.router.clone()).await;
    let denied = MetricsServiceClient::new(channel.clone())
        .export(authorized(
            ExportMetricsServiceRequest::default(),
            &f.snapshots[0].reference.id,
            &f.tokens[0],
        ))
        .await
        .unwrap_err();
    assert_eq!(denied.code(), Code::Unavailable);
    let (body, polls) = poison();
    let response = f.send(f.request(0, Signal::Traces, body)).await;
    assert_eq!(response.headers()[header::RETRY_AFTER], "1");
    let failure = status(response, StatusCode::SERVICE_UNAVAILABLE).await;
    assert_eq!(failure.code, Code::Unavailable as i32);
    assert_eq!(polls.load(Ordering::SeqCst), 0);
    let (body, polls) = poison();
    let response = f
        .send(
            HttpRequest::post("/opentelemetry.proto.collector.metrics.v1.MetricsService/Export")
                .header(header::CONTENT_TYPE, "application/grpc")
                .header("x-o11y-sink-id", f.snapshots[0].reference.id.to_string())
                .header(header::AUTHORIZATION, format!("Bearer {}", f.tokens[0]))
                .body(body)
                .unwrap(),
        )
        .await;
    assert_eq!(
        tonic::Status::from_header_map(response.headers())
            .unwrap()
            .code(),
        Code::Unavailable
    );
    assert_eq!(polls.load(Ordering::SeqCst), 0);
    let token = f.tokens[1].clone();
    let sink_id = f.snapshots[1].reference.id.clone();
    let mut client = TraceServiceClient::new(channel.clone());
    let grpc = tokio::spawn(async move {
        client
            .export(authorized(
                ExportTraceServiceRequest::default(),
                &sink_id,
                &token,
            ))
            .await
    });
    entered(&hold1).await;
    let (body, polls) = poison();
    let response = f.send(f.request(2, Signal::Metrics, body)).await;
    status(response, StatusCode::SERVICE_UNAVAILABLE).await;
    assert_eq!(polls.load(Ordering::SeqCst), 0);
    // Exact credentials are verified even when that installation is saturated.
    let (body, polls) = poison();
    let mut request = f.request(2, Signal::Logs, body);
    request
        .headers_mut()
        .insert(header::AUTHORIZATION, "Bearer invalid".parse().unwrap());
    status(f.send(request).await, StatusCode::UNAUTHORIZED).await;
    assert_eq!(polls.load(Ordering::SeqCst), 0);
    MetricsServiceClient::new(channel.clone())
        .export(authorized(
            ExportMetricsServiceRequest::default(),
            &f.snapshots[3].reference.id,
            &f.tokens[3],
        ))
        .await
        .unwrap();
    assert_eq!(
        f.send(f.request(3, Signal::Traces, Vec::new()))
            .await
            .status(),
        StatusCode::OK
    );
    assert!(!http.is_finished() && !grpc.is_finished());
    assert_eq!(f.publisher.captured.lock().len(), 4);
    hold0.release.notify_one();
    assert_eq!(http.await.unwrap().status(), StatusCode::OK);
    hold1.release.notify_one();
    grpc.await.unwrap().unwrap();
    f.publisher.holds.lock().clear();
    assert_eq!(
        f.send(f.request(0, Signal::Metrics, Vec::new()))
            .await
            .status(),
        StatusCode::OK
    );
    LogsServiceClient::new(channel)
        .export(authorized(
            ExportLogsServiceRequest::default(),
            &f.snapshots[1].reference.id,
            &f.tokens[1],
        ))
        .await
        .unwrap();
    assert_eq!(f.publisher.captured.lock().len(), 6);
    for capture in f.publisher.captured.lock().iter() {
        assert_eq!(
            capture.snapshot,
            *f.snapshots
                .iter()
                .find(|snapshot| snapshot.reference.id == capture.snapshot.reference.id)
                .unwrap()
        );
    }
}

#[tokio::test]
async fn scope_capacity_returns_after_decode_and_publication_errors() {
    let f = ScopedFixture::new(Duration::from_secs(5)).await;
    let (_server, channel) = serve(f.router.clone()).await;
    status(
        f.send(f.request(0, Signal::Logs, vec![0xff])).await,
        StatusCode::BAD_REQUEST,
    )
    .await;
    let (body, polls) = poison();
    status(
        f.send(f.request(0, Signal::Logs, body)).await,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    assert_eq!(polls.load(Ordering::SeqCst), 1);
    MetricsServiceClient::new(channel.clone())
        .export(authorized(
            ExportMetricsServiceRequest::default(),
            &f.snapshots[0].reference.id,
            &f.tokens[0],
        ))
        .await
        .unwrap();
    let (body, polls) = poison();
    let response = f
        .send(
            HttpRequest::post("/opentelemetry.proto.collector.logs.v1.LogsService/Export")
                .header(header::CONTENT_TYPE, "application/grpc")
                .header("x-o11y-sink-id", f.snapshots[0].reference.id.to_string())
                .header(header::AUTHORIZATION, format!("Bearer {}", f.tokens[0]))
                .body(body)
                .unwrap(),
        )
        .await;
    assert_eq!(
        tonic::Status::from_header_map(response.headers())
            .unwrap()
            .code(),
        Code::Unavailable
    );
    assert_eq!(polls.load(Ordering::SeqCst), 1);
    assert_eq!(
        f.send(f.request(0, Signal::Metrics, Vec::new()))
            .await
            .status(),
        StatusCode::OK
    );
    for error in [
        PublishError::Invalid,
        PublishError::Unavailable,
        PublishError::Ambiguous,
    ] {
        f.publisher
            .errors
            .lock()
            .insert(f.snapshots[0].reference.id.0, error);
        let expected = if error == PublishError::Invalid {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        };
        status(
            f.send(f.request(0, Signal::Logs, Vec::new())).await,
            expected,
        )
        .await;
        f.publisher.errors.lock().clear();
        MetricsServiceClient::new(channel.clone())
            .export(authorized(
                ExportMetricsServiceRequest::default(),
                &f.snapshots[0].reference.id,
                &f.tokens[0],
            ))
            .await
            .unwrap();
    }
    let response = f
        .send(
            HttpRequest::post("/opentelemetry.proto.collector.logs.v1.LogsService/Export")
                .header(header::CONTENT_TYPE, "application/grpc")
                .header("x-o11y-sink-id", f.snapshots[0].reference.id.to_string())
                .header(header::AUTHORIZATION, format!("Bearer {}", f.tokens[0]))
                .body(Body::from(vec![0, 0, 0, 0, 1, 0xff]))
                .unwrap(),
        )
        .await;
    assert!(matches!(
        tonic::Status::from_header_map(response.headers())
            .unwrap()
            .code(),
        Code::Internal | Code::InvalidArgument
    ));
    assert_eq!(
        f.send(f.request(0, Signal::Metrics, Vec::new()))
            .await
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn scope_capacity_returns_when_publication_times_out_or_http_future_is_cancelled() {
    let f = ScopedFixture::new(Duration::from_millis(250)).await;
    // Warm the real verifier before the short publication deadline.
    assert_eq!(
        f.send(f.request(0, Signal::Logs, Vec::new()))
            .await
            .status(),
        StatusCode::OK
    );
    let hold = f.publisher.hold(f.snapshots[0].reference.id.clone());
    status(
        f.send(f.request(0, Signal::Logs, Vec::new())).await,
        StatusCode::GATEWAY_TIMEOUT,
    )
    .await;
    assert_eq!(hold.active.load(Ordering::SeqCst), 0);
    f.publisher.holds.lock().clear();
    assert_eq!(
        f.send(f.request(0, Signal::Metrics, Vec::new()))
            .await
            .status(),
        StatusCode::OK
    );
    let hold = f.publisher.hold(f.snapshots[0].reference.id.clone());
    let request = f.request(0, Signal::Traces, Vec::new());
    let router = f.router.clone();
    let pending = tokio::spawn(async move { router.oneshot(request).await.unwrap() });
    entered(&hold).await;
    pending.abort();
    assert!(pending.await.unwrap_err().is_cancelled());
    assert_eq!(hold.active.load(Ordering::SeqCst), 0);
    f.publisher.holds.lock().clear();
    assert_eq!(
        f.send(f.request(0, Signal::Logs, Vec::new()))
            .await
            .status(),
        StatusCode::OK
    );
    let (_server, channel) = serve(f.router.clone()).await;
    let hold = f.publisher.hold(f.snapshots[0].reference.id.clone());
    let error = TraceServiceClient::new(channel)
        .export(authorized(
            ExportTraceServiceRequest::default(),
            &f.snapshots[0].reference.id,
            &f.tokens[0],
        ))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Code::DeadlineExceeded);
    assert_eq!(hold.active.load(Ordering::SeqCst), 0);
    f.publisher.holds.lock().clear();
    assert_eq!(
        f.send(f.request(0, Signal::Metrics, Vec::new()))
            .await
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn tonic_client_cancellation_stops_publication_before_releasing_scope() {
    let f = ScopedFixture::new(Duration::from_secs(5)).await;
    let (_server, channel) = serve(f.router.clone()).await;
    let hold = f.publisher.hold(f.snapshots[0].reference.id.clone());
    let token = f.tokens[0].clone();
    let sink_id = f.snapshots[0].reference.id.clone();
    let mut client = LogsServiceClient::new(channel.clone());
    let pending = tokio::spawn(async move {
        client
            .export(authorized(
                ExportLogsServiceRequest::default(),
                &sink_id,
                &token,
            ))
            .await
    });
    entered(&hold).await;
    pending.abort();
    assert!(pending.await.unwrap_err().is_cancelled());
    timeout(Duration::from_secs(1), hold.exited.notified())
        .await
        .expect("HTTP/2 cancellation must stop the server publication future");
    assert_eq!(hold.active.load(Ordering::SeqCst), 0);
    f.publisher.holds.lock().clear();
    MetricsServiceClient::new(channel)
        .export(authorized(
            ExportMetricsServiceRequest::default(),
            &f.snapshots[0].reference.id,
            &f.tokens[0],
        ))
        .await
        .unwrap();
}

fn byte_rate_limits(installation_bursts: u64) -> IntakeLimits {
    let bytes = ExportLogsServiceRequest::decode(payload())
        .unwrap()
        .encode_to_vec()
        .len();
    let burst = u64::try_from(bytes + 5).unwrap();
    IntakeLimits::new(bytes, 4, Duration::from_secs(5))
        .unwrap()
        .with_byte_rate_limits(ByteRateLimits {
            global: ByteRate {
                bytes_per_second: 1,
                burst_bytes: 4 * burst,
            },
            per_installation: ByteRate {
                bytes_per_second: 1,
                burst_bytes: installation_bursts * burst,
            },
            per_sink: Some(ByteRate {
                bytes_per_second: 1,
                burst_bytes: burst,
            }),
            max_installations: 4,
            max_sinks: 8,
        })
        .unwrap()
}

#[test]
fn byte_bursts_fit_complete_frames_and_operator_policies_are_validated() {
    let defaults = IntakeLimits::default();
    assert_eq!(
        defaults.byte_rate_limits.global.bytes_per_second,
        32 * 1024 * 1024
    );
    assert_eq!(
        defaults.byte_rate_limits.per_installation.bytes_per_second,
        8 * 1024 * 1024
    );
    assert_eq!(
        defaults.byte_rate_limits.per_sink.unwrap().bytes_per_second,
        4 * 1024 * 1024
    );
    assert!(IntakeLimits::new(usize::MAX, 1, Duration::from_secs(1)).is_err());
    let limits = IntakeLimits::new(128, 2, Duration::from_secs(1)).unwrap();
    let mut rate = limits.byte_rate_limits;
    rate.per_sink.as_mut().unwrap().burst_bytes = 132;
    assert!(limits.with_byte_rate_limits(rate).is_err());
    rate.per_sink.as_mut().unwrap().burst_bytes = 133;
    assert!(limits.with_byte_rate_limits(rate).is_ok());
}

#[tokio::test]
async fn wire_byte_rates_share_transports_signals_and_scopes_after_authorization() {
    let f = ScopedFixture::with_limits(byte_rate_limits(2)).await;
    let message = ExportLogsServiceRequest::decode(payload()).unwrap();
    let raw = message.encode_to_vec();
    let (_server, channel) = serve(f.router.clone()).await;
    // This exact framed request spends one complete sink burst, including its five-byte prefix.
    LogsServiceClient::new(channel.clone())
        .export(authorized(
            message.clone(),
            &f.snapshots[0].reference.id,
            &f.tokens[0],
        ))
        .await
        .unwrap();
    status(
        f.send(f.request(0, Signal::Logs, vec![0xff; raw.len()]))
            .await,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    for route in [
        "/opentelemetry.proto.collector.trace.v1.TraceService/Export",
        "/opentelemetry.proto.collector.metrics.v1.MetricsService/Export",
    ] {
        let mut frame = vec![0];
        frame.extend_from_slice(&u32::try_from(raw.len()).unwrap().to_be_bytes());
        frame.extend(vec![0xff; raw.len()]);
        let response = f
            .send(
                HttpRequest::post(route)
                    .header(header::CONTENT_TYPE, "application/grpc")
                    .header("x-o11y-sink-id", f.snapshots[0].reference.id.to_string())
                    .header(header::AUTHORIZATION, format!("Bearer {}", f.tokens[0]))
                    .body(Body::from(frame))
                    .unwrap(),
            )
            .await;
        assert_eq!(
            tonic::Status::from_header_map(response.headers())
                .unwrap()
                .code(),
            Code::Unavailable
        );
    }
    assert_eq!(
        f.publisher.captured.lock().len(),
        1,
        "rate refusal precedes decoding/publication"
    );
    // Another sink may spend the remaining installation burst; a third cannot bypass it.
    assert_eq!(
        f.send(f.request(1, Signal::Logs, raw.clone()))
            .await
            .status(),
        StatusCode::OK
    );
    let error = LogsServiceClient::new(channel)
        .export(authorized(
            message,
            &f.snapshots[2].reference.id,
            &f.tokens[2],
        ))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Code::Unavailable);
    assert_eq!(
        f.send(f.request(3, Signal::Logs, raw)).await.status(),
        StatusCode::OK
    );
    assert_eq!(f.publisher.captured.lock().len(), 3);
    let (body, polls) = poison();
    let mut denied = f.request(0, Signal::Logs, body);
    denied
        .headers_mut()
        .insert(header::AUTHORIZATION, "Bearer invalid".parse().unwrap());
    status(f.send(denied).await, StatusCode::UNAUTHORIZED).await;
    assert_eq!(polls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn failed_and_oversized_reads_do_not_spend_byte_credit() {
    let f = ScopedFixture::with_limits(byte_rate_limits(1)).await;
    let (body, polls) = poison();
    status(
        f.send(f.request(0, Signal::Logs, body)).await,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    assert_eq!(polls.load(Ordering::SeqCst), 1);
    let message = ExportLogsServiceRequest::decode(payload()).unwrap();
    let bytes = message.encode_to_vec().len();
    status(
        f.send(f.request(0, Signal::Logs, vec![0xff; bytes + 1]))
            .await,
        StatusCode::PAYLOAD_TOO_LARGE,
    )
    .await;
    let (_server, channel) = serve(f.router.clone()).await;
    LogsServiceClient::new(channel)
        .export(authorized(
            message,
            &f.snapshots[0].reference.id,
            &f.tokens[0],
        ))
        .await
        .unwrap();
    assert_eq!(f.publisher.captured.lock().len(), 1);
}

#[tokio::test]
async fn buffered_malformed_failed_and_canceled_attempts_do_not_refund_byte_credit() {
    for outcome in ["malformed", "publication_failed", "canceled"] {
        let f = ScopedFixture::with_limits(byte_rate_limits(1)).await;
        let message = ExportLogsServiceRequest::decode(payload()).unwrap();
        let raw = message.encode_to_vec();
        let expected_publications = match outcome {
            "malformed" => {
                status(
                    f.send(f.request(0, Signal::Logs, vec![0xff; raw.len()]))
                        .await,
                    StatusCode::BAD_REQUEST,
                )
                .await;
                0
            }
            "publication_failed" => {
                f.publisher
                    .errors
                    .lock()
                    .insert(f.snapshots[0].reference.id.0, PublishError::Unavailable);
                status(
                    f.send(f.request(0, Signal::Logs, raw)).await,
                    StatusCode::SERVICE_UNAVAILABLE,
                )
                .await;
                1
            }
            "canceled" => {
                let hold = f.publisher.hold(f.snapshots[0].reference.id.clone());
                let request = f.request(0, Signal::Logs, raw);
                let router = f.router.clone();
                let task = tokio::spawn(async move { router.oneshot(request).await.unwrap() });
                entered(&hold).await;
                task.abort();
                assert!(task.await.unwrap_err().is_cancelled());
                assert_eq!(hold.active.load(Ordering::SeqCst), 0);
                1
            }
            _ => unreachable!(),
        };
        let (_server, channel) = serve(f.router.clone()).await;
        let error = LogsServiceClient::new(channel)
            .export(authorized(
                message,
                &f.snapshots[0].reference.id,
                &f.tokens[0],
            ))
            .await
            .unwrap_err();
        assert_eq!(
            error.code(),
            Code::Unavailable,
            "spent credit survives {outcome}"
        );
        assert_eq!(f.publisher.captured.lock().len(), expected_publications);
    }
}
