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

use http_body_util::LengthLimitError;
use o11y_admission::AdmissionKey;
use o11y_auth::{AdmissionError, AuthenticatedSink, InstallationAdmission};
use o11y_model::{Signal, SinkId, SinkRepository};
use o11y_telemetry::{Logs, Metrics, Traces};
use prost::Message as _;
use tokio::time::timeout;
use uuid::Uuid;

use super::{
    Intake, IntakeState, LogsPublisher, MetricsPublisher, PublishError, TracesPublisher, bearer,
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
    router
        .layer(from_fn_with_state(state, bounded::<R, I, P, T, M>))
        .layer(axum::middleware::from_fn(super::request_tracing::request))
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
        let mut values = parts.headers.get_all("x-o11y-sink-id").iter();
        let sink_id = values
            .next()
            .filter(|_| values.next().is_none())
            .and_then(|value| value.to_str().ok())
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
        let _scope_permit = tracing::info_span!(target: "o11y::self_trace", "o11y.logs.admission")
            .in_scope(|| state.admission.try_acquire(key.clone()))
            .map_err(|_| Status::unavailable("intake temporarily overloaded"))?;
        // Only this authenticated middleware supplies the checked immutable revision.
        // Keep the scope permit in this future through tonic decoding and awaited publication.
        parts.extensions.insert(sink);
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

struct Service<R, I, P, T, M>(Arc<Intake<R, I, P, T, M>>);
impl<R, I, P, T, M> Clone for Service<R, I, P, T, M> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
fn admitted<Q>(request: &mut GrpcRequest<Q>) -> Result<AuthenticatedSink, Status> {
    request
        .extensions_mut()
        .remove::<AuthenticatedSink>()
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
        let sink = admitted(&mut request)?;
        let logs = Logs::decode(request.into_inner().encode_to_vec())
            .map_err(|_| Status::invalid_argument("invalid telemetry"))?;
        self.0
            .publisher
            .publish(sink, logs)
            .await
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
        let sink = admitted(&mut request)?;
        let traces = Traces::decode(request.into_inner().encode_to_vec())
            .map_err(|_| Status::invalid_argument("invalid telemetry"))?;
        self.0
            .traces
            .publish(sink, traces)
            .await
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
        let sink = admitted(&mut request)?;
        let metrics = Metrics::decode(request.into_inner().encode_to_vec())
            .map_err(|_| Status::invalid_argument("invalid telemetry"))?;
        self.0
            .metrics
            .publish(sink, metrics)
            .await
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
        PublishError::NotFound => Status::not_found("resource not found or not authorized"),
        PublishError::Unavailable | PublishError::Ambiguous => {
            Status::unavailable("publication unavailable; outcome may be unknown")
        }
    }
}
