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
    AdmissionGate, AdmissionKey, AdmissionLimits, AdmissionPermit, ByteRate, ByteRateGate,
    ByteRateLimits,
};
use o11y_auth::{AdmissionError, AuthenticatedSink, InstallationAdmission, ProducerAuthenticator};
use o11y_model::{ClientId, Signal, SinkId, SinkRepository, SinkTag};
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
    /// The request's credential was refused, so resending it cannot succeed.
    #[error("invalid producer credential")]
    Unauthorized,
    #[error("resource not found or not authorized")]
    NotFound,
    #[error("publication temporarily unavailable")]
    Unavailable,
    #[error("publication outcome is unknown")]
    Ambiguous,
    /// The destination Table's layout, schema or resource columns differ from what o11y
    /// writes, so resending cannot succeed until the Table is fixed.
    #[error("the sink's Table does not match what o11y writes")]
    Mismatched,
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

/// One request's decoded telemetry.
pub enum Telemetry {
    Logs(Logs),
    Traces(Traces),
    Metrics(Metrics),
}

/// The credential a Project sink request carries, chosen by its route rather than by reading
/// the token, which the intake never decodes.
#[cfg_attr(test, derive(PartialEq, Eq))]
pub enum ProducerCredential {
    /// The Collector's platform OIDC token, for the host to exchange as `workload`.
    Platform { workload: String, token: String },
    /// A Spiral access token the Collector obtained itself, used unchanged.
    Spiral { token: String },
}

impl std::fmt::Debug for ProducerCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Platform { workload, .. } => f
                .debug_struct("Platform")
                .field("workload", workload)
                .finish_non_exhaustive(),
            Self::Spiral { .. } => f.debug_struct("Spiral").finish_non_exhaustive(),
        }
    }
}

/// A Project sink request's destination and credential, both taken from the request alone.
/// The destination is the sink `tag` in `project`, whose Tables are `o11y_<signal>_<tag>`.
#[derive(Debug)]
pub struct ProjectSinkRequest {
    pub project: String,
    pub tag: SinkTag,
    pub credential: ProducerCredential,
}

/// The host's Project sinks: one sink's `o11y_<signal>_<tag>` Tables in its Project, which the
/// request's own credential writes. Nothing is shared between requests with different
/// destinations or credentials.
pub trait ProjectSinks: Send + Sync + 'static {
    /// Resolve the request's credential to a writer of its sink's signal Tables, before
    /// the body is read. A refused credential is [`PublishError::Unauthorized`].
    fn open(
        &self,
        request: ProjectSinkRequest,
    ) -> BoxFuture<'_, Result<Arc<dyn ProjectSinkWrite>, PublishError>>;
}

/// Writes one request's telemetry and returns once it is durably accepted.
pub trait ProjectSinkWrite: Send + Sync {
    fn write(&self, telemetry: Telemetry) -> BoxFuture<'_, Result<(), PublishError>>;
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
    project_sinks: Option<Arc<dyn ProjectSinks>>,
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
            project_sinks: None,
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
        project_sinks: None,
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
        project_sinks: None,
        limits,
        permits: Semaphore::new(limits.max_concurrent_requests),
        admission: AdmissionGate::new(limits.scope_limits).expect("validated intake limits"),
        byte_rate: ByteRateGate::new(limits.byte_rate_limits).expect("validated input byte rates"),
    });
    http_router(state.clone(), Signals::All).merge(grpc::router(state, true))
}

/// [`all_signals_router`] that also serves Project sinks, under the same bounds:
///
/// - `POST /projects/{project}/sinks/{tag}/workloads/{workload}/v1/{logs|traces|metrics}`, or
///   gRPC with `x-o11y-project`, `x-o11y-sink` and `x-o11y-workload` metadata: the bearer is
///   the Collector's platform token, which the host exchanges for `workload`'s Spiral token.
/// - `POST /projects/{project}/sinks/{tag}/v1/{logs|traces|metrics}`, or gRPC with only
///   `x-o11y-project` and `x-o11y-sink`: the bearer is a Spiral token, used unchanged.
///
/// `tag` is exactly four characters from `[a-z0-9]`; any other is a bad request. Concurrency
/// and byte-rate scopes key on the Project. A gRPC request names either a Project sink or an
/// app sink (`x-o11y-sink-id`), never both.
pub fn intake_router<R, I, P, T, M>(
    authenticator: ProducerAuthenticator<R, I>,
    publisher: P,
    traces: T,
    metrics: M,
    project_sinks: Arc<dyn ProjectSinks>,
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
        project_sinks: Some(project_sinks),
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
    if state.project_sinks.is_some() {
        router = router
            .route(
                "/projects/{project}/sinks/{tag}/v1/{signal}",
                post(export_project_spiral::<R, I, P, T, M>),
            )
            .route(
                "/projects/{project}/sinks/{tag}/workloads/{workload}/v1/{signal}",
                post(export_project_platform::<R, I, P, T, M>),
            );
    }
    let router = router
        .fallback(|| async {
            failure(
                StatusCode::NOT_FOUND,
                "resource not found or not authorized",
            )
        })
        .method_not_allowed_fallback(|| async {
            failure(StatusCode::METHOD_NOT_ALLOWED, "method not supported")
        })
        .with_state(state);
    request_tracing::trace_requests(router)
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
    if let Err(refusal) = check_media(request.headers()) {
        return refusal.response();
    }
    let Some(token) = bearer(request.headers()).map(str::to_owned) else {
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
        return overloaded();
    };
    let Ok(_scope_permit) = tracing::info_span!(target: "o11y::self_trace", "o11y.logs.admission")
        .in_scope(|| state.admission.try_acquire(key.clone()))
    else {
        return overloaded();
    };
    let telemetry = match receive(state, &key, request, &signal).await {
        Ok(telemetry) => telemetry,
        Err(refusal) => return refusal.response(),
    };
    let result = match telemetry {
        Telemetry::Logs(logs) => state.publisher.publish(sink, logs).await,
        Telemetry::Traces(traces) => state.traces.publish(sink, traces).await,
        Telemetry::Metrics(metrics) => state.metrics.publish(sink, metrics).await,
    };
    exported(&signal, result)
}

async fn export_project_spiral<R, I, P, T, M>(
    State(state): IntakeState<R, I, P, T, M>,
    path: Result<Path<(String, String, String)>, PathRejection>,
    request: Request,
) -> Response
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
    T: TracesPublisher,
    M: MetricsPublisher,
{
    let Ok(Path((project, tag, signal))) = path else {
        return admission_failure(AdmissionError::NotFound);
    };
    export_project(state, project, tag, None, signal, request).await
}

async fn export_project_platform<R, I, P, T, M>(
    State(state): IntakeState<R, I, P, T, M>,
    path: Result<Path<(String, String, String, String)>, PathRejection>,
    request: Request,
) -> Response
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
    T: TracesPublisher,
    M: MetricsPublisher,
{
    let Ok(Path((project, tag, workload, signal))) = path else {
        return admission_failure(AdmissionError::NotFound);
    };
    export_project(state, project, tag, Some(workload), signal, request).await
}

async fn export_project<R, I, P, T, M>(
    state: Arc<Intake<R, I, P, T, M>>,
    project: String,
    tag: String,
    workload: Option<String>,
    signal: String,
    request: Request,
) -> Response
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
    T: TracesPublisher,
    M: MetricsPublisher,
{
    let Some(signal) = project_sink_signal(&signal) else {
        return admission_failure(AdmissionError::NotFound);
    };
    let Ok(_permit) = state.permits.try_acquire() else {
        return failure(
            StatusCode::TOO_MANY_REQUESTS,
            "intake temporarily overloaded",
        );
    };
    match timeout(
        state.limits.request_timeout,
        process_project(&state, project, tag, workload, request, signal),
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

async fn process_project<R, I, P, T, M>(
    state: &Intake<R, I, P, T, M>,
    project: String,
    tag: String,
    workload: Option<String>,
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
    let Some(sinks) = state.project_sinks.as_ref() else {
        return admission_failure(AdmissionError::NotFound);
    };
    if let Err(refusal) = check_media(request.headers()) {
        return refusal.response();
    }
    let Some(token) = bearer(request.headers()).map(str::to_owned) else {
        return admission_failure(AdmissionError::Unauthorized);
    };
    let Some(sink) = project_sink_request(project, &tag, workload, token) else {
        return failure(StatusCode::BAD_REQUEST, INVALID_PROJECT_SINK);
    };
    let Some((key, _scope_permit)) = project_admission(state, &sink.project) else {
        return overloaded();
    };
    let writer = match sinks
        .open(sink)
        .instrument(tracing::info_span!(target: "o11y::self_trace", "o11y.logs.authorization"))
        .await
    {
        Ok(writer) => writer,
        Err(error) => return publication_failure(error),
    };
    let telemetry = match receive(state, &key, request, &signal).await {
        Ok(telemetry) => telemetry,
        Err(refusal) => return refusal.response(),
    };
    exported(&signal, writer.write(telemetry).await)
}

/// The signal a Project sink route names.
fn project_sink_signal(signal: &str) -> Option<Signal> {
    match signal {
        "logs" => Some(Signal::Logs),
        "traces" => Some(Signal::Traces),
        "metrics" => Some(Signal::Metrics),
        _ => None,
    }
}

/// Why a Project sink request's address was refused.
const INVALID_PROJECT_SINK: &str = "invalid Project, sink tag or Workload identifier";

/// The request for the sink `tag` in `project`, with a platform credential for `workload` when
/// it names one, or `None` when the tag is not a sink tag or an identifier is not a plausible
/// Spiral resource ID.
fn project_sink_request(
    project: String,
    tag: &str,
    workload: Option<String>,
    token: String,
) -> Option<ProjectSinkRequest> {
    let tag = tag.parse::<SinkTag>().ok()?;
    let is_resource_id = |id: &str| {
        (1..=128).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    };
    if !is_resource_id(&project) || workload.as_deref().is_some_and(|id| !is_resource_id(id)) {
        return None;
    }
    let credential = match workload {
        Some(workload) => ProducerCredential::Platform { workload, token },
        None => ProducerCredential::Spiral { token },
    };
    Some(ProjectSinkRequest {
        project,
        tag,
        credential,
    })
}

/// The Project's concurrency scope, held until the request completes. Project sinks are
/// scoped by their Project, as app sinks are by their installation.
fn project_admission<R, I, P, T, M>(
    state: &Intake<R, I, P, T, M>,
    project: &str,
) -> Option<(AdmissionKey, AdmissionPermit)> {
    let key = AdmissionKey::new(ClientId::from(project.to_owned()), None).ok()?;
    let permit = tracing::info_span!(target: "o11y::self_trace", "o11y.logs.admission")
        .in_scope(|| state.admission.try_acquire(key.clone()))
        .ok()?;
    Some((key, permit))
}

/// Why a request body was refused before publication.
enum BodyRefusal {
    UnsupportedMedia,
    Compressed,
    TooLarge,
    Unreceived,
    Overloaded,
    Invalid,
    UnknownSignal,
}

impl BodyRefusal {
    fn response(self) -> Response {
        match self {
            Self::UnsupportedMedia => failure(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "only application/x-protobuf is supported",
            ),
            Self::Compressed => failure(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "compressed requests are not supported",
            ),
            Self::TooLarge => failure(
                StatusCode::PAYLOAD_TOO_LARGE,
                "request body exceeds intake limit",
            ),
            Self::Unreceived => failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "request body could not be received",
            ),
            Self::Overloaded => overloaded(),
            Self::Invalid => failure(StatusCode::BAD_REQUEST, "invalid OTLP protobuf"),
            Self::UnknownSignal => admission_failure(AdmissionError::NotFound),
        }
    }
}

/// Refuse a body this intake does not decode: only uncompressed OTLP protobuf.
fn check_media(headers: &HeaderMap) -> Result<(), BodyRefusal> {
    if !single_header(headers, header::CONTENT_TYPE, "application/x-protobuf") {
        return Err(BodyRefusal::UnsupportedMedia);
    }
    if headers.contains_key(header::CONTENT_ENCODING)
        && !single_header(headers, header::CONTENT_ENCODING, "identity")
    {
        return Err(BodyRefusal::Compressed);
    }
    Ok(())
}

/// Read the bounded body, charge it to `key`'s byte rates and decode `signal`'s message.
async fn receive<R, I, P, T, M>(
    state: &Intake<R, I, P, T, M>,
    key: &AdmissionKey,
    request: Request,
    signal: &Signal,
) -> Result<Telemetry, BodyRefusal> {
    let body = match to_bytes(request.into_body(), state.limits.max_body_bytes).await {
        Ok(body) => body,
        Err(error)
            if error
                .source()
                .is_some_and(|source| source.is::<LengthLimitError>()) =>
        {
            return Err(BodyRefusal::TooLarge);
        }
        Err(_) => return Err(BodyRefusal::Unreceived),
    };
    let bytes = u64::try_from(body.len()).map_err(|_| BodyRefusal::Overloaded)?;
    state
        .byte_rate
        .try_charge(key, bytes)
        .map_err(|_| BodyRefusal::Overloaded)?;
    // Keep the decoded official message and its original HTTP bytes together.
    let payload = match signal {
        Signal::Logs => Logs::decode(body.to_vec()).map(Telemetry::Logs),
        Signal::Traces => Traces::decode(body.to_vec()).map(Telemetry::Traces),
        Signal::Metrics => Metrics::decode(body.to_vec()).map(Telemetry::Metrics),
        _ => return Err(BodyRefusal::UnknownSignal),
    };
    payload.map_err(|_| BodyRefusal::Invalid)
}

/// The response to a publication of `signal`: its empty export response once accepted.
fn exported(signal: &Signal, result: Result<(), PublishError>) -> Response {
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
        Err(error) => publication_failure(error),
    }
}

fn publication_failure(error: PublishError) -> Response {
    match error {
        PublishError::Invalid => failure(StatusCode::BAD_REQUEST, "invalid telemetry"),
        PublishError::Unauthorized => admission_failure(AdmissionError::Unauthorized),
        PublishError::NotFound => admission_failure(AdmissionError::NotFound),
        PublishError::Mismatched => failure(
            StatusCode::UNPROCESSABLE_ENTITY,
            "the sink's Table does not match what o11y writes",
        ),
        PublishError::Unavailable | PublishError::Ambiguous => failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "publication unavailable; outcome may be unknown",
        ),
    }
}

fn overloaded() -> Response {
    failure(
        StatusCode::SERVICE_UNAVAILABLE,
        "intake temporarily overloaded",
    )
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
                StatusCode::UNPROCESSABLE_ENTITY => Code::FailedPrecondition,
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
