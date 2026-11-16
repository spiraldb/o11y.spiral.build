//! Delegated resource API implementation. Generated contracts own every wire object.
mod log_attributes;
mod log_columns;
mod log_summary;
use std::time::{Duration, Instant};

use arrow_array::RecordBatch;
use async_trait::async_trait;
use o11y_api::O11yApi;
use o11y_api::objects::{
    AlertRule, AlertRuleEvaluationResponse, AlertRuleId, AlertRulesResponse,
    ConfigureLogResourceColumnRequest, CreateAlertRuleRequest, CreateSinkRequest,
    DeleteAlertRuleRequest, DescribeMetricRequest, DiscoverMetricNamesRequest,
    DiscoverMetricNamesResponse, EditableSinkLifecycle, EnableMetricsRequest, EnableTracesRequest,
    Float64Bits, GetLogOtlpRequest, GetLogOtlpResponse, HealthResponse, HealthStatus,
    ListSinksRequest, LogOrder, LogResourceColumn, LogResourceColumnsResponse, LogRow,
    LogTruncation, LogsBinding as WireLogsBinding, LookupTraceRequest, MetricDefinitionResponse,
    MetricFamily, MetricOrder, MetricPoint, MetricTruncation, MetricsDestination, O11yError,
    PreviewAlertRuleRequest, PreviewAlertRuleResponse, QueryMetricInstantRequest,
    QueryMetricInstantResponse, QueryMetricRangeRequest, QueryMetricRangeResponse,
    SearchLogsRequest, SearchLogsResponse, SearchMetricPointsRequest, SearchMetricPointsResponse,
    SearchTracesRequest, SearchTracesResponse, Sink, SinkId, SinkLifecycle as WireLifecycle,
    SinkPage, SpanRow, SummarizeLogsRequest, SummarizeLogsResponse, TraceDestination, TraceOrder,
    TraceTruncation, UpdateAlertRuleRequest, UpdateSinkRequest,
};
use o11y_auth::{DelegatedAuthError, DelegatedAuthenticator, DelegatedContext};
use o11y_model::{
    ContractVersion, CurrentSink, DomainError, LOGS_PROCESSOR_V1, ProcessingRevision,
    ProjectCommitId, Signal, SignalDestination, SinkLifecycle, SinkReference, SinkRevision,
    SinkSnapshot, TableId, VersionId, WorkloadId,
};
use o11y_query::QueryHost;
use o11y_state::{LogsBinding, NamedSink, PostgresSinkDatabase};
use o11y_storage::{
    HTTP_METHOD_COLUMN, HTTP_STATUS_COLUMN, LogDetailError, LogSearchLimit, MetricPointRow,
    MetricSearchLimit, MetricSelection, ResourceStringFilter,
    SearchLogsRequest as DomainSearchRequest, SearchMetricsRequest as DomainMetricRequest,
    SearchMetricsResult, SearchTracesRequest as DomainTraceRequest, SpiralLogsSearcher,
    SpiralMetricsSearcher, SpiralTracesSearcher, StorageError,
    SummarizeLogsRequest as DomainSummaryRequest, TraceSearchLimit, TraceSelection,
    ensure_http_log_columns, http_log_column_ids, logs_schema, metrics_schema, read_log_detail,
    traces_schema,
};
use spiral::api::scandal::objects::ScandalError;
use spiral::{Error as SdkError, PublishError, ScanOptions, Table};
use spiral_contract::auth::AuthHeader;
use spiral_contract::call::CallError;
use tokio::time::{timeout, timeout_at};
use uuid::Uuid;

type ApiResult<T> = Result<T, CallError<O11yError>>;
type ControlResult<T> = Result<T, O11yError>;
const MAX_SEARCH_BYTES: usize = 4 * 1024 * 1024;
const MAX_LOG_OTLP_BYTES: usize = 4 * 1024 * 1024;
// App-owned identities for the fixed storage::logs_schema and initial OTLP projection.
// Change deliberately when those definitions change, not on each sink or retry.
const LOGS_SCHEMA_V1: Uuid = Uuid::from_u128(0x914b1e43_7696_4dbb_9b65_6137b10f753c);
const TRACES_SCHEMA_V1: Uuid = Uuid::from_u128(0x5033820e_b9a8_41f6_a061_4ee5183b1782);
const TRACES_PROCESSOR_V1: Uuid = Uuid::from_u128(0x72b875f0_0d89_4340_8f86_8675d8ebc39b);
const METRICS_SCHEMA_V1: Uuid = Uuid::from_u128(0xad721eff_bf34_4ae2_9c0b_1d073219a0e9);
const METRICS_PROCESSOR_V1: Uuid = Uuid::from_u128(0x9f20d645_588c_4fd7_81f9_d63a7cba2795);

/// One configured backend. Database lookup is never authorization: every resource request
/// builds a fresh delegated context and uses its SAME SDK connection for platform reads/writes.
pub struct ControlPlane {
    authenticator: DelegatedAuthenticator,
    database: PostgresSinkDatabase,
    query_host: Option<QueryHost>,
}
impl ControlPlane {
    pub fn new(authenticator: DelegatedAuthenticator, database: PostgresSinkDatabase) -> Self {
        Self {
            authenticator,
            database,
            query_host: None,
        }
    }
    /// Use one shared bounded host for all interactive metric requests.
    pub fn with_query_host(mut self, host: QueryHost) -> Self {
        self.query_host = Some(host);
        self
    }
    async fn context(&self, auth: &AuthHeader) -> ControlResult<DelegatedContext> {
        let context = self
            .authenticator
            .authenticate(auth)
            .await
            .map_err(auth_error)?;
        context.require_installation().map_err(auth_error)?;
        Ok(context)
    }
    async fn visible(
        &self,
        context: &DelegatedContext,
        named: NamedSink,
    ) -> ControlResult<(NamedSink, Vec<Table>)> {
        if named.sink.snapshot.installation
            != *context.require_installation().map_err(auth_error)?
        {
            return Err(not_found());
        }
        // Logs remain mandatory; every configured signal must be visible under this same user.
        configuration(&named, Signal::Logs)?;
        let mut tables = Vec::with_capacity(named.sink.snapshot.destinations.len());
        for destination in &named.sink.snapshot.destinations {
            let (binding, destination) = configuration(&named, destination.signal.clone())?;
            tables.push(self.visible_table(context, binding, destination).await?);
        }
        Ok((named, tables))
    }

    async fn visible_table(
        &self,
        context: &DelegatedContext,
        binding: &LogsBinding,
        destination: &SignalDestination,
    ) -> ControlResult<Table> {
        let client = context.client().map_err(auth_error)?;
        let project = client
            .project(&binding.project_id)
            .map_err(|_| unavailable())?;
        let head = project.branch(&binding.branch).await.map_err(sdk_error)?;
        let table = head.table(&binding.path).await.map_err(sdk_error)?;
        if table.identity().resource_id != destination.table_id.0 {
            return Err(not_found());
        }
        let metadata = client
            .tables()
            .get_version(destination.table_id.clone(), table.identity().version_id)
            .await
            .map_err(sdk_error)?;
        if metadata.project_id != binding.project_id {
            return Err(not_found());
        }
        Ok(table)
    }
    async fn authorize_write(
        &self,
        context: &DelegatedContext,
        tables: &[Table],
    ) -> ControlResult<()> {
        for table in tables {
            context
                .authorize_configuration_write(
                    TableId(table.identity().resource_id),
                    VersionId(table.identity().version_id),
                )
                .await
                .map_err(auth_error)?;
        }
        Ok(())
    }
    async fn provision(
        &self,
        context: &DelegatedContext,
        binding: &LogsBinding,
        empty: RecordBatch,
    ) -> ControlResult<Table> {
        let project = context
            .client()
            .map_err(auth_error)?
            .project(&binding.project_id)
            .map_err(|_| invalid())?;
        let head = project.branch(&binding.branch).await.map_err(sdk_error)?;
        let is_logs = empty.schema().field_with_name("log_record_proto").is_ok();
        let table = match head.table(&binding.path).await {
            Ok(table) => {
                let scan = table
                    .scan(ScanOptions {
                        limit: Some(1),
                        ..Default::default()
                    })
                    .await
                    .map_err(sdk_error)?;
                let existing = scan.schema();
                let fields = existing
                    .fields()
                    .iter()
                    .filter(|field| {
                        !is_logs
                            || !matches!(
                                field.name().as_str(),
                                HTTP_METHOD_COLUMN | HTTP_STATUS_COLUMN
                            )
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                if fields.as_slice() != empty.schema().fields().as_ref() {
                    return Err(O11yError::Conflict {});
                }
                table
            }
            Err(SdkError::NotFound(_)) => {
                let table = project.write_table(empty).await.map_err(sdk_error)?;
                let table = if is_logs {
                    ensure_http_log_columns(&table)
                        .await
                        .map_err(http_columns_error)?
                } else {
                    table
                };
                let mut commit = head.commit();
                commit
                    .create_table(&binding.path, &table)
                    .map_err(|_| unavailable())?;
                let head = commit.publish().await.map_err(publication_error)?;
                head.table(&binding.path).await.map_err(sdk_error)?
            }
            Err(error) => return Err(sdk_error(error)),
        };
        let permit = context
            .authorize_configuration_write(
                TableId(table.identity().resource_id),
                VersionId(table.identity().version_id),
            )
            .await
            .map_err(auth_error)?;
        if permit.project_id().as_str() != binding.project_id {
            return Err(not_found());
        }
        if is_logs {
            let next = ensure_http_log_columns(&table)
                .await
                .map_err(http_columns_error)?;
            if next.identity().version_id != table.identity().version_id {
                let mut commit = head.commit();
                commit.update_table(&next).map_err(|_| unavailable())?;
                commit.publish().await.map_err(publication_error)?;
            }
            return Ok(next);
        }
        Ok(table)
    }
    async fn load(
        &self,
        context: &DelegatedContext,
        id: SinkId,
    ) -> ControlResult<(NamedSink, Vec<Table>)> {
        let store = self
            .database
            .installation(context.require_installation().map_err(auth_error)?.clone());
        let named = store.named(id).await.map_err(state_error)?;
        self.visible(context, named).await
    }
    async fn existing_creation(
        &self,
        context: &DelegatedContext,
        named: NamedSink,
        request: &CreateSinkRequest,
    ) -> ControlResult<Sink> {
        if named.sink.snapshot.installation
            != *context.require_installation().map_err(auth_error)?
        {
            return Err(not_found());
        }
        let (named, table) = self.visible(context, named).await?;
        self.authorize_write(context, &table).await?;
        let (binding, _) = configuration(&named, Signal::Logs)?;
        let mut old = named
            .sink
            .snapshot
            .allowed_producer_ids
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        old.sort();
        let mut proposed = request.allowed_producer_ids.clone();
        proposed.sort();
        if named.name != request.name || binding.project_id != request.project_id || old != proposed
        {
            return Err(O11yError::Conflict {});
        }
        to_wire(named)
    }
}

impl ControlPlane {
    async fn get_health_inner(&self) -> ControlResult<HealthResponse> {
        Ok(HealthResponse {
            status: HealthStatus::Alive,
            version: env!("CARGO_PKG_VERSION").into(),
        })
    }
    async fn get_sink_inner(
        &self,
        auth_header: AuthHeader,
        sink_id: SinkId,
    ) -> ControlResult<Sink> {
        let context = self.context(&auth_header).await?;
        let (named, _) = self.load(&context, sink_id).await?;
        to_wire(named)
    }
    async fn list_sinks_inner(
        &self,
        auth_header: AuthHeader,
        request: ListSinksRequest,
    ) -> ControlResult<SinkPage> {
        let context = self.context(&auth_header).await?;
        let page_size = request.page_size.unwrap_or(50);
        if !(1..=100).contains(&page_size) {
            return Err(invalid());
        }
        let mut after = request
            .page_token
            .map(|token| Uuid::parse_str(&token).map(SinkId).map_err(|_| invalid()))
            .transpose()?;
        // Continuations recheck the previously visible resource; no hidden-ID cursor shortcut.
        if let Some(id) = &after {
            self.load(&context, id.clone()).await?;
        }
        let store = self
            .database
            .installation(context.require_installation().map_err(auth_error)?.clone());
        let mut visible = Vec::new();
        loop {
            let page = store
                .list_page(after.clone(), 101)
                .await
                .map_err(state_error)?;
            let has_more = page.len() == 101;
            if let Some(last) = page.last() {
                after = Some(last.sink.snapshot.reference.id.clone());
            }
            for named in page {
                match self.visible(&context, named).await {
                    Ok((named, _)) => {
                        if visible.len() == page_size as usize {
                            return Ok(SinkPage {
                                next_page_token: visible
                                    .last()
                                    .map(|sink: &Sink| sink.id.to_string()),
                                sinks: visible,
                            });
                        }
                        visible.push(to_wire(named)?);
                    }
                    Err(error) if is_not_found(&error) => {}
                    Err(error) => return Err(error),
                }
            }
            if !has_more {
                return Ok(SinkPage {
                    sinks: visible,
                    next_page_token: None,
                });
            }
        }
    }
    async fn update_sink_inner(
        &self,
        auth_header: AuthHeader,
        sink_id: SinkId,
        request: UpdateSinkRequest,
    ) -> ControlResult<Sink> {
        let context = self.context(&auth_header).await?;
        validate_input(&request.name, &request.allowed_producer_ids)?;
        let lifecycle = match request.lifecycle {
            EditableSinkLifecycle::Active => SinkLifecycle::Active,
            EditableSinkLifecycle::Suspended => SinkLifecycle::Suspended,
            _ => return Err(invalid()),
        };
        let (mut named, table) = self.load(&context, sink_id).await?;
        self.authorize_write(&context, &table).await?;
        if named.sink.snapshot.reference.revision != request.expected_revision {
            return Err(O11yError::Conflict {});
        }
        let old_producers = &named.sink.snapshot.allowed_producer_ids;
        let has_no_producer_additions = request
            .allowed_producer_ids
            .iter()
            .all(|producer| old_producers.iter().any(|old| old.as_ref() == producer));
        let restricts_admission = has_no_producer_additions
            && (lifecycle == SinkLifecycle::Suspended
                || (named.sink.lifecycle == SinkLifecycle::Active
                    && request.allowed_producer_ids.len() < old_producers.len()));
        // A suspension or producer removal must remain available during a storage outage.
        // Reactivation and any producer addition still require ordinary schema reconciliation.
        if !restricts_admission {
            let table = self.reconcile_http_columns(&context, &named).await?;
            named.http_column_ids = Some(
                http_log_column_ids(&table.schema_definition().await.map_err(sdk_error)?)
                    .map_err(http_columns_error)?,
            );
        }
        named.name = request.name;
        named.sink.snapshot.allowed_producer_ids = request
            .allowed_producer_ids
            .into_iter()
            .map(WorkloadId::from)
            .collect();
        named.sink.lifecycle = lifecycle;
        let store = self
            .database
            .installation(context.require_installation().map_err(auth_error)?.clone());
        to_wire(store.replace(named).await.map_err(state_error)?)
    }
    async fn create_sink_inner(
        &self,
        auth_header: AuthHeader,
        sink_id: SinkId,
        request: CreateSinkRequest,
    ) -> ControlResult<Sink> {
        let context = self.context(&auth_header).await?;
        validate_input(&request.name, &request.allowed_producer_ids)?;
        if request.project_id.is_empty() || request.project_id.len() > 256 {
            return Err(invalid());
        }
        match self.database.directory().named(sink_id.clone()).await {
            Ok(named) => return self.existing_creation(&context, named, &request).await,
            Err(DomainError::NotFound) => {}
            Err(error) => return Err(state_error(error)),
        }
        let scope = context.require_installation().map_err(auth_error)?.clone();
        let path = format!("o11y_{}_logs", sink_id.0.simple());
        let binding =
            LogsBinding::new(request.project_id.clone(), "main", path).map_err(|_| invalid())?;
        let table = self
            .provision(&context, &binding, RecordBatch::new_empty(logs_schema()))
            .await?;
        let http_column_ids = Some(
            http_log_column_ids(&table.schema_definition().await.map_err(sdk_error)?)
                .map_err(http_columns_error)?,
        );
        let named = NamedSink {
            http_column_ids,
            log_resource_columns: vec![],
            traces_binding: None,
            metrics_binding: None,
            name: request.name.clone(),
            logs_binding: Some(binding),
            sink: CurrentSink {
                lifecycle: SinkLifecycle::Active,
                snapshot: SinkSnapshot {
                    version: ContractVersion::V1,
                    reference: SinkReference {
                        id: sink_id.clone(),
                        revision: SinkRevision(1.into()),
                    },
                    installation: scope.clone(),
                    destinations: vec![SignalDestination {
                        signal: Signal::Logs,
                        table_id: TableId(table.identity().resource_id),
                        processing: ProcessingRevision {
                            schema: LOGS_SCHEMA_V1,
                            processor: LOGS_PROCESSOR_V1,
                        },
                    }],
                    allowed_producer_ids: request
                        .allowed_producer_ids
                        .iter()
                        .cloned()
                        .map(WorkloadId::from)
                        .collect(),
                },
            },
        };
        let store = self.database.installation(scope);
        match store.create(named.clone()).await {
            Ok(()) => to_wire(named),
            Err(DomainError::Conflict) => {
                self.existing_creation(
                    &context,
                    store.named(sink_id).await.map_err(state_error)?,
                    &request,
                )
                .await
            }
            Err(error) => Err(state_error(error)),
        }
    }
    async fn enable_signal_inner(
        &self,
        auth: AuthHeader,
        id: SinkId,
        expected_revision: SinkRevision,
        signal: Signal,
    ) -> ControlResult<Sink> {
        let context = self.context(&auth).await?;
        let (mut named, tables) = self.load(&context, id.clone()).await?;
        self.authorize_write(&context, &tables).await?;
        if named.binding(&signal).is_some() {
            if named.sink.snapshot.reference.revision == expected_revision {
                return to_wire(named);
            }
            // An ambiguous enable retry is exact only if removing that single addition restores
            // the complete previous configuration. Later edits or another enable must conflict.
            if expected_revision.0.0.checked_add(1)
                == Some(named.sink.snapshot.reference.revision.0.0)
            {
                let previous = self
                    .database
                    .directory()
                    .retained_named(SinkReference {
                        id,
                        revision: expected_revision.clone(),
                    })
                    .await
                    .map_err(state_error)?;
                let mut previous_candidate = named.clone();
                *optional_binding_mut(&mut previous_candidate, &signal)? = None;
                previous_candidate
                    .sink
                    .snapshot
                    .destinations
                    .retain(|destination| destination.signal != signal);
                previous_candidate.sink.snapshot.reference.revision = expected_revision;
                if previous_candidate == previous {
                    return to_wire(named);
                }
            }
            return Err(O11yError::Conflict {});
        }
        if named.sink.snapshot.reference.revision != expected_revision {
            return Err(O11yError::Conflict {});
        }
        let (suffix, empty, processing) = match signal {
            Signal::Traces => (
                "spans",
                RecordBatch::new_empty(traces_schema()),
                ProcessingRevision {
                    schema: TRACES_SCHEMA_V1,
                    processor: TRACES_PROCESSOR_V1,
                },
            ),
            Signal::Metrics => (
                "points",
                RecordBatch::new_empty(metrics_schema()),
                ProcessingRevision {
                    schema: METRICS_SCHEMA_V1,
                    processor: METRICS_PROCESSOR_V1,
                },
            ),
            _ => return Err(invalid()),
        };
        let (logs, _) = configuration(&named, Signal::Logs)?;
        let binding = LogsBinding::new(
            logs.project_id.clone(),
            logs.branch.clone(),
            format!("o11y_{}_{suffix}", id.0.simple()),
        )
        .map_err(|_| invalid())?;
        let table = self.provision(&context, &binding, empty).await?;
        *optional_binding_mut(&mut named, &signal)? = Some(binding);
        named.sink.snapshot.destinations.push(SignalDestination {
            signal,
            table_id: TableId(table.identity().resource_id),
            processing,
        });
        let store = self
            .database
            .installation(context.require_installation().map_err(auth_error)?.clone());
        to_wire(store.replace(named).await.map_err(state_error)?)
    }
    async fn metric_points_inner(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: SearchMetricPointsRequest,
    ) -> ControlResult<SearchMetricPointsResponse> {
        let request = metric_request(request)?;
        let context = self.context(&auth).await?;
        let (named, _) = self.load(&context, id).await?;
        let (binding, destination) = configuration(&named, Signal::Metrics)?;
        let project = context
            .client()
            .map_err(auth_error)?
            .project(&binding.project_id)
            .map_err(|_| unavailable())?;
        let searcher = SpiralMetricsSearcher::new(
            project,
            binding.branch.clone(),
            binding.path.clone(),
            context.require_installation().map_err(auth_error)?.clone(),
            destination.table_id.clone(),
        )
        .map_err(domain_error)?;
        metric_response(
            searcher
                .search(&named.sink.snapshot, request)
                .await
                .map_err(domain_error)?,
        )
    }
    async fn traces_inner(
        &self,
        auth: AuthHeader,
        id: SinkId,
        selection: TraceSelection,
        limit: Option<i32>,
    ) -> ControlResult<SearchTracesResponse> {
        let context = self.context(&auth).await?;
        let (named, _) = self.load(&context, id).await?;
        let (binding, destination) = configuration(&named, Signal::Traces)?;
        let project = context
            .client()
            .map_err(auth_error)?
            .project(&binding.project_id)
            .map_err(|_| unavailable())?;
        let searcher = SpiralTracesSearcher::new(
            project,
            binding.branch.clone(),
            binding.path.clone(),
            context.require_installation().map_err(auth_error)?.clone(),
            destination.table_id.clone(),
        )
        .map_err(domain_error)?;
        let result = searcher
            .search(
                &named.sink.snapshot,
                DomainTraceRequest {
                    selection,
                    max_spans: usize::try_from(limit.unwrap_or(200)).map_err(|_| invalid())?,
                    max_response_bytes: MAX_SEARCH_BYTES,
                    deadline: Instant::now() + Duration::from_secs(20),
                },
            )
            .await
            .map_err(domain_error)?;
        let mut response = SearchTracesResponse {
            table_id: result.table_id.0,
            version_id: result.version_id.0,
            order: TraceOrder::Stored,
            spans: Vec::new(),
            truncation: result.truncation.map(|v| match v {
                TraceSearchLimit::Spans => TraceTruncation::Spans,
                TraceSearchLimit::ResponseBytes => TraceTruncation::ResponseBytes,
            }),
        };
        let mut bytes = serde_json::to_vec(&response)
            .map_err(|_| unavailable())?
            .len();
        for span in result.spans {
            let span = SpanRow {
                trace_id: hex_id(&span.trace_id),
                span_id: hex_id(&span.span_id),
                parent_span_id: hex_id(&span.parent_span_id),
                start_time_unix_nano: span.start_time_unix_nanos.into(),
                end_time_unix_nano: span.end_time_unix_nanos.into(),
                ingested_at_unix_nano: span.ingested_at_unix_nanos.into(),
                name: span.name,
                kind: span.kind,
                service_name: span.service_name,
                status_code: span.status_code,
                status_message: span.status_message,
                flags: span.flags,
            };
            let cost = serde_json::to_vec(&span).map_err(|_| unavailable())?.len()
                + usize::from(!response.spans.is_empty());
            if bytes + cost > MAX_SEARCH_BYTES - 256 {
                response.truncation = Some(TraceTruncation::ResponseBytes);
                break;
            }
            bytes += cost;
            response.spans.push(span);
        }
        if serde_json::to_vec(&response)
            .map_err(|_| unavailable())?
            .len()
            > MAX_SEARCH_BYTES
        {
            return Err(unavailable());
        }
        Ok(response)
    }
    async fn get_log_otlp_inner(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: GetLogOtlpRequest,
    ) -> ControlResult<GetLogOtlpResponse> {
        let commit = ProjectCommitId::new(request.commit_id).map_err(|_| invalid())?;
        let deadline = Instant::now() + Duration::from_secs(20);
        timeout_at(deadline.into(), async {
            let context = self.context(&auth).await?;
            let (named, _) = self.load(&context, id).await?;
            let sink = &named.sink.snapshot.reference.id;
            let (binding, destination) = configuration(&named, Signal::Logs)?;
            let project = context
                .client()
                .map_err(auth_error)?
                .project(&binding.project_id)
                .map_err(|_| unavailable())?;
            // Resolve the configured path through Catalog. Arbor may know a prepared
            // version even if the writer never published it.
            let table = project
                .snapshot_at(commit)
                .table(&binding.path)
                .await
                .map_err(sdk_error)?;
            let identity = table.identity();
            if identity.resource_id != destination.table_id.0
                || identity.version_id != request.version_id
            {
                return Err(not_found());
            }

            let detail = read_log_detail(&table, sink, request.row_id.0, deadline)
                .await
                .map_err(|error| match error {
                    LogDetailError::NotFound => not_found(),
                    LogDetailError::Unavailable => unavailable(),
                    LogDetailError::DeadlineExceeded => O11yError::DeadlineExceeded {},
                    LogDetailError::ResponseTooLarge => O11yError::QueryBudgetExceeded {},
                })?;
            let response = GetLogOtlpResponse {
                record: detail.record,
                resource: detail.resource,
                scope: detail.scope,
                resource_schema_url: detail.resource_schema_url,
                scope_schema_url: detail.scope_schema_url,
            };
            if serde_json::to_vec(&response)
                .map_err(|_| unavailable())?
                .len()
                > MAX_LOG_OTLP_BYTES
            {
                return Err(O11yError::QueryBudgetExceeded {});
            }
            Ok(response)
        })
        .await
        .map_err(|_| O11yError::DeadlineExceeded {})?
    }
    async fn search_logs_inner(
        &self,
        auth_header: AuthHeader,
        sink_id: SinkId,
        request: SearchLogsRequest,
    ) -> ControlResult<SearchLogsResponse> {
        let request = log_request(request)?;
        self.search_logs_with_deadline(auth_header, sink_id, request)
            .await
    }
    async fn search_logs_with_deadline(
        &self,
        auth_header: AuthHeader,
        sink_id: SinkId,
        request: DomainSearchRequest,
    ) -> ControlResult<SearchLogsResponse> {
        timeout_at(request.deadline.into(), async {
            let context = self.context(&auth_header).await?;
            let (named, _) = self.load(&context, sink_id).await?;
            let (binding, destination) = configuration(&named, Signal::Logs)?;
            let project = context
                .client()
                .map_err(auth_error)?
                .project(&binding.project_id)
                .map_err(|_| unavailable())?;
            let resource_columns = named
                .log_resource_columns
                .iter()
                .map(|column| LogResourceColumn {
                    column_name: column.column_name.clone(),
                    attribute_key: column.attribute_key.clone(),
                })
                .collect::<Vec<_>>();
            // Definitions can contain sixteen escaped 1 KiB keys. Reserve their actual
            // JSON size before the storage adapter copies bounded row values.
            let mut request = request;
            request.max_response_bytes = request
                .max_response_bytes
                .checked_sub(
                    serde_json::to_vec(&resource_columns)
                        .map_err(|_| unavailable())?
                        .len(),
                )
                .ok_or_else(unavailable)?;
            let searcher = SpiralLogsSearcher::new(
                project,
                binding.branch.clone(),
                binding.path.clone(),
                context.require_installation().map_err(auth_error)?.clone(),
                destination.table_id.clone(),
            )
            .map_err(domain_error)?
            .with_http_column_ids(named.http_column_ids)
            .and_then(|searcher| {
                searcher.with_resource_promotions(named.log_resource_columns.clone())
            })
            .map_err(domain_error)?;
            let result = searcher
                .search(&named.sink.snapshot, request)
                .await
                .map_err(domain_error)?;
            let mut response = SearchLogsResponse {
                sink_revision: named.sink.snapshot.reference.revision.clone(),
                resource_columns,
                table_id: result.table_id.0,
                version_id: result.version_id.0,
                commit_id: result.catalog_commit_id.as_uuid(),
                order: LogOrder::Stored,
                http_columns_available: result.http_columns_available,
                rows: Vec::new(),
                truncation: result.truncation.map(|value| match value {
                    LogSearchLimit::Rows => LogTruncation::Rows,
                    LogSearchLimit::ResponseBytes => LogTruncation::ResponseBytes,
                }),
            };
            let mut bytes = serde_json::to_vec(&response)
                .map_err(|_| unavailable())?
                .len();
            for row in result.rows {
                let row = LogRow {
                    row_id: row.row_id.into(),
                    sink_revision: SinkRevision(row.sink_revision.into()),
                    http_method: row.http_method,
                    http_status_code: row.http_status_code.map(Into::into),
                    resource_values: row.resource_values,
                    attribute_values: row
                        .attribute_values
                        .into_iter()
                        .map(log_attributes::value)
                        .collect(),
                    time_unix_nano: row.time_unix_nanos.into(),
                    observed_time_unix_nano: row.observed_time_unix_nanos.into(),
                    ingested_at_unix_nano: row.ingested_at_unix_nanos.into(),
                    severity_number: row.severity_number,
                    severity_text: row.severity_text,
                    body_text: row.body_text,
                    service_name: row.service_name,
                    trace_id: hex_id(&row.trace_id),
                    span_id: hex_id(&row.span_id),
                    flags: row.flags,
                    event_name: row.event_name,
                };
                let cost = serde_json::to_vec(&row).map_err(|_| unavailable())?.len()
                    + usize::from(!response.rows.is_empty());
                if bytes + cost > MAX_SEARCH_BYTES - 256 {
                    response.truncation = Some(LogTruncation::ResponseBytes);
                    break;
                }
                bytes += cost;
                response.rows.push(row);
            }
            if serde_json::to_vec(&response)
                .map_err(|_| unavailable())?
                .len()
                > MAX_SEARCH_BYTES
            {
                return Err(unavailable());
            }
            Ok(response)
        })
        .await
        .map_err(|_| domain_error(DomainError::DeadlineExceeded))?
    }
    async fn summarize_logs_inner(
        &self,
        auth_header: AuthHeader,
        sink_id: SinkId,
        request: SummarizeLogsRequest,
    ) -> ControlResult<SummarizeLogsResponse> {
        let request = log_summary::request(request)?;
        timeout_at(request.deadline.into(), async {
            let context = self.context(&auth_header).await?;
            let (named, _) = self.load(&context, sink_id).await?;
            let (binding, destination) = configuration(&named, Signal::Logs)?;
            let project = context
                .client()
                .map_err(auth_error)?
                .project(&binding.project_id)
                .map_err(|_| unavailable())?;
            let summary = SpiralLogsSearcher::new(
                project,
                binding.branch.clone(),
                binding.path.clone(),
                context.require_installation().map_err(auth_error)?.clone(),
                destination.table_id.clone(),
            )
            .map_err(domain_error)?
            .with_http_column_ids(named.http_column_ids)
            .and_then(|searcher| {
                searcher.with_resource_promotions(named.log_resource_columns.clone())
            })
            .map_err(domain_error)?
            .summarize(&named.sink.snapshot, request)
            .await
            .map_err(domain_error)?;
            Ok(log_summary::response(
                named.sink.snapshot.reference.revision.clone(),
                summary,
            ))
        })
        .await
        .map_err(|_| domain_error(DomainError::DeadlineExceeded))?
    }
}

#[async_trait]
impl O11yApi for ControlPlane {
    async fn get_browser_session(
        &self,
        auth: AuthHeader,
    ) -> ApiResult<o11y_api::objects::BrowserSession> {
        let context = self
            .authenticator
            .authenticate(&auth)
            .await
            .map_err(auth_error)?;
        Ok(o11y_api::objects::BrowserSession {
            user_id: context.user_id().to_string(),
            organization_id: context.organization_id().to_string(),
            expires_at: (context.expires_at_unix_nanos() / 1_000_000_000).into(),
        })
    }
    async fn restore_browser_session(
        &self,
        auth: AuthHeader,
    ) -> ApiResult<o11y_api::objects::BrowserSession> {
        self.get_browser_session(auth).await
    }
    async fn end_browser_session(&self) -> ApiResult<()> {
        Err(O11yError::Unavailable {}.into())
    }

    async fn create_alert_rule(
        &self,
        auth: AuthHeader,
        id: AlertRuleId,
        request: CreateAlertRuleRequest,
    ) -> Result<AlertRule, CallError<O11yError>> {
        self.create_alert_rule_inner(auth, id, request)
            .await
            .map_err(Into::into)
    }
    async fn get_alert_rule(
        &self,
        auth: AuthHeader,
        id: AlertRuleId,
    ) -> Result<AlertRule, CallError<O11yError>> {
        self.get_alert_rule_inner(auth, id)
            .await
            .map_err(Into::into)
    }
    async fn update_alert_rule(
        &self,
        auth: AuthHeader,
        id: AlertRuleId,
        request: UpdateAlertRuleRequest,
    ) -> Result<AlertRule, CallError<O11yError>> {
        self.update_alert_rule_inner(auth, id, request)
            .await
            .map_err(Into::into)
    }
    async fn delete_alert_rule(
        &self,
        auth: AuthHeader,
        id: AlertRuleId,
        request: DeleteAlertRuleRequest,
    ) -> Result<(), CallError<O11yError>> {
        self.delete_alert_rule_inner(auth, id, request)
            .await
            .map_err(Into::into)
    }
    async fn list_alert_rules(
        &self,
        auth: AuthHeader,
        id: SinkId,
    ) -> Result<AlertRulesResponse, CallError<O11yError>> {
        self.list_alert_rules_inner(auth, id)
            .await
            .map_err(Into::into)
    }
    async fn get_alert_rule_evaluation(
        &self,
        auth: AuthHeader,
        id: AlertRuleId,
    ) -> Result<AlertRuleEvaluationResponse, CallError<O11yError>> {
        self.get_alert_rule_evaluation_inner(auth, id)
            .await
            .map_err(Into::into)
    }
    async fn preview_alert_rule(
        &self,
        auth: AuthHeader,
        id: AlertRuleId,
        request: PreviewAlertRuleRequest,
    ) -> Result<PreviewAlertRuleResponse, CallError<O11yError>> {
        self.preview_alert_rule_inner(auth, id, request)
            .await
            .map_err(Into::into)
    }
    async fn query_metric_instant(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: QueryMetricInstantRequest,
    ) -> Result<QueryMetricInstantResponse, CallError<O11yError>> {
        timeout(
            Duration::from_secs(25),
            self.query_metric_instant_inner(auth, id, request),
        )
        .await
        .map_err(|_| CallError::from(O11yError::DeadlineExceeded {}))?
        .map_err(Into::into)
    }
    async fn list_log_resource_columns(
        &self,
        auth: AuthHeader,
        id: SinkId,
    ) -> ApiResult<LogResourceColumnsResponse> {
        self.list_log_resource_columns_inner(auth, id)
            .await
            .map_err(Into::into)
    }
    async fn configure_log_resource_column(
        &self,
        auth: AuthHeader,
        id: SinkId,
        column_name: String,
        request: ConfigureLogResourceColumnRequest,
    ) -> ApiResult<LogResourceColumnsResponse> {
        self.configure_log_resource_column_inner(auth, id, column_name, request)
            .await
            .map_err(Into::into)
    }
    async fn discover_metric_names(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: DiscoverMetricNamesRequest,
    ) -> ApiResult<DiscoverMetricNamesResponse> {
        self.discover_metric_names_inner(auth, id, request)
            .await
            .map_err(Into::into)
    }
    async fn describe_metric(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: DescribeMetricRequest,
    ) -> ApiResult<MetricDefinitionResponse> {
        self.describe_metric_inner(auth, id, request)
            .await
            .map_err(Into::into)
    }
    async fn query_metric_range(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: QueryMetricRangeRequest,
    ) -> ApiResult<QueryMetricRangeResponse> {
        self.query_metric_range_inner(auth, id, request)
            .await
            .map_err(Into::into)
    }
    async fn enable_metrics(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: EnableMetricsRequest,
    ) -> ApiResult<Sink> {
        self.enable_signal_inner(auth, id, request.expected_revision, Signal::Metrics)
            .await
            .map_err(Into::into)
    }
    async fn search_metric_points(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: SearchMetricPointsRequest,
    ) -> ApiResult<SearchMetricPointsResponse> {
        self.metric_points_inner(auth, id, request)
            .await
            .map_err(Into::into)
    }
    async fn enable_traces(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: EnableTracesRequest,
    ) -> ApiResult<Sink> {
        self.enable_signal_inner(auth, id, request.expected_revision, Signal::Traces)
            .await
            .map_err(Into::into)
    }
    async fn lookup_trace(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: LookupTraceRequest,
    ) -> ApiResult<SearchTracesResponse> {
        let trace_id = parse_trace_id(&request.trace_id).map_err(CallError::from)?;
        self.traces_inner(auth, id, TraceSelection::TraceId(trace_id), request.limit)
            .await
            .map_err(Into::into)
    }
    async fn search_traces(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: SearchTracesRequest,
    ) -> ApiResult<SearchTracesResponse> {
        self.traces_inner(
            auth,
            id,
            TraceSelection::Window {
                start_time_unix_nanos: request.start_time_unix_nano.0,
                end_time_unix_nanos: request.end_time_unix_nano.0,
                service_name: request.service_name,
            },
            request.limit,
        )
        .await
        .map_err(Into::into)
    }
    async fn get_health(&self) -> ApiResult<HealthResponse> {
        self.get_health_inner().await.map_err(Into::into)
    }
    async fn get_readiness(&self) -> ApiResult<()> {
        self.database
            .check_readiness()
            .await
            .map_err(|_| unavailable().into())
    }
    async fn get_sink(&self, auth: AuthHeader, id: SinkId) -> ApiResult<Sink> {
        self.get_sink_inner(auth, id).await.map_err(Into::into)
    }
    async fn list_sinks(&self, auth: AuthHeader, request: ListSinksRequest) -> ApiResult<SinkPage> {
        self.list_sinks_inner(auth, request)
            .await
            .map_err(Into::into)
    }
    async fn update_sink(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: UpdateSinkRequest,
    ) -> ApiResult<Sink> {
        self.update_sink_inner(auth, id, request)
            .await
            .map_err(Into::into)
    }
    async fn create_sink(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: CreateSinkRequest,
    ) -> ApiResult<Sink> {
        self.create_sink_inner(auth, id, request)
            .await
            .map_err(Into::into)
    }
    async fn get_log_otlp(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: GetLogOtlpRequest,
    ) -> ApiResult<GetLogOtlpResponse> {
        self.get_log_otlp_inner(auth, id, request)
            .await
            .map_err(Into::into)
    }
    async fn search_logs(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: SearchLogsRequest,
    ) -> ApiResult<SearchLogsResponse> {
        self.search_logs_inner(auth, id, request)
            .await
            .map_err(Into::into)
    }
    async fn summarize_logs(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: SummarizeLogsRequest,
    ) -> ApiResult<SummarizeLogsResponse> {
        self.summarize_logs_inner(auth, id, request)
            .await
            .map_err(Into::into)
    }
}

fn configuration(
    named: &NamedSink,
    signal: Signal,
) -> ControlResult<(&LogsBinding, &SignalDestination)> {
    if !matches!(
        named.sink.lifecycle,
        SinkLifecycle::Active | SinkLifecycle::Suspended
    ) || named
        .sink
        .snapshot
        .destinations
        .iter()
        .any(|d| !matches!(d.signal, Signal::Logs | Signal::Traces | Signal::Metrics))
    {
        return Err(not_found());
    }
    let destination = named
        .sink
        .snapshot
        .destinations
        .iter()
        .find(|d| d.signal == signal)
        .ok_or_else(not_found)?;
    let binding = named.binding(&signal).ok_or_else(not_found)?;
    binding.validate().map_err(|_| not_found())?;
    Ok((binding, destination))
}
fn optional_binding_mut<'a>(
    named: &'a mut NamedSink,
    signal: &Signal,
) -> ControlResult<&'a mut Option<LogsBinding>> {
    match signal {
        Signal::Traces => Ok(&mut named.traces_binding),
        Signal::Metrics => Ok(&mut named.metrics_binding),
        _ => Err(invalid()),
    }
}
fn metric_request(request: SearchMetricPointsRequest) -> ControlResult<DomainMetricRequest> {
    let selection = match (request.metric_name, request.series_key) {
        (Some(name), None) => MetricSelection::Name(name),
        (None, Some(key)) => {
            if key.len() > 128 * 1024
                || key.len() % 2 != 0
                || !key
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            {
                return Err(invalid());
            }
            let bytes = key
                .as_bytes()
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| {
                    // Both bytes are already checked lowercase ASCII hex.
                    let nibble = |value: u8| {
                        if value <= b'9' {
                            value - b'0'
                        } else {
                            value - b'a' + 10
                        }
                    };
                    nibble(pair[0]) * 16 + nibble(pair[1])
                })
                .collect();
            MetricSelection::SeriesKey(bytes)
        }
        _ => return Err(invalid()),
    };
    let request = DomainMetricRequest {
        selection,
        start_time_unix_nanos: request.start_time_unix_nano.0,
        end_time_unix_nanos: request.end_time_unix_nano.0,
        service_name: request.service_name,
        max_points: usize::try_from(request.limit.unwrap_or(200)).map_err(|_| invalid())?,
        max_response_bytes: MAX_SEARCH_BYTES,
        deadline: Instant::now() + Duration::from_secs(20),
    };
    request.validate().map_err(domain_error)?;
    Ok(request)
}
fn metric_point(row: MetricPointRow) -> ControlResult<MetricPoint> {
    Ok(MetricPoint {
        metric_name: row.metric_name,
        unit: row.unit,
        description: row.description,
        family: match row.family {
            0 => MetricFamily::Gauge,
            1 => MetricFamily::Sum,
            2 => MetricFamily::Histogram,
            3 => MetricFamily::ExponentialHistogram,
            4 => MetricFamily::Summary,
            _ => return Err(unavailable()),
        },
        aggregation_temporality: row.aggregation_temporality,
        is_monotonic: row.is_monotonic,
        start_time_unix_nano: row.start_time_unix_nano.into(),
        time_unix_nano: row.time_unix_nano.into(),
        ingested_at_unix_nano: row.ingested_at_unix_nano.into(),
        service_name: row.service_name,
        flags: row.flags,
        value_int: row.value_int.map(Into::into),
        value_double_bits: row
            .value_double
            .map(|value| Float64Bits(value.to_bits().into())),
        count: row.count.map(Into::into),
        sum_bits: row.sum.map(|value| Float64Bits(value.to_bits().into())),
        min_bits: row.min.map(|value| Float64Bits(value.to_bits().into())),
        max_bits: row.max.map(|value| Float64Bits(value.to_bits().into())),
        series_key: hex_id(&row.series_key),
    })
}
fn metric_response(result: SearchMetricsResult) -> ControlResult<SearchMetricPointsResponse> {
    let mut response = SearchMetricPointsResponse {
        table_id: result.table_id.0,
        version_id: result.version_id.0,
        order: MetricOrder::Stored,
        points: Vec::new(),
        truncation: result.truncation.map(|value| match value {
            MetricSearchLimit::Points => MetricTruncation::Points,
            MetricSearchLimit::ResponseBytes => MetricTruncation::ResponseBytes,
        }),
    };
    let mut bytes = serde_json::to_vec(&response)
        .map_err(|_| unavailable())?
        .len();
    for point in result.points {
        let point = metric_point(point)?;
        let cost = serde_json::to_vec(&point).map_err(|_| unavailable())?.len()
            + usize::from(!response.points.is_empty());
        if bytes + cost > MAX_SEARCH_BYTES - 256 {
            response.truncation = Some(MetricTruncation::ResponseBytes);
            break;
        }
        bytes += cost;
        response.points.push(point);
    }
    if serde_json::to_vec(&response)
        .map_err(|_| unavailable())?
        .len()
        > MAX_SEARCH_BYTES
    {
        return Err(unavailable());
    }
    Ok(response)
}
fn log_request(request: SearchLogsRequest) -> ControlResult<DomainSearchRequest> {
    let trace_id = request
        .trace_id
        .as_deref()
        .map(parse_trace_id)
        .transpose()?;
    let span_id = request
        .span_id
        .as_deref()
        .map(parse_hex_id::<8>)
        .transpose()?;
    let request = DomainSearchRequest {
        start_time_unix_nanos: request.start_time_unix_nano.0,
        end_time_unix_nanos: request.end_time_unix_nano.0,
        service_name: request.service_name,
        http_method: request.http_method,
        http_status_code: request.http_status_code.map(|value| value.0),

        minimum_severity: request.minimum_severity,
        body_contains: request.body_contains,
        resource_filters: request
            .resource_filters
            .unwrap_or_default()
            .into_iter()
            .map(|filter| ResourceStringFilter {
                column_name: filter.column_name,
                value: filter.value,
            })
            .collect(),
        attribute_filters: log_attributes::filters(request.attribute_filters)?,
        attribute_columns: log_attributes::columns(request.attribute_columns)?,
        trace_id,
        span_id,
        max_rows: usize::try_from(request.limit.unwrap_or(200)).map_err(|_| invalid())?,
        max_response_bytes: MAX_SEARCH_BYTES,
        deadline: Instant::now() + Duration::from_secs(20),
    };
    request.validate().map_err(domain_error)?;
    Ok(request)
}
fn parse_trace_id(value: &str) -> ControlResult<[u8; 16]> {
    parse_hex_id(value)
}
fn parse_hex_id<const N: usize>(value: &str) -> ControlResult<[u8; N]> {
    if value.len() != N * 2 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    let mut id = [0; N];
    for (index, byte) in id.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16).map_err(|_| invalid())?;
    }
    if id == [0; N] {
        return Err(invalid());
    }
    Ok(id)
}
fn to_wire(named: NamedSink) -> ControlResult<Sink> {
    let (binding, destination) = configuration(&named, Signal::Logs)?;
    let traces = if named.traces_binding.is_some() {
        let (binding, destination) = configuration(&named, Signal::Traces)?;
        Some(TraceDestination {
            table_id: destination.table_id.0,
            binding: WireLogsBinding {
                project_id: binding.project_id.clone(),
                branch: binding.branch.clone(),
                path: binding.path.clone(),
            },
        })
    } else {
        None
    };
    let metrics = if named.metrics_binding.is_some() {
        let (binding, destination) = configuration(&named, Signal::Metrics)?;
        Some(MetricsDestination {
            table_id: destination.table_id.0,
            binding: WireLogsBinding {
                project_id: binding.project_id.clone(),
                branch: binding.branch.clone(),
                path: binding.path.clone(),
            },
        })
    } else {
        None
    };
    Ok(Sink {
        metrics,
        id: named.sink.snapshot.reference.id.clone(),
        name: named.name.clone(),
        revision: named.sink.snapshot.reference.revision.clone(),
        lifecycle: match named.sink.lifecycle {
            SinkLifecycle::Active => WireLifecycle::Active,
            SinkLifecycle::Suspended => WireLifecycle::Suspended,
            _ => return Err(not_found()),
        },
        traces,
        logs_table_id: destination.table_id.0,
        logs_binding: WireLogsBinding {
            project_id: binding.project_id.clone(),
            branch: binding.branch.clone(),
            path: binding.path.clone(),
        },
        allowed_producer_ids: named
            .sink
            .snapshot
            .allowed_producer_ids
            .iter()
            .map(ToString::to_string)
            .collect(),
    })
}
fn validate_input(name: &str, producers: &[String]) -> ControlResult<()> {
    if name.trim().is_empty()
        || name.len() > 256
        || name.chars().any(char::is_control)
        || producers.len() > 64
        || producers.iter().enumerate().any(|(index, id)| {
            !id.starts_with("work_")
                || id.len() <= 5
                || id.len() > 256
                || id.chars().any(|v| v.is_whitespace() || v.is_control())
                || producers[..index].contains(id)
        })
    {
        return Err(invalid());
    }
    Ok(())
}
fn hex_id(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(char::from(DIGITS[(byte >> 4) as usize]));
        output.push(char::from(DIGITS[(byte & 15) as usize]));
    }
    output
}
fn is_not_found(error: &O11yError) -> bool {
    matches!(error, O11yError::NotFound { .. })
}

fn invalid() -> O11yError {
    O11yError::InvalidArgument {}
}
fn not_found() -> O11yError {
    O11yError::NotFound {}
}
fn unavailable() -> O11yError {
    O11yError::Unavailable {}
}
fn state_error(error: DomainError) -> O11yError {
    if error == DomainError::Invalid {
        unavailable()
    } else {
        domain_error(error)
    }
}
fn http_columns_error(error: StorageError) -> O11yError {
    match error {
        StorageError::NotFound => not_found(),
        _ => unavailable(),
    }
}
fn domain_error(error: DomainError) -> O11yError {
    match error {
        DomainError::NotFound => not_found(),
        DomainError::Invalid => invalid(),
        DomainError::Conflict => O11yError::Conflict {},
        DomainError::DeadlineExceeded => O11yError::DeadlineExceeded {},
        _ => unavailable(),
    }
}
fn auth_error(error: DelegatedAuthError) -> O11yError {
    match error {
        DelegatedAuthError::Unauthorized => O11yError::Unauthenticated {},
        DelegatedAuthError::NotFound => not_found(),
        _ => unavailable(),
    }
}
fn remote_error<E>(error: &CallError<E>) -> O11yError {
    let status = match error {
        CallError::Service(value) => Some(value.status()),
        CallError::UnknownRemote(value) => Some(value.status()),
        _ => None,
    };
    match status {
        Some(401) => O11yError::Unauthenticated {},
        Some(403 | 404) => not_found(),
        Some(409) => O11yError::Conflict {},
        _ => unavailable(),
    }
}
fn sdk_error(error: SdkError) -> O11yError {
    match error {
        SdkError::NotFound(_) => not_found(),
        SdkError::Arbor(value) => remote_error(&value),
        SdkError::Catalog(value) => remote_error(&value),
        SdkError::Project(value) => remote_error(&value),
        SdkError::Rejected { status, .. } => match status.as_u16() {
            401 => O11yError::Unauthenticated {},
            403 | 404 => not_found(),
            409 => O11yError::Conflict {},
            _ => unavailable(),
        },
        SdkError::Scandal(
            ScandalError::PermissionDenied { .. } | ScandalError::NotFound { .. },
        ) => not_found(),
        SdkError::Scandal(ScandalError::Unauthenticated { .. }) => O11yError::Unauthenticated {},
        _ => unavailable(),
    }
}
fn publication_error(error: PublishError) -> O11yError {
    match error {
        PublishError::Failed(error) => sdk_error(error),
        PublishError::Conflict(_) | PublishError::BranchMoved { .. } => O11yError::Conflict {},
        PublishError::Unknown { .. } => unavailable(),
    }
}

#[cfg(test)]
mod tests;

mod metric_evaluation;

mod metric_discovery;

mod alert_rules;
