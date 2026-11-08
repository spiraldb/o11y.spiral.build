//! Delegated resource API implementation. Generated contracts own every wire object.
use std::time::{Duration, Instant};

use arrow_array::RecordBatch;
use async_trait::async_trait;
use o11y_api::O11yApi;
use o11y_api::objects::{
    CreateSinkRequest, EditableSinkLifecycle, EnableMetricsRequest, EnableTracesRequest,
    HealthResponse, HealthStatus, ListSinksRequest, LogOrder, LogRow, LogTruncation,
    LogsBinding as WireLogsBinding, LookupTraceRequest, O11yError, SearchLogsRequest,
    SearchLogsResponse, SearchMetricPointsRequest, SearchMetricPointsResponse, SearchTracesRequest,
    SearchTracesResponse, Sink, SinkId, SinkLifecycle as WireLifecycle, SinkPage, SpanRow,
    TraceDestination, TraceOrder, TraceTruncation, UpdateSinkRequest,
};
use o11y_auth::{DelegatedAuthError, DelegatedAuthenticator, DelegatedContext};
use o11y_model::{
    ContractVersion, CurrentSink, DomainError, ProcessingRevision, Signal, SignalDestination,
    SinkLifecycle, SinkReference, SinkRevision, SinkSnapshot, TableId, VersionId, WorkloadId,
};
use o11y_state::{LogsBinding, NamedSink, PostgresSinkDatabase};
use o11y_storage::{
    LogSearchLimit, SearchLogsRequest as DomainSearchRequest,
    SearchTracesRequest as DomainTraceRequest, SpiralLogsSearcher, SpiralTracesSearcher,
    TraceSearchLimit, TraceSelection, logs_schema, traces_schema,
};
use spiral::api::scandal::objects::ScandalError;
use spiral::{Error as SdkError, PublishError, ScanOptions, Table};
use spiral_contract::auth::AuthHeader;
use spiral_contract::call::CallError;
use uuid::Uuid;

type ApiResult<T> = Result<T, CallError<O11yError>>;
type ControlResult<T> = Result<T, O11yError>;
const MAX_SEARCH_BYTES: usize = 4 * 1024 * 1024;
// App-owned identities for the fixed storage::logs_schema and initial OTLP projection.
// Change deliberately when those definitions change, not on each sink or retry.
const LOGS_SCHEMA_V1: Uuid = Uuid::from_u128(0x914b1e43_7696_4dbb_9b65_6137b10f753c);
const TRACES_SCHEMA_V1: Uuid = Uuid::from_u128(0x5033820e_b9a8_41f6_a061_4ee5183b1782);
const TRACES_PROCESSOR_V1: Uuid = Uuid::from_u128(0x72b875f0_0d89_4340_8f86_8675d8ebc39b);
const LOGS_PROCESSOR_V1: Uuid = Uuid::from_u128(0xb9e49b41_3579_4f4c_a272_d580a9562e03);

/// One configured backend. Database lookup is never authorization: every resource request
/// builds a fresh delegated context and uses its SAME SDK connection for platform reads/writes.
pub struct ControlPlane {
    authenticator: DelegatedAuthenticator,
    database: PostgresSinkDatabase,
}
impl ControlPlane {
    pub fn new(authenticator: DelegatedAuthenticator, database: PostgresSinkDatabase) -> Self {
        Self {
            authenticator,
            database,
        }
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
    ) -> ControlResult<(NamedSink, Table)> {
        if named.sink.snapshot.installation
            != *context.require_installation().map_err(auth_error)?
        {
            return Err(not_found());
        }
        let (binding, destination) = configuration(&named, Signal::Logs)?;
        let table = self.visible_table(context, binding, destination).await?;
        if named.traces_binding.is_some()
            || named
                .sink
                .snapshot
                .destinations
                .iter()
                .any(|d| d.signal == Signal::Traces)
        {
            let (binding, destination) = configuration(&named, Signal::Traces)?;
            self.visible_table(context, binding, destination).await?;
        }
        Ok((named, table))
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
        named: &NamedSink,
        logs: &Table,
    ) -> ControlResult<()> {
        context
            .authorize_configuration_write(
                TableId(logs.identity().resource_id),
                VersionId(logs.identity().version_id),
            )
            .await
            .map_err(auth_error)?;
        if named.traces_binding.is_some() {
            let (binding, destination) = configuration(named, Signal::Traces)?;
            let traces = self.visible_table(context, binding, destination).await?;
            context
                .authorize_configuration_write(
                    TableId(traces.identity().resource_id),
                    VersionId(traces.identity().version_id),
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
        let table = match head.table(&binding.path).await {
            Ok(table) => {
                let scan = table
                    .scan(ScanOptions {
                        limit: Some(1),
                        ..Default::default()
                    })
                    .await
                    .map_err(sdk_error)?;
                if scan.schema().fields() != empty.schema().fields() {
                    return Err(O11yError::Conflict {});
                }
                table
            }
            Err(SdkError::NotFound(_)) => {
                let table = project.write_table(empty).await.map_err(sdk_error)?;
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
        Ok(table)
    }
    async fn load(
        &self,
        context: &DelegatedContext,
        id: SinkId,
    ) -> ControlResult<(NamedSink, Table)> {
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
        self.authorize_write(context, &named, &table).await?;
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
        to_wire(self.load(&context, sink_id).await?.0)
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
        self.authorize_write(&context, &named, &table).await?;
        if named.sink.snapshot.reference.revision != request.expected_revision {
            return Err(O11yError::Conflict {});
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
        let named = NamedSink {
            traces_binding: None,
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
    async fn enable_traces_inner(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: EnableTracesRequest,
    ) -> ControlResult<Sink> {
        let context = self.context(&auth).await?;
        let (mut named, table) = self.load(&context, id.clone()).await?;
        self.authorize_write(&context, &named, &table).await?;
        if named.traces_binding.is_some() {
            if named.sink.snapshot.reference.revision == request.expected_revision {
                return to_wire(named);
            }
            // Only the exact previous enable operation is an idempotent retry; later edits conflict.
            if request.expected_revision.0.0.checked_add(1)
                == Some(named.sink.snapshot.reference.revision.0.0)
            {
                let previous = self
                    .database
                    .directory()
                    .retained_named(SinkReference {
                        id,
                        revision: request.expected_revision.clone(),
                    })
                    .await
                    .map_err(state_error)?;
                let mut without_traces = named.clone();
                without_traces.traces_binding = None;
                without_traces
                    .sink
                    .snapshot
                    .destinations
                    .retain(|d| d.signal != Signal::Traces);
                without_traces.sink.snapshot.reference.revision = request.expected_revision;
                if without_traces == previous {
                    return to_wire(named);
                }
            }
            return Err(O11yError::Conflict {});
        }
        if named.sink.snapshot.reference.revision != request.expected_revision {
            return Err(O11yError::Conflict {});
        }
        let (logs, _) = configuration(&named, Signal::Logs)?;
        let binding = LogsBinding::new(
            logs.project_id.clone(),
            logs.branch.clone(),
            format!("o11y_{}_spans", id.0.simple()),
        )
        .map_err(|_| invalid())?;
        let spans = self
            .provision(&context, &binding, RecordBatch::new_empty(traces_schema()))
            .await?;
        named.traces_binding = Some(binding);
        named.sink.snapshot.destinations.push(SignalDestination {
            signal: Signal::Traces,
            table_id: TableId(spans.identity().resource_id),
            processing: ProcessingRevision {
                schema: TRACES_SCHEMA_V1,
                processor: TRACES_PROCESSOR_V1,
            },
        });
        let store = self
            .database
            .installation(context.require_installation().map_err(auth_error)?.clone());
        to_wire(store.replace(named).await.map_err(state_error)?)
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
    async fn search_logs_inner(
        &self,
        auth_header: AuthHeader,
        sink_id: SinkId,
        request: SearchLogsRequest,
    ) -> ControlResult<SearchLogsResponse> {
        let context = self.context(&auth_header).await?;
        let (named, _) = self.load(&context, sink_id).await?;
        let (binding, destination) = configuration(&named, Signal::Logs)?;
        let project = context
            .client()
            .map_err(auth_error)?
            .project(&binding.project_id)
            .map_err(|_| unavailable())?;
        let searcher = SpiralLogsSearcher::new(
            project,
            binding.branch.clone(),
            binding.path.clone(),
            context.require_installation().map_err(auth_error)?.clone(),
            destination.table_id.clone(),
        )
        .map_err(domain_error)?;
        let max_rows = usize::try_from(request.limit.unwrap_or(200)).map_err(|_| invalid())?;
        let request = DomainSearchRequest {
            start_time_unix_nanos: request.start_time_unix_nano.0,
            end_time_unix_nanos: request.end_time_unix_nano.0,
            service_name: request.service_name,
            minimum_severity: request.minimum_severity,
            body_contains: request.body_contains,
            max_rows,
            max_response_bytes: MAX_SEARCH_BYTES,
            deadline: Instant::now() + Duration::from_secs(20),
        };
        let result = searcher
            .search(&named.sink.snapshot, request)
            .await
            .map_err(domain_error)?;
        let mut response = SearchLogsResponse {
            table_id: result.table_id.0,
            version_id: result.version_id.0,
            order: LogOrder::Stored,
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
    }
}

#[async_trait]
impl O11yApi for ControlPlane {
    // Replaced by configured metrics implementation before advertising metrics setup.
    async fn enable_metrics(
        &self,
        _: AuthHeader,
        _: SinkId,
        _: EnableMetricsRequest,
    ) -> ApiResult<Sink> {
        Err(unavailable().into())
    }
    async fn search_metric_points(
        &self,
        _: AuthHeader,
        _: SinkId,
        _: SearchMetricPointsRequest,
    ) -> ApiResult<SearchMetricPointsResponse> {
        Err(unavailable().into())
    }
    async fn enable_traces(
        &self,
        auth: AuthHeader,
        id: SinkId,
        request: EnableTracesRequest,
    ) -> ApiResult<Sink> {
        self.enable_traces_inner(auth, id, request)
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
        .any(|d| !matches!(d.signal, Signal::Logs | Signal::Traces))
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
    let binding = match signal {
        Signal::Logs => &named.logs_binding,
        Signal::Traces => &named.traces_binding,
        _ => return Err(not_found()),
    }
    .as_ref()
    .ok_or_else(not_found)?;
    binding.validate().map_err(|_| not_found())?;
    Ok((binding, destination))
}
fn parse_trace_id(value: &str) -> ControlResult<[u8; 16]> {
    if value.len() != 32 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    let mut id = [0; 16];
    for (index, byte) in id.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16).map_err(|_| invalid())?;
    }
    if id == [0; 16] {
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
    Ok(Sink {
        metrics: None,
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
mod database;
#[cfg(test)]
mod tests;
