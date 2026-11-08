//! Official unary OTLP services. Tonic normalizes known protobuf fields; unknown fields are
//! discarded by its standard decoder. HTTP retains its received bytes in the request wrapper.
use std::error::Error as _;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::Response;
use o11y_telemetry::otlp::collector::logs::v1::{
    ExportLogsServiceRequest, ExportLogsServiceResponse,
    logs_service_server::{LogsService, LogsServiceServer},
};
use o11y_telemetry::otlp::collector::trace::v1::{
    ExportTraceServiceRequest, ExportTraceServiceResponse,
    trace_service_server::{TraceService, TraceServiceServer},
};
use tonic::{Request as GrpcRequest, Response as GrpcResponse, Status};

use http_body_util::LengthLimitError;
use o11y_auth::{AdmissionError, AuthenticatedSink, InstallationAdmission};
use o11y_model::{Signal, SinkRepository};
use o11y_telemetry::{Logs, Traces};
use prost::Message as _;
use tokio::time::timeout;

use super::{Intake, LogsPublisher, PublishError, TracesPublisher, bearer};

pub(super) fn router<R, I, P, T>(state: Arc<Intake<R, I, P, T>>) -> Router
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
    T: TracesPublisher,
{
    let service = Service(state.clone());
    Router::new()
        .route_service(
            "/opentelemetry.proto.collector.logs.v1.LogsService/Export",
            LogsServiceServer::new(service.clone())
                .max_decoding_message_size(state.limits.max_body_bytes),
        )
        .route_service(
            "/opentelemetry.proto.collector.trace.v1.TraceService/Export",
            TraceServiceServer::new(service).max_decoding_message_size(state.limits.max_body_bytes),
        )
        .layer(from_fn_with_state(state, bounded::<R, I, P, T>))
}

async fn bounded<R, I, P, T>(
    State(state): State<Arc<Intake<R, I, P, T>>>,
    request: Request,
    next: Next,
) -> Response
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
    T: TracesPublisher,
{
    let Ok(_permit) = state.permits.try_acquire() else {
        return Status::unavailable("intake temporarily overloaded").into_http::<Body>();
    };
    let result = timeout(state.limits.request_timeout, async {
        let (parts, body) = request.into_parts();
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

struct Service<R, I, P, T>(Arc<Intake<R, I, P, T>>);
impl<R, I, P, T> Clone for Service<R, I, P, T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<R: SinkRepository, I: InstallationAdmission, P, T> Service<R, I, P, T> {
    async fn admit<M>(
        &self,
        request: &GrpcRequest<M>,
        signal: Signal,
    ) -> Result<AuthenticatedSink, Status> {
        let headers = request.metadata().as_ref();
        let token = bearer(headers).ok_or_else(|| admission(AdmissionError::Unauthorized))?;
        let sink = self
            .0
            .authenticator
            .authenticate_audience(token)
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
        Ok(sink)
    }
}
#[tonic::async_trait]
impl<R, I, P, T> LogsService for Service<R, I, P, T>
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
    T: TracesPublisher,
{
    async fn export(
        &self,
        request: GrpcRequest<ExportLogsServiceRequest>,
    ) -> Result<GrpcResponse<ExportLogsServiceResponse>, Status> {
        let sink = self.admit(&request, Signal::Logs).await?;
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
impl<R, I, P, T> TraceService for Service<R, I, P, T>
where
    R: SinkRepository + 'static,
    I: InstallationAdmission + 'static,
    P: LogsPublisher,
    T: TracesPublisher,
{
    async fn export(
        &self,
        request: GrpcRequest<ExportTraceServiceRequest>,
    ) -> Result<GrpcResponse<ExportTraceServiceResponse>, Status> {
        let sink = self.admit(&request, Signal::Traces).await?;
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
