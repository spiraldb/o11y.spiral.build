//! Bounded OTLP/HTTP and gRPC logs/traces/metrics intake. Success follows synchronous publication, never a queue handoff.

use std::error::Error as _;
use std::sync::Arc;
use std::time::Duration;
use tracing::Instrument as _;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use futures::future::BoxFuture;
use http_body_util::LengthLimitError;
use o11y_admission::{
    AdmissionGate, AdmissionKey, AdmissionLimits, ByteRate, ByteRateGate, ByteRateLimits,
};
use o11y_auth::{AdmissionError, AuthenticatedSink, InstallationAdmission, ProducerAuthenticator};
use o11y_model::{Signal, SinkId, SinkRepository};
use o11y_telemetry::otlp::collector::logs::v1::ExportLogsServiceResponse;
use o11y_telemetry::otlp::collector::metrics::v1::ExportMetricsServiceResponse;
use o11y_telemetry::otlp::collector::trace::v1::ExportTraceServiceResponse;
use o11y_telemetry::{Logs, Metrics, Traces};
use prost::Message;
use tokio::sync::Semaphore;
use tokio::time::timeout;
use tonic::Code;
use tonic_types::pb::Status;
use uuid::Uuid;

mod grpc;
mod request_tracing;

/// Publication failure without credential-bearing platform error text.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum PublishError {
    #[error("invalid telemetry")]
    Invalid,
    #[error("resource not found or not authorized")]
    NotFound,
    #[error("publication temporarily unavailable")]
    Unavailable,
    #[error("publication outcome is unknown")]
    Ambiguous,
}

/// A host supplies the durable acceptance boundary for the checked sink. Success means
/// synchronous Catalog publication or durable acceptance into the configured logs buffer.
/// Keep the checked snapshot and original bytes together. Cancellation or a failed response
/// may leave an ambiguous outcome, and a retry can duplicate accepted records.
pub trait LogsPublisher: Send + Sync + 'static {
    fn publish(
        &self,
        sink: AuthenticatedSink,
        logs: Logs,
    ) -> BoxFuture<'_, Result<(), PublishError>>;
}

/// Return success after synchronous trace publication for the checked revision.
/// HTTP wrappers retain received bytes; official tonic decoding normalizes gRPC requests
/// to known protobuf fields. Neither transport grants query or configuration authority.
pub trait TracesPublisher: Send + Sync + 'static {
    fn publish(
        &self,
        sink: AuthenticatedSink,
        traces: Traces,
    ) -> BoxFuture<'_, Result<(), PublishError>>;
}

/// Return success after synchronous metric publication for the checked revision.
/// Point families, temporality, exemplars and typed values remain official OTLP data; intake
/// supplies no aggregation, normalization or deduplication. HTTP retains received bytes while
/// official tonic decoding normalizes known protobuf fields.
pub trait MetricsPublisher: Send + Sync + 'static {
    fn publish(
        &self,
        sink: AuthenticatedSink,
        metrics: Metrics,
    ) -> BoxFuture<'_, Result<(), PublishError>>;
}
struct DisabledMetrics;
impl MetricsPublisher for DisabledMetrics {
    fn publish(&self, _: AuthenticatedSink, _: Metrics) -> BoxFuture<'_, Result<(), PublishError>> {
        Box::pin(async { Err(PublishError::NotFound) })
    }
}

struct DisabledTraces;
impl TracesPublisher for DisabledTraces {
    fn publish(&self, _: AuthenticatedSink, _: Traces) -> BoxFuture<'_, Result<(), PublishError>> {
        Box::pin(async { Err(PublishError::NotFound) })
    }
}

/// Per-router process-local bounds. Front-door and verified scope pressure never waits.
#[derive(Clone, Copy, Debug)]
pub struct IntakeLimits {
    max_body_bytes: usize,
    max_concurrent_requests: usize,
    request_timeout: Duration,
    scope_limits: AdmissionLimits,
    byte_rate_limits: ByteRateLimits,
}

#[derive(Clone, Copy, Debug, thiserror::Error)]
#[error("invalid intake concurrency, body, deadline or byte-rate policy")]
pub struct InvalidLimits;

impl IntakeLimits {
    /// Set request bounds with default post-auth scope and byte-rate policies. Bursts grow
    /// when needed to accommodate the chosen maximum message plus gRPC framing.
    pub fn new(
        max_body_bytes: usize,
        max_concurrent_requests: usize,
        request_timeout: Duration,
    ) -> Result<Self, InvalidLimits> {
        if max_body_bytes == 0
            || max_concurrent_requests == 0
            || max_concurrent_requests > Semaphore::MAX_PERMITS
            || request_timeout.is_zero()
        {
            return Err(InvalidLimits);
        }
        let minimum_burst = u64::try_from(max_body_bytes.checked_add(5).ok_or(InvalidLimits)?)
            .map_err(|_| InvalidLimits)?;
        let rate = |bytes: u64| ByteRate {
            bytes_per_second: bytes,
            burst_bytes: bytes.max(minimum_burst),
        };
        Ok(Self {
            max_body_bytes,
            max_concurrent_requests,
            request_timeout,
            scope_limits: AdmissionLimits {
                global: max_concurrent_requests,
                per_installation: max_concurrent_requests.div_ceil(2),
                per_sink: Some(max_concurrent_requests.div_ceil(2).div_ceil(2)),
            },
            byte_rate_limits: ByteRateLimits {
                global: rate(32 * 1024 * 1024),
                per_installation: rate(8 * 1024 * 1024),
                per_sink: Some(rate(4 * 1024 * 1024)),
                max_installations: 1024,
                max_sinks: 4096,
            },
        })
    }

    /// Override process-local post-auth scope caps. A missing sink cap disables that dimension.
    /// Caps must be positive and ordered per-sink <= per-installation <= global.
    pub fn with_scope_limits(
        mut self,
        per_installation: usize,
        per_sink: Option<usize>,
    ) -> Result<Self, InvalidLimits> {
        let limits = AdmissionLimits {
            global: self.max_concurrent_requests,
            per_installation,
            per_sink,
        };
        AdmissionGate::new(limits).map_err(|_| InvalidLimits)?;
        self.scope_limits = limits;
        Ok(self)
    }

    /// Override shared post-auth input byte rates. Each burst must accommodate one maximum
    /// uncompressed message plus the five-byte gRPC frame. Fully buffered attempts consume
    /// capacity even if decoding, publication or the request subsequently fails or is canceled.
    pub fn with_byte_rate_limits(mut self, limits: ByteRateLimits) -> Result<Self, InvalidLimits> {
        let minimum_burst = u64::try_from(self.max_body_bytes.checked_add(5).ok_or(InvalidLimits)?)
            .map_err(|_| InvalidLimits)?;
        if limits.global.burst_bytes < minimum_burst
            || limits.per_installation.burst_bytes < minimum_burst
            || limits
                .per_sink
                .is_some_and(|rate| rate.burst_bytes < minimum_burst)
        {
            return Err(InvalidLimits);
        }
        ByteRateGate::new(limits).map_err(|_| InvalidLimits)?;
        self.byte_rate_limits = limits;
        Ok(self)
    }
}
impl Default for IntakeLimits {
    fn default() -> Self {
        Self::new(1024 * 1024, 256, Duration::from_secs(30))
            .and_then(|limits| limits.with_scope_limits(256, Some(256)))
            .expect("static intake limits")
    }
}

struct Intake<R, I, P, T, M> {
    authenticator: ProducerAuthenticator<R, I>,
    publisher: P,
    traces: T,
    metrics: M,
    limits: IntakeLimits,
    permits: Semaphore,
    admission: AdmissionGate,
    byte_rate: ByteRateGate,
}

type IntakeState<R, I, P, T, M> = State<Arc<Intake<R, I, P, T, M>>>;

/// Compose only the logs OTLP route. No unauthenticated or no-op publisher is supplied.
/// The host must separately bound connections/headers and configure TLS at its public origin.
pub fn router<R, I, P>(
    authenticator: ProducerAuthenticator<R, I>,
    publisher: P,
    limits: IntakeLimits,
) -> Router
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
{
    http_router(
        Arc::new(Intake {
            authenticator,
            publisher,
            traces: DisabledTraces,
            metrics: DisabledMetrics,
            limits,
            permits: Semaphore::new(limits.max_concurrent_requests),
            admission: AdmissionGate::new(limits.scope_limits).expect("validated intake limits"),
            byte_rate: ByteRateGate::new(limits.byte_rate_limits)
                .expect("validated input byte rates"),
        }),
        Signals::Logs,
    )
}

/// Compose HTTP logs/traces and the standard generated gRPC LogsService/TraceService.
/// Both protocols share concurrency, byte and full-request deadline bounds. gRPC routing
/// comes from canonical UUID `x-o11y-sink-id` metadata; the token names the application.
/// The host owns HTTP/2 support, connection/header limits and TLS at its public origin.
pub fn signals_router<R, I, P, T>(
    authenticator: ProducerAuthenticator<R, I>,
    publisher: P,
    traces: T,
    limits: IntakeLimits,
) -> Router
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
    T: TracesPublisher,
{
    let state = Arc::new(Intake {
        authenticator,
        publisher,
        traces,
        metrics: DisabledMetrics,
        limits,
        permits: Semaphore::new(limits.max_concurrent_requests),
        admission: AdmissionGate::new(limits.scope_limits).expect("validated intake limits"),
        byte_rate: ByteRateGate::new(limits.byte_rate_limits).expect("validated input byte rates"),
    });
    http_router(state.clone(), Signals::LogsTraces).merge(grpc::router(state, false))
}

/// Compose HTTP and official gRPC logs, traces and metrics with one shared set of bounds.
/// Existing [`signals_router`] remains logs/traces only. All enabled requests use a single
/// checked sink revision and require synchronous publication before success; metrics are not
/// aggregated, normalized or deduplicated by intake. The host owns HTTP/2, TLS and headers.
pub fn all_signals_router<R, I, P, T, M>(
    authenticator: ProducerAuthenticator<R, I>,
    publisher: P,
    traces: T,
    metrics: M,
    limits: IntakeLimits,
) -> Router
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
    T: TracesPublisher,
    M: MetricsPublisher,
{
    let state = Arc::new(Intake {
        authenticator,
        publisher,
        traces,
        metrics,
        limits,
        permits: Semaphore::new(limits.max_concurrent_requests),
        admission: AdmissionGate::new(limits.scope_limits).expect("validated intake limits"),
        byte_rate: ByteRateGate::new(limits.byte_rate_limits).expect("validated input byte rates"),
    });
    http_router(state.clone(), Signals::All).merge(grpc::router(state, true))
}

#[derive(Clone, Copy)]
enum Signals {
    Logs,
    LogsTraces,
    All,
}

fn http_router<R, I, P, T, M>(state: Arc<Intake<R, I, P, T, M>>, signals: Signals) -> Router
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
    T: TracesPublisher,
    M: MetricsPublisher,
{
    let mut router = Router::new().route("/sinks/{sink_id}/v1/logs", post(export::<R, I, P, T, M>));
    if matches!(signals, Signals::LogsTraces | Signals::All) {
        router = router.route(
            "/sinks/{sink_id}/v1/traces",
            post(export_traces::<R, I, P, T, M>),
        );
    }
    if matches!(signals, Signals::All) {
        router = router.route(
            "/sinks/{sink_id}/v1/metrics",
            post(export_metrics::<R, I, P, T, M>),
        );
    }
    router
        .fallback(|| async {
            failure(
                StatusCode::NOT_FOUND,
                "resource not found or not authorized",
            )
        })
        .method_not_allowed_fallback(|| async {
            failure(StatusCode::METHOD_NOT_ALLOWED, "method not supported")
        })
        .with_state(state)
        .layer(axum::middleware::from_fn(request_tracing::request))
}

async fn export_traces<R, I, P, T, M>(
    State(state): IntakeState<R, I, P, T, M>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
    T: TracesPublisher,
    M: MetricsPublisher,
{
    export_signal(state, path, request, Signal::Traces).await
}

async fn export_metrics<R, I, P, T, M>(
    State(state): IntakeState<R, I, P, T, M>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
    T: TracesPublisher,
    M: MetricsPublisher,
{
    export_signal(state, path, request, Signal::Metrics).await
}

async fn export<R, I, P, T, M>(
    State(state): IntakeState<R, I, P, T, M>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
    T: TracesPublisher,
    M: MetricsPublisher,
{
    export_signal(state, path, request, Signal::Logs).await
}

async fn export_signal<R, I, P, T, M>(
    state: Arc<Intake<R, I, P, T, M>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
    signal: Signal,
) -> Response
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
    T: TracesPublisher,
    M: MetricsPublisher,
{
    let Ok(_permit) = state.permits.try_acquire() else {
        return failure(
            StatusCode::TOO_MANY_REQUESTS,
            "intake temporarily overloaded",
        );
    };
    match timeout(
        state.limits.request_timeout,
        process(&state, path, request, signal),
    )
    .await
    {
        Ok(response) => response,
        Err(_) => failure(
            StatusCode::GATEWAY_TIMEOUT,
            "request deadline exceeded; outcome may be unknown",
        ),
    }
}

async fn process<R, I, P, T, M>(
    state: &Intake<R, I, P, T, M>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
    signal: Signal,
) -> Response
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
    T: TracesPublisher,
    M: MetricsPublisher,
{
    let Ok(Path(path)) = path else {
        return failure(StatusCode::BAD_REQUEST, "invalid sink identifier");
    };
    let Ok(id) = Uuid::parse_str(&path) else {
        return failure(StatusCode::BAD_REQUEST, "invalid sink identifier");
    };
    let headers = request.headers();
    if !single_header(headers, header::CONTENT_TYPE, "application/x-protobuf") {
        return failure(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "only application/x-protobuf is supported",
        );
    }
    if headers.contains_key(header::CONTENT_ENCODING)
        && !single_header(headers, header::CONTENT_ENCODING, "identity")
    {
        return failure(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "compressed requests are not supported",
        );
    }
    let Some(token) = bearer(headers).map(str::to_owned) else {
        return admission_failure(AdmissionError::Unauthorized);
    };
    // Verify exact scope and retain one immutable revision before accepting body work.
    // authenticate_sink resolves one immutable revision; never reload it for publication.
    let sink = match state
        .authenticator
        .authenticate_sink(SinkId(id), &token)
        .instrument(tracing::info_span!(target: "o11y::self_trace", "o11y.logs.authorization"))
        .await
    {
        Ok(sink) => sink,
        Err(error) => return admission_failure(error),
    };
    if !sink
        .snapshot()
        .destinations
        .iter()
        .any(|destination| destination.signal == signal)
    {
        return admission_failure(AdmissionError::NotFound);
    }
    let Ok(key) = AdmissionKey::new(
        sink.snapshot().installation.installation_id.clone(),
        Some(sink.snapshot().reference.id.clone()),
    ) else {
        return failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "intake temporarily overloaded",
        );
    };
    let Ok(_scope_permit) = tracing::info_span!(target: "o11y::self_trace", "o11y.logs.admission")
        .in_scope(|| state.admission.try_acquire(key.clone()))
    else {
        return failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "intake temporarily overloaded",
        );
    };
    let body = match to_bytes(request.into_body(), state.limits.max_body_bytes).await {
        Ok(body) => body,
        Err(error)
            if error
                .source()
                .is_some_and(|source| source.is::<LengthLimitError>()) =>
        {
            return failure(
                StatusCode::PAYLOAD_TOO_LARGE,
                "request body exceeds intake limit",
            );
        }
        Err(_) => {
            return failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "request body could not be received",
            );
        }
    };
    let Ok(bytes) = u64::try_from(body.len()) else {
        return failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "intake temporarily overloaded",
        );
    };
    if state.byte_rate.try_charge(&key, bytes).is_err() {
        return failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "intake temporarily overloaded",
        );
    }
    // Keep the decoded official message and its original HTTP bytes together.
    enum Telemetry {
        Logs(Logs),
        Traces(Traces),
        Metrics(Metrics),
    }
    let payload = match signal {
        Signal::Logs => Logs::decode(body.to_vec()).map(Telemetry::Logs),
        Signal::Traces => Traces::decode(body.to_vec()).map(Telemetry::Traces),
        Signal::Metrics => Metrics::decode(body.to_vec()).map(Telemetry::Metrics),
        _ => return admission_failure(AdmissionError::NotFound),
    };
    let Ok(payload) = payload else {
        return failure(StatusCode::BAD_REQUEST, "invalid OTLP protobuf");
    };
    let result = match payload {
        Telemetry::Logs(logs) => state.publisher.publish(sink, logs).await,
        Telemetry::Traces(traces) => state.traces.publish(sink, traces).await,
        Telemetry::Metrics(metrics) => state.metrics.publish(sink, metrics).await,
    };
    match result {
        Ok(()) => match signal {
            Signal::Logs => protobuf(
                StatusCode::OK,
                ExportLogsServiceResponse {
                    partial_success: None,
                },
            ),
            Signal::Traces => protobuf(
                StatusCode::OK,
                ExportTraceServiceResponse {
                    partial_success: None,
                },
            ),
            Signal::Metrics => protobuf(
                StatusCode::OK,
                ExportMetricsServiceResponse {
                    partial_success: None,
                },
            ),
            _ => admission_failure(AdmissionError::NotFound),
        },
        Err(PublishError::Invalid) => failure(StatusCode::BAD_REQUEST, "invalid telemetry"),
        Err(PublishError::NotFound) => admission_failure(AdmissionError::NotFound),
        Err(PublishError::Unavailable | PublishError::Ambiguous) => failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "publication unavailable; outcome may be unknown",
        ),
    }
}

fn single_header(headers: &HeaderMap, name: header::HeaderName, expected: &str) -> bool {
    let mut values = headers.get_all(name).iter();
    values.next().is_some_and(|value| {
        value
            .to_str()
            .is_ok_and(|value| value.eq_ignore_ascii_case(expected))
    }) && values.next().is_none()
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let value = values.next()?.to_str().ok()?;
    if values.next().is_some() {
        return None;
    }
    let (scheme, token) = value.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer")
        && !token.is_empty()
        && !token.bytes().any(|b| b.is_ascii_whitespace()))
    .then_some(token)
}

fn admission_failure(error: AdmissionError) -> Response {
    let status = StatusCode::from_u16(error.http_status()).expect("static admission status");
    failure(status, &error.to_string())
}

fn failure(status: StatusCode, message: &str) -> Response {
    let mut response = protobuf(
        status,
        Status {
            code: match status {
                StatusCode::BAD_REQUEST => Code::InvalidArgument,
                StatusCode::UNAUTHORIZED => Code::Unauthenticated,
                StatusCode::NOT_FOUND => Code::NotFound,
                StatusCode::METHOD_NOT_ALLOWED | StatusCode::UNSUPPORTED_MEDIA_TYPE => {
                    Code::Unimplemented
                }
                StatusCode::PAYLOAD_TOO_LARGE | StatusCode::TOO_MANY_REQUESTS => {
                    Code::ResourceExhausted
                }
                StatusCode::GATEWAY_TIMEOUT => Code::DeadlineExceeded,
                StatusCode::SERVICE_UNAVAILABLE => Code::Unavailable,
                _ => Code::Internal,
            } as i32,
            message: message.to_owned(),
            details: vec![],
        },
    );
    if status == StatusCode::UNAUTHORIZED {
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            "Bearer".parse().expect("static challenge"),
        );
    }
    if matches!(
        status,
        StatusCode::TOO_MANY_REQUESTS
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT
    ) {
        response.headers_mut().insert(
            header::RETRY_AFTER,
            "1".parse().expect("static retry interval"),
        );
    }
    response
}

fn protobuf(status: StatusCode, message: impl Message) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/x-protobuf")],
        Body::from(message.encode_to_vec()),
    )
        .into_response()
}

#[cfg(test)]
mod tests;
