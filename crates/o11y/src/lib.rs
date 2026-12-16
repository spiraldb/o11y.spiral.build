//! Application service composition with explicit configured and unconfigured modes.

pub mod control;
pub mod runtime;
pub mod self_trace;

use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use o11y_api::O11yApi;
use o11y_api::objects::{
    AddProjectSinkResourceColumnRequest, AlertRule, AlertRuleEvaluationResponse, AlertRuleId,
    AlertRulesResponse, ConfigureLogResourceColumnRequest, CreateAlertRuleRequest,
    CreateSinkRequest, DeleteAlertRuleRequest, DescribeMetricRequest, DiscoverMetricNamesRequest,
    DiscoverMetricNamesResponse, EnableMetricsRequest, EnableTracesRequest, GetLogOtlpRequest,
    GetLogOtlpResponse, HealthResponse, HealthStatus, IngestProposal, ListProjectSinksRequest,
    ListSinksRequest, LogResourceColumnsResponse, LookupTraceRequest, MetricDefinitionResponse,
    O11yError, PreviewAlertRuleRequest, PreviewAlertRuleResponse, ProjectSink, ProjectSinkPage,
    QueryCredential, QueryMetricInstantRequest, QueryMetricInstantResponse,
    QueryMetricRangeRequest, QueryMetricRangeResponse, QueryMetricTimeseriesRequest,
    QueryMetricTimeseriesResponse, SearchLogsRequest, SearchLogsResponse,
    SearchMetricPointsRequest, SearchMetricPointsResponse, SearchMetricSeriesRequest,
    SearchMetricSeriesResponse, SearchTracesRequest, SearchTracesResponse, Sink, SinkId,
    SinkIngest, SinkPage, SinkSetup, SinkSetupRequest, SummarizeLogsRequest, SummarizeLogsResponse,
    UpdateAlertRuleRequest, UpdateProjectSinkRequest, UpdateSinkRequest,
};
use o11y_api::server;
use spiral_contract::auth::AuthHeader;
use spiral_contract::call::CallError;

struct Application;

#[async_trait]
impl O11yApi for Application {
    async fn get_browser_session(
        &self,
        _: AuthHeader,
    ) -> Result<o11y_api::objects::BrowserSession, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn restore_browser_session(
        &self,
        auth: AuthHeader,
    ) -> Result<o11y_api::objects::BrowserSession, CallError<O11yError>> {
        self.get_browser_session(auth).await
    }
    async fn end_browser_session(&self) -> Result<(), CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }

    async fn create_alert_rule(
        &self,
        _: AuthHeader,
        _: AlertRuleId,
        _: CreateAlertRuleRequest,
    ) -> Result<AlertRule, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn get_alert_rule(
        &self,
        _: AuthHeader,
        _: AlertRuleId,
    ) -> Result<AlertRule, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn update_alert_rule(
        &self,
        _: AuthHeader,
        _: AlertRuleId,
        _: UpdateAlertRuleRequest,
    ) -> Result<AlertRule, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn delete_alert_rule(
        &self,
        _: AuthHeader,
        _: AlertRuleId,
        _: DeleteAlertRuleRequest,
    ) -> Result<(), CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn list_alert_rules(
        &self,
        _: AuthHeader,
        _: SinkId,
    ) -> Result<AlertRulesResponse, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn get_alert_rule_evaluation(
        &self,
        _: AuthHeader,
        _: AlertRuleId,
    ) -> Result<AlertRuleEvaluationResponse, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn preview_alert_rule(
        &self,
        _: AuthHeader,
        _: AlertRuleId,
        _: PreviewAlertRuleRequest,
    ) -> Result<PreviewAlertRuleResponse, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn query_metric_instant(
        &self,
        _: AuthHeader,
        _: SinkId,
        _: QueryMetricInstantRequest,
    ) -> Result<QueryMetricInstantResponse, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn get_sink_ingest(
        &self,
        _: AuthHeader,
        _: SinkId,
    ) -> Result<SinkIngest, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn propose_sink_ingest(
        &self,
        _: AuthHeader,
        _: SinkId,
    ) -> Result<IngestProposal, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn set_up_project_sink(
        &self,
        _: AuthHeader,
        _: uuid::Uuid,
        _: SinkSetupRequest,
    ) -> Result<SinkSetup, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn list_project_sinks(
        &self,
        _: AuthHeader,
        _: ListProjectSinksRequest,
    ) -> Result<ProjectSinkPage, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn get_project_sink(
        &self,
        _: AuthHeader,
        _: String,
        _: String,
    ) -> Result<ProjectSink, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn rename_project_sink(
        &self,
        _: AuthHeader,
        _: String,
        _: String,
        _: UpdateProjectSinkRequest,
    ) -> Result<ProjectSink, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn create_project_sink_query_credential(
        &self,
        _: AuthHeader,
        _: String,
        _: String,
    ) -> Result<QueryCredential, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn add_project_sink_resource_column(
        &self,
        _: AuthHeader,
        _: String,
        _: String,
        _: AddProjectSinkResourceColumnRequest,
    ) -> Result<ProjectSink, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn query_project_sink_metric_timeseries(
        &self,
        _: AuthHeader,
        _: String,
        _: String,
        _: QueryMetricTimeseriesRequest,
    ) -> Result<QueryMetricTimeseriesResponse, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn list_log_resource_columns(
        &self,
        _: AuthHeader,
        _: SinkId,
    ) -> Result<LogResourceColumnsResponse, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn configure_log_resource_column(
        &self,
        _: AuthHeader,
        _: SinkId,
        _: String,
        _: ConfigureLogResourceColumnRequest,
    ) -> Result<LogResourceColumnsResponse, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn discover_metric_names(
        &self,
        _: AuthHeader,
        _: SinkId,
        _: DiscoverMetricNamesRequest,
    ) -> Result<DiscoverMetricNamesResponse, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn describe_metric(
        &self,
        _: AuthHeader,
        _: SinkId,
        _: DescribeMetricRequest,
    ) -> Result<MetricDefinitionResponse, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn query_metric_range(
        &self,
        _: AuthHeader,
        _: SinkId,
        _: QueryMetricRangeRequest,
    ) -> Result<QueryMetricRangeResponse, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn enable_metrics(
        &self,
        _: AuthHeader,
        _: SinkId,
        _: EnableMetricsRequest,
    ) -> Result<Sink, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn search_metric_points(
        &self,
        _: AuthHeader,
        _: SinkId,
        _: SearchMetricPointsRequest,
    ) -> Result<SearchMetricPointsResponse, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn search_metric_series(
        &self,
        _: AuthHeader,
        _: SinkId,
        _: SearchMetricSeriesRequest,
    ) -> Result<SearchMetricSeriesResponse, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn query_metric_timeseries(
        &self,
        _: AuthHeader,
        _: SinkId,
        _: QueryMetricTimeseriesRequest,
    ) -> Result<QueryMetricTimeseriesResponse, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn enable_traces(
        &self,
        _: AuthHeader,
        _: SinkId,
        _: EnableTracesRequest,
    ) -> Result<Sink, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn lookup_trace(
        &self,
        _: AuthHeader,
        _: SinkId,
        _: LookupTraceRequest,
    ) -> Result<SearchTracesResponse, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn search_traces(
        &self,
        _: AuthHeader,
        _: SinkId,
        _: SearchTracesRequest,
    ) -> Result<SearchTracesResponse, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn create_sink(
        &self,
        _: AuthHeader,
        _: SinkId,
        _: CreateSinkRequest,
    ) -> Result<Sink, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn get_sink(&self, _: AuthHeader, _: SinkId) -> Result<Sink, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn list_sinks(
        &self,
        _: AuthHeader,
        _: ListSinksRequest,
    ) -> Result<SinkPage, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn get_log_otlp(
        &self,
        _: AuthHeader,
        _: SinkId,
        _: GetLogOtlpRequest,
    ) -> Result<GetLogOtlpResponse, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn create_query_credential(
        &self,
        _: AuthHeader,
        _: SinkId,
    ) -> Result<QueryCredential, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn search_logs(
        &self,
        _: AuthHeader,
        _: SinkId,
        _: SearchLogsRequest,
    ) -> Result<SearchLogsResponse, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn summarize_logs(
        &self,
        _: AuthHeader,
        _: SinkId,
        _: SummarizeLogsRequest,
    ) -> Result<SummarizeLogsResponse, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn update_sink(
        &self,
        _: AuthHeader,
        _: SinkId,
        _: UpdateSinkRequest,
    ) -> Result<Sink, CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
    async fn get_health(&self) -> Result<HealthResponse, CallError<O11yError>> {
        Ok(HealthResponse {
            status: HealthStatus::Alive,
            version: env!("CARGO_PKG_VERSION").to_owned(),
        })
    }
    async fn get_readiness(&self) -> Result<(), CallError<O11yError>> {
        Err(O11yError::Unavailable {}.into())
    }
}

/// Compose generated resource routes. Tenant operations fail closed until runtime configuration is supplied.
pub fn router() -> Router {
    server::router(Arc::new(Application))
}

#[cfg(test)]
mod tests {
    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode};
    use o11y_api::objects::HealthStatus;
    use o11y_api::{O11yApi as _, O11yClient};
    use spiral_contract::call::CallError;
    use tokio::net::TcpListener;
    use tower::ServiceExt as _;

    use super::router;

    #[tokio::test]
    async fn unconfigured_liveness_and_readiness_over_http() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, router()).await.unwrap() });
        let client = O11yClient::new(&format!("http://{address}")).unwrap();
        let response = client.get_health().await.unwrap();
        assert_eq!(response.status, HealthStatus::Alive);
        assert_eq!(response.version, env!("CARGO_PKG_VERSION"));
        let Err(CallError::Service(error)) = client.get_readiness().await else {
            panic!("unconfigured readiness must return the generated service error");
        };
        assert_eq!(error.status(), 503);
        server.abort();
    }

    #[tokio::test]
    async fn unconfigured_resource_routes_do_not_claim_success() {
        let response = router()
            .oneshot(
                Request::get("/api/sinks/00000000-0000-4000-8000-000000000001")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        assert!(!body.is_empty());
    }
}

#[cfg(test)]
mod testing;
