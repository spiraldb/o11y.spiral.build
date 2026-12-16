//! Official unary OTLP services. Tonic normalizes known protobuf fields; unknown fields are
//! discarded by its standard decoder. HTTP retains its received bytes in the request wrapper.
use std::error::Error as _;
use std::sync::Arc;
use tracing::Instrument as _;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::Response;
use o11y_telemetry::otlp::collector::logs::v1::{
    ExportLogsServiceRequest, ExportLogsServiceResponse,
    logs_service_server::{LogsService, LogsServiceServer},
};
use o11y_telemetry::otlp::collector::metrics::v1::{
    ExportMetricsServiceRequest, ExportMetricsServiceResponse,
    metrics_service_server::{MetricsService, MetricsServiceServer},
};
use o11y_telemetry::otlp::collector::trace::v1::{
    ExportTraceServiceRequest, ExportTraceServiceResponse,
    trace_service_server::{TraceService, TraceServiceServer},
};
use tonic::{Request as GrpcRequest, Response as GrpcResponse, Status};

use axum::http::HeaderMap;
use http_body_util::LengthLimitError;
use o11y_admission::{AdmissionKey, AdmissionPermit};
use o11y_auth::{AdmissionError, AuthenticatedSink, InstallationAdmission};
use o11y_model::{Signal, SinkId, SinkRepository};
use o11y_telemetry::{Logs, Metrics, Traces};
use prost::Message as _;
use tokio::time::timeout;
use uuid::Uuid;

use super::{
    INVALID_PROJECT_SINK, Intake, IntakeState, LogsPublisher, MetricsPublisher, ProjectSinkWrite,
    PublishError, Telemetry, TracesPublisher, bearer, project_admission, project_sink_request,
};

pub(super) fn router<R, I, P, T, M>(
    state: Arc<Intake<R, I, P, T, M>>,
    include_metrics: bool,
) -> Router
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
    T: TracesPublisher,
    M: MetricsPublisher,
{
    let service = Service(state.clone());
    let mut router = Router::new()
        .route_service(
            "/opentelemetry.proto.collector.logs.v1.LogsService/Export",
            LogsServiceServer::new(service.clone())
                .max_decoding_message_size(state.limits.max_body_bytes),
        )
        .route_service(
            "/opentelemetry.proto.collector.trace.v1.TraceService/Export",
            TraceServiceServer::new(service.clone())
                .max_decoding_message_size(state.limits.max_body_bytes),
        );
    if include_metrics {
        router = router.route_service(
            "/opentelemetry.proto.collector.metrics.v1.MetricsService/Export",
            MetricsServiceServer::new(service)
                .max_decoding_message_size(state.limits.max_body_bytes),
        );
    }
    super::request_tracing::trace_requests(
        router.layer(from_fn_with_state(state, bounded::<R, I, P, T, M>)),
    )
}

async fn bounded<R, I, P, T, M>(
    State(state): IntakeState<R, I, P, T, M>,
    request: Request,
    next: Next,
) -> Response
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
    T: TracesPublisher,
    M: MetricsPublisher,
{
    let Ok(_permit) = state.permits.try_acquire() else {
        return Status::unavailable("intake temporarily overloaded").into_http::<Body>();
    };
    let result = timeout(state.limits.request_timeout, async {
        let (mut parts, body) = request.into_parts();
        let signal = match parts.uri.path() {
            "/opentelemetry.proto.collector.logs.v1.LogsService/Export" => Signal::Logs,
            "/opentelemetry.proto.collector.trace.v1.TraceService/Export" => Signal::Traces,
            "/opentelemetry.proto.collector.metrics.v1.MetricsService/Export" => Signal::Metrics,
            _ => return Err(Status::not_found("resource not found or not authorized")),
        };
        let token =
            bearer(&parts.headers).ok_or_else(|| admission(AdmissionError::Unauthorized))?;
        let (admitted, key, _scope_permit) = if parts.headers.contains_key(PROJECT) {
            admit_project(&state, &parts.headers, token).await?
        } else {
            admit_app_sink(&state, &parts.headers, token, signal).await?
        };
        // Only this authenticated middleware supplies the checked destination. Keep the scope
        // permit in this future through tonic decoding and awaited publication.
        parts.extensions.insert(admitted);
        // Unary gRPC frame: five framing bytes plus one bounded uncompressed message.
        // This also bounds malformed multi-frame requests and body-read time before tonic decoding.
        let body = to_bytes(body, state.limits.max_body_bytes.saturating_add(5))
            .await
            .map_err(|error| {
                if error
                    .source()
                    .is_some_and(|source| source.is::<LengthLimitError>())
                {
                    Status::resource_exhausted("request body exceeds intake limit")
                } else {
                    Status::unavailable("request body could not be received")
                }
            })?;
        let bytes = u64::try_from(body.len())
            .map_err(|_| Status::unavailable("intake temporarily overloaded"))?;
        state
            .byte_rate
            .try_charge(&key, bytes)
            .map_err(|_| Status::unavailable("intake temporarily overloaded"))?;
        Ok::<_, Status>(next.run(Request::from_parts(parts, Body::from(body))).await)
    })
    .await;
    match result {
        Ok(Ok(response)) => response,
        Ok(Err(status)) => status.into_http::<Body>(),
        Err(_) => Status::deadline_exceeded("request deadline exceeded; outcome may be unknown")
            .into_http::<Body>(),
    }
}

const SINK_ID: &str = "x-o11y-sink-id";
const PROJECT: &str = "x-o11y-project";
const PROJECT_SINK: &str = "x-o11y-sink";
const WORKLOAD: &str = "x-o11y-workload";

/// The checked destination of one request: an app sink's immutable revision, or a writer of a
/// Project sink with the request's own credential.
#[derive(Clone)]
enum Admitted {
    App(Box<AuthenticatedSink>),
    Project(Arc<dyn ProjectSinkWrite>),
}

/// The one value of `name`, or `None` when absent; repeated or non-text values are invalid.
fn single_metadata<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>, Status> {
    let mut values = headers.get_all(name).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    match (value.to_str(), values.next()) {
        (Ok(value), None) => Ok(Some(value)),
        _ => Err(Status::invalid_argument(format!("one {name} is required"))),
    }
}

async fn admit_app_sink<R, I, P, T, M>(
    state: &Intake<R, I, P, T, M>,
    headers: &HeaderMap,
    token: &str,
    signal: Signal,
) -> Result<(Admitted, AdmissionKey, AdmissionPermit), Status>
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
    T: TracesPublisher,
    M: MetricsPublisher,
{
    let sink_id = single_metadata(headers, SINK_ID)?
        .and_then(|value| {
            let id = Uuid::parse_str(value).ok()?;
            (id.to_string() == value).then_some(SinkId(id))
        })
        .ok_or_else(|| Status::invalid_argument("one canonical x-o11y-sink-id is required"))?;
    let sink = state
        .authenticator
        .authenticate_sink(sink_id, token)
        .instrument(tracing::info_span!(target: "o11y::self_trace", "o11y.logs.authorization"))
        .await
        .map_err(admission)?;
    if !sink
        .snapshot()
        .destinations
        .iter()
        .any(|destination| destination.signal == signal)
    {
        return Err(admission(AdmissionError::NotFound));
    }
    let key = AdmissionKey::new(
        sink.snapshot().installation.installation_id.clone(),
        Some(sink.snapshot().reference.id.clone()),
    )
    .map_err(|_| Status::unavailable("intake temporarily overloaded"))?;
    let permit = tracing::info_span!(target: "o11y::self_trace", "o11y.logs.admission")
        .in_scope(|| state.admission.try_acquire(key.clone()))
        .map_err(|_| Status::unavailable("intake temporarily overloaded"))?;
    Ok((Admitted::App(Box::new(sink)), key, permit))
}

async fn admit_project<R, I, P, T, M>(
    state: &Intake<R, I, P, T, M>,
    headers: &HeaderMap,
    token: &str,
) -> Result<(Admitted, AdmissionKey, AdmissionPermit), Status> {
    if headers.contains_key(SINK_ID) {
        return Err(Status::invalid_argument(
            "name a Project sink or an app sink, not both",
        ));
    }
    let sinks = state
        .project_sinks
        .as_ref()
        .ok_or_else(|| admission(AdmissionError::NotFound))?;
    let project = single_metadata(headers, PROJECT)?.unwrap_or_default();
    let tag = single_metadata(headers, PROJECT_SINK)?
        .ok_or_else(|| Status::invalid_argument(format!("one {PROJECT_SINK} is required")))?;
    let workload = single_metadata(headers, WORKLOAD)?;
    let request = project_sink_request(
        project.to_owned(),
        tag,
        workload.map(str::to_owned),
        token.to_owned(),
    )
    .ok_or_else(|| Status::invalid_argument(INVALID_PROJECT_SINK))?;
    let (key, permit) = project_admission(state, &request.project)
        .ok_or_else(|| Status::unavailable("intake temporarily overloaded"))?;
    let writer = sinks
        .open(request)
        .instrument(tracing::info_span!(target: "o11y::self_trace", "o11y.logs.authorization"))
        .await
        .map_err(publication)?;
    Ok((Admitted::Project(writer), key, permit))
}

struct Service<R, I, P, T, M>(Arc<Intake<R, I, P, T, M>>);
impl<R, I, P, T, M> Clone for Service<R, I, P, T, M> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
fn admitted<Q>(request: &mut GrpcRequest<Q>) -> Result<Admitted, Status> {
    request
        .extensions_mut()
        .remove::<Admitted>()
        .ok_or_else(|| Status::unauthenticated("invalid producer credential"))
}
#[tonic::async_trait]
impl<R, I, P, T, M> LogsService for Service<R, I, P, T, M>
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
    T: TracesPublisher,
    M: MetricsPublisher,
{
    async fn export(
        &self,
        mut request: GrpcRequest<ExportLogsServiceRequest>,
    ) -> Result<GrpcResponse<ExportLogsServiceResponse>, Status> {
        let admitted = admitted(&mut request)?;
        let logs = Logs::decode(request.into_inner().encode_to_vec())
            .map_err(|_| Status::invalid_argument("invalid telemetry"))?;
        match admitted {
            Admitted::App(sink) => self.0.publisher.publish(*sink, logs).await,
            Admitted::Project(writer) => writer.write(Telemetry::Logs(logs)).await,
        }
        .map_err(publication)?;
        Ok(GrpcResponse::new(ExportLogsServiceResponse {
            partial_success: None,
        }))
    }
}
#[tonic::async_trait]
impl<R, I, P, T, M> TraceService for Service<R, I, P, T, M>
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
    T: TracesPublisher,
    M: MetricsPublisher,
{
    async fn export(
        &self,
        mut request: GrpcRequest<ExportTraceServiceRequest>,
    ) -> Result<GrpcResponse<ExportTraceServiceResponse>, Status> {
        let admitted = admitted(&mut request)?;
        let traces = Traces::decode(request.into_inner().encode_to_vec())
            .map_err(|_| Status::invalid_argument("invalid telemetry"))?;
        match admitted {
            Admitted::App(sink) => self.0.traces.publish(*sink, traces).await,
            Admitted::Project(writer) => writer.write(Telemetry::Traces(traces)).await,
        }
        .map_err(publication)?;
        Ok(GrpcResponse::new(ExportTraceServiceResponse {
            partial_success: None,
        }))
    }
}
#[tonic::async_trait]
impl<R, I, P, T, M> MetricsService for Service<R, I, P, T, M>
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
    T: TracesPublisher,
    M: MetricsPublisher,
{
    async fn export(
        &self,
        mut request: GrpcRequest<ExportMetricsServiceRequest>,
    ) -> Result<GrpcResponse<ExportMetricsServiceResponse>, Status> {
        let admitted = admitted(&mut request)?;
        let metrics = Metrics::decode(request.into_inner().encode_to_vec())
            .map_err(|_| Status::invalid_argument("invalid telemetry"))?;
        match admitted {
            Admitted::App(sink) => self.0.metrics.publish(*sink, metrics).await,
            Admitted::Project(writer) => writer.write(Telemetry::Metrics(metrics)).await,
        }
        .map_err(publication)?;
        Ok(GrpcResponse::new(ExportMetricsServiceResponse {
            partial_success: None,
        }))
    }
}
fn admission(error: AdmissionError) -> Status {
    match error {
        AdmissionError::Unauthorized => Status::unauthenticated("invalid producer credential"),
        AdmissionError::NotFound => Status::not_found("resource not found or not authorized"),
        _ => Status::unavailable("authentication dependency unavailable"),
    }
}
fn publication(error: PublishError) -> Status {
    match error {
        PublishError::Invalid => Status::invalid_argument("invalid telemetry"),
        PublishError::Unauthorized => Status::unauthenticated("invalid producer credential"),
        PublishError::NotFound => Status::not_found("resource not found or not authorized"),
        PublishError::Mismatched => {
            Status::failed_precondition("the sink's Table does not match what o11y writes")
        }
        PublishError::Unavailable | PublishError::Ambiguous => {
            Status::unavailable("publication unavailable; outcome may be unknown")
        }
    }
}
