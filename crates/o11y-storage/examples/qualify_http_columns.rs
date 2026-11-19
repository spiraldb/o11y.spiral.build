//! Opt-in local-service proof. The operator owns fixture setup, bounded fill and cleanup.
//! Run `seed` before fill and `verify` after each bounded fill; all endpoints must be loopback.
use o11y_storage::to_wire;
use std::{
    collections::BTreeMap,
    env, fs,
    path::Path,
    time::{Duration, Instant},
};

use arrow_array::{
    Array, BinaryArray, Int32Array, Int64Array, RecordBatch, StringArray, UInt32Array, UInt64Array,
};
use arrow_schema::DataType;
use o11y_model::{
    ClientId, ContractVersion, DomainError, InstallationScope, OrgId, ProcessingRevision, Signal,
    SignalDestination, SinkId, SinkReference, SinkRevision, SinkSnapshot, TableId,
    logs_processor_revision,
};
use o11y_storage::{
    LogWrite, SearchLogsRequest, SpiralLogsSearcher, SpiralLogsWriter, SummarizeLogsRequest,
    ensure_http_log_columns, http_log_column_definitions, logs_schema, project_logs,
};
use o11y_telemetry::{
    Logs,
    otlp::{
        collector::logs::v1::ExportLogsServiceRequest,
        common::v1::{AnyValue, InstrumentationScope, KeyValue, any_value::Value},
        logs::v1::{LogRecord, ResourceLogs, ScopeLogs},
        resource::v1::Resource,
    },
};
use prost::Message;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use spiral::{
    CallError, Client, Error as SdkError, ScanOptions, SchemaChange, Table,
    api::scandal::objects::ScandalError,
    api::tasks::{
        DerivedColumnFillDefinition, TaskDefinition, TaskReadTarget, TaskReadTargetLatestOnBranch,
    },
    auth::CredentialError,
};
use uuid::Uuid;
use vortex_array::expr::col;

type Result<T> = std::result::Result<T, &'static str>;
const METHOD: &str = "http_request_method";
const STATUS: &str = "http_response_status_code";
const CLOCK: u64 = 1_800_000_000_000_000_000;
#[derive(Deserialize)]
struct Config {
    api_url: String,
    auth_url: String,
    scandal_url: String,
    token_file: String,
    project_id: String,
    organization_id: String,
    installation_id: String,
    run_id: Uuid,
}
#[derive(Serialize, Deserialize)]
struct TableProof {
    path: String,
    table_id: Uuid,
    raw_version: Uuid,
    declared_version: Uuid,
    before_fill_version: Uuid,
    derived_fields: BTreeMap<String, Uuid>,
    branch_id: Uuid,
    raw_schema: Json,
    before_fill_schema: Json,
    raw: BTreeMap<String, Vec<Json>>,
    before_fill: BTreeMap<String, Vec<Json>>,
}
#[derive(Serialize, Deserialize)]
struct Proof {
    tables: Vec<TableProof>,
}
fn client(c: &Config) -> Result<Client> {
    for endpoint in [&c.api_url, &c.auth_url, &c.scandal_url] {
        let url = reqwest::Url::parse(endpoint).map_err(|_| "invalid endpoint")?;
        if url.scheme() != "http"
            || !matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
        {
            return Err("only explicit loopback services authorized");
        }
    }
    let token = fs::read_to_string(&c.token_file).map_err(|_| "private token file missing")?;
    Client::builder()
        .api_url(&c.api_url)
        .auth_url(&c.auth_url)
        .scandal_url(&c.scandal_url)
        .bearer_token(token.trim())
        .build()
        .map_err(|_| "client setup")
}
fn column<'a, T: 'static>(batch: &'a RecordBatch, name: &str) -> Result<&'a T> {
    batch
        .column_by_name(name)
        .and_then(|a| a.as_any().downcast_ref())
        .ok_or("column missing or wrong type")
}
fn canonical(batch: &RecordBatch, row: usize) -> Result<Vec<Json>> {
    logs_schema()
        .fields()
        .iter()
        .map(|field| {
            let a = batch
                .column_by_name(field.name())
                .ok_or("canonical missing")?;
            if a.is_null(row) {
                return Ok(Json::Null);
            }
            Ok(match field.data_type() {
                DataType::Utf8 => json!(column::<StringArray>(batch, field.name())?.value(row)),
                DataType::Binary => json!(column::<BinaryArray>(batch, field.name())?.value(row)),
                DataType::UInt64 => json!(column::<UInt64Array>(batch, field.name())?.value(row)),
                DataType::Int32 => json!(column::<Int32Array>(batch, field.name())?.value(row)),
                DataType::UInt32 => json!(column::<UInt32Array>(batch, field.name())?.value(row)),
                _ => return Err("unexpected canonical type"),
            })
        })
        .collect()
}
fn kv(key: &str, value: Value) -> KeyValue {
    KeyValue {
        key: key.into(),
        value: Some(AnyValue { value: Some(value) }),
        key_strindex: 0,
    }
}
fn export(c: &Config, offset: usize) -> Logs {
    let records = (0..6)
        .map(|case| {
            let mut attributes = vec![kv("exact_integer", Value::IntValue(9_007_199_254_740_993))];
            match case {
                0 => attributes.extend([
                    kv("http.request.method", Value::StringValue("GET".into())),
                    kv("http.response.status_code", Value::IntValue(200)),
                ]),
                1 => attributes.extend([
                    kv("http.request.method", Value::StringValue("POST".into())),
                    kv("http.response.status_code", Value::IntValue(503)),
                ]),
                2 => {}
                3 => attributes.extend([
                    kv("http.request.method", Value::IntValue(1)),
                    kv(
                        "http.response.status_code",
                        Value::StringValue("200".into()),
                    ),
                ]),
                4 => attributes.extend([
                    kv("http.request.method", Value::StringValue("GET".into())),
                    kv("http.request.method", Value::StringValue("POST".into())),
                    kv("http.response.status_code", Value::IntValue(200)),
                    kv("http.response.status_code", Value::IntValue(503)),
                ]),
                5 => attributes.extend([
                    kv("http.request.method", Value::StringValue(String::new())),
                    kv(
                        "http.response.status_code",
                        Value::IntValue(9_007_199_254_740_993),
                    ),
                ]),
                _ => unreachable!(),
            }
            LogRecord {
                time_unix_nano: CLOCK + (offset + case) as u64,
                observed_time_unix_nano: CLOCK + 100 + (offset + case) as u64,
                severity_number: 9,
                severity_text: "INFO".into(),
                body: Some(AnyValue {
                    value: Some(Value::StringValue(format!(
                        "{}:{:02}",
                        c.run_id,
                        offset + case
                    ))),
                }),
                trace_id: vec![1; 16],
                span_id: vec![2; 8],
                flags: 1,
                attributes,
                ..Default::default()
            }
        })
        .collect();
    Logs::decode(
        ExportLogsServiceRequest {
            resource_logs: vec![ResourceLogs {
                resource: Some(Resource {
                    attributes: vec![kv(
                        "service.name",
                        Value::StringValue("http-derived-proof".into()),
                    )],
                    ..Default::default()
                }),
                schema_url: "resource-schema".into(),
                scope_logs: vec![ScopeLogs {
                    scope: Some(InstrumentationScope {
                        name: "http-derived-proof".into(),
                        version: "1".into(),
                        ..Default::default()
                    }),
                    schema_url: "scope-schema".into(),
                    log_records: records,
                }],
            }],
        }
        .encode_to_vec(),
    )
    .expect("official OTLP fixture")
}
fn expected(case: usize) -> (Option<&'static str>, Option<i64>) {
    match case % 6 {
        0 | 4 => (Some("GET"), Some(200)),
        1 => (Some("POST"), Some(503)),
        5 => (Some(""), Some(9_007_199_254_740_993)),
        _ => (None, None),
    }
}
async fn read(
    table: &Table,
    c: &Config,
    require_http_columns: bool,
    count: usize,
) -> Result<BTreeMap<String, Vec<Json>>> {
    let mut out = BTreeMap::new();
    let mut stream = table
        .scan(ScanOptions {
            row_id_column: Some("proof_row_id".into()),
            limit: Some(100),
            ..Default::default()
        })
        .await
        .map_err(|_| "read plan")?
        .into_stream();
    while let Some(batch) = stream.next_batch().await {
        let batch = batch.map_err(|_| "read stream")?;
        for row in 0..batch.num_rows() {
            let marker = column::<StringArray>(&batch, "body_text")?
                .value(row)
                .to_owned();
            let index = marker
                .strip_prefix(&format!("{}:", c.run_id))
                .and_then(|v| v.parse::<usize>().ok())
                .ok_or("foreign marker")?;
            if index >= count {
                return Err("unexpected marker");
            }
            let fixture = export(c, index / 6 * 6);
            let group = &fixture.message().resource_logs[0];
            let scope = &group.scope_logs[0];
            if column::<BinaryArray>(&batch, "log_record_proto")?.value(row)
                != scope.log_records[index % 6].encode_to_vec()
                || column::<BinaryArray>(&batch, "resource_proto")?.value(row)
                    != group
                        .resource
                        .as_ref()
                        .ok_or("fixture resource")?
                        .encode_to_vec()
                || column::<BinaryArray>(&batch, "scope_proto")?.value(row)
                    != scope.scope.as_ref().ok_or("fixture scope")?.encode_to_vec()
            {
                return Err("exact typed OTLP changed");
            }
            let mut values = canonical(&batch, row)?;
            values.push(json!(
                column::<UInt64Array>(&batch, "proof_row_id")?.value(row)
            ));
            if require_http_columns {
                let methods = column::<StringArray>(&batch, METHOD)?;
                let statuses = column::<Int64Array>(&batch, STATUS)?;
                let actual = (
                    (!methods.is_null(row)).then(|| methods.value(row)),
                    (!statuses.is_null(row)).then(|| statuses.value(row)),
                );
                if actual != expected(index) {
                    return Err("derived typed value/null policy mismatch");
                }
                values.extend([json!(actual.0), json!(actual.1)]);
            }
            if out.insert(marker, values).is_some() {
                return Err("duplicate marker");
            }
        }
    }
    if out.len() != count {
        return Err("missing marker");
    }
    Ok(out)
}
fn search_request() -> SearchLogsRequest {
    SearchLogsRequest {
        start_time_unix_nanos: CLOCK,
        end_time_unix_nanos: CLOCK + 1_000,
        service_name: None,
        http_method: None,
        http_status_code: None,
        trace_id: None,
        span_id: None,
        resource_filters: vec![],
        minimum_severity: None,
        body_contains: None,
        attribute_filters: vec![],
        attribute_columns: vec![],
        max_rows: 100,
        max_response_bytes: 1024 * 1024,
        deadline: Instant::now() + Duration::from_secs(20),
    }
}
fn summary_request() -> SummarizeLogsRequest {
    let search = search_request();
    SummarizeLogsRequest {
        exclude_own_facet_filter: false,
        start_time_unix_nanos: search.start_time_unix_nanos,
        end_time_unix_nanos: search.end_time_unix_nanos,
        service_name: search.service_name,
        http_method: search.http_method,
        http_status_code: search.http_status_code,
        trace_id: search.trace_id,
        span_id: search.span_id,
        resource_filters: search.resource_filters,
        minimum_severity: search.minimum_severity,
        body_contains: search.body_contains,
        attribute_filters: search.attribute_filters,
        bucket_count: 1,
        deadline: search.deadline,
    }
}
// App query mechanics under explicit operator fixture authority, not a human OAuth proof.
async fn app_queries(
    c: &Config,
    path: &str,
    id: Uuid,
    has_http_columns: bool,
    count: usize,
) -> Result<()> {
    let project = client(c)?
        .project(&c.project_id)
        .map_err(|_| "query project")?;
    let before = project
        .table("main", path)
        .await
        .map_err(|_| "query source")?
        .identity();
    let snap = snapshot(c, id);
    let searcher = SpiralLogsSearcher::new(
        project.clone(),
        "main".into(),
        path.into(),
        snap.installation.clone(),
        TableId(id),
    )
    .map_err(|_| "app searcher")?;
    let result = searcher
        .search(&snap, search_request())
        .await
        .map_err(|_| "ordinary app search")?;
    if result.http_columns_available != has_http_columns
        || result.rows.len() != count
        || result.truncation.is_some()
    {
        return Err("app availability or ordinary result mismatch");
    }
    for row in &result.rows {
        let index = row
            .body_text
            .as_deref()
            .and_then(|marker| marker.strip_prefix(&format!("{}:", c.run_id)))
            .and_then(|index| index.parse::<usize>().ok())
            .ok_or("app marker missing")?;
        let actual = (row.http_method.as_deref(), row.http_status_code);
        if actual
            != if has_http_columns {
                expected(index)
            } else {
                (None, None)
            }
        {
            return Err("app typed HTTP projection mismatch");
        }
    }
    let summary = searcher
        .summarize(&snap, summary_request())
        .await
        .map_err(|_| "ordinary app summary")?;
    if summary.matched_rows != count as u64 {
        return Err("app summary count mismatch");
    }
    let mut filtered = search_request();
    filtered.http_status_code = Some(503);
    filtered.max_rows = 1;
    let filtered = searcher.search(&snap, filtered).await;
    if has_http_columns {
        let filtered = filtered.map_err(|_| "configured app filter")?;
        if filtered.rows.len() != 1
            || filtered.rows[0].http_status_code != Some(503)
            || filtered.rows[0].http_method.as_deref() != Some("POST")
        {
            return Err("app filter-before-limit mismatch");
        }
        let facet = summary
            .http_status_codes
            .ok_or("configured facet unavailable")?;
        let sets = (count / 6) as u64;
        if !facet.complete
            || facet.other != 0
            || facet.values.into_iter().collect::<BTreeMap<_, _>>()
                != BTreeMap::from([
                    (None, sets * 2),
                    (Some(200), sets * 2),
                    (Some(503), sets),
                    (Some(9_007_199_254_740_993), sets),
                ])
        {
            return Err("app typed grouping mismatch");
        }
    } else if !matches!(filtered, Err(DomainError::Invalid)) || summary.http_status_codes.is_some()
    {
        return Err("undeclared HTTP fields did not fail explicitly");
    }
    if project
        .table("main", path)
        .await
        .map_err(|_| "postquery source")?
        .identity()
        != before
    {
        return Err("read-only app queries changed Table");
    }
    Ok(())
}
fn snapshot(c: &Config, id: Uuid) -> SinkSnapshot {
    SinkSnapshot {
        version: ContractVersion::V1,
        reference: SinkReference {
            id: SinkId(c.run_id),
            revision: SinkRevision(1.into()),
        },
        installation: InstallationScope {
            organization_id: OrgId::from(c.organization_id.clone()),
            installation_id: ClientId::from(c.installation_id.clone()),
        },
        allowed_producer_ids: vec![],
        destinations: vec![SignalDestination {
            signal: Signal::Logs,
            table_id: TableId(id),
            processing: ProcessingRevision {
                schema: Uuid::from_u128(0x914b1e4376964dbb9b656137b10f753c),
                processor: logs_processor_revision(&[]).expect("empty promotions"),
            },
        }],
    }
}
// Only constant labels leave the process: SDK error bodies can contain credential context.
fn empty_table_error(error: SdkError) -> &'static str {
    match error {
        SdkError::Credentials(CredentialError::Rejected { status, .. }) => match status.as_u16() {
            400 => "empty table: credential400",
            401 => "empty table: credential401",
            500 => "empty table: credential500",
            _ => "empty table: credential rejection",
        },
        SdkError::Credentials(_) => "empty table: credential source",
        SdkError::Scandal(ScandalError::InvalidArgument { message })
            if message == "this scandal signs at no SPFS endpoint but its own" =>
        {
            "empty table: SPFS endpoint differs from host"
        }
        SdkError::Scandal(ScandalError::InvalidArgument { message })
            if message == "this scandal reaches no S3 endpoint a session names" =>
        {
            "empty table: host refuses custom S3 endpoint"
        }
        SdkError::Scandal(ScandalError::InvalidArgument { .. }) => {
            "empty table: scandal invalid argument"
        }
        SdkError::Scandal(ScandalError::Unauthenticated { .. }) => {
            "empty table: scandal unauthenticated"
        }
        SdkError::Scandal(ScandalError::PermissionDenied { .. }) => {
            "empty table: scandal permission denied"
        }
        SdkError::Scandal(ScandalError::StorageUnavailable { .. }) => {
            "empty table: scandal storage unavailable"
        }
        SdkError::Scandal(ScandalError::Unavailable { .. }) => "empty table: scandal unavailable",
        SdkError::Scandal(ScandalError::Internal { .. }) => "empty table: scandal internal",
        SdkError::Scandal(_) => "empty table: scandal error",
        SdkError::Arbor(error) => match error.as_ref() {
            CallError::Service(failure) if failure.status() == 500 => "empty table: tables500",
            CallError::Service(failure) if failure.status() == 404 => "empty table: tables404",
            CallError::Service(failure) if failure.status() == 400 => "empty table: tables400",
            _ => "empty table: tables service",
        },
        SdkError::Storage(_) => "empty table: storage service",
        SdkError::Http(_) => "empty table: HTTP transport",
        _ => "empty table: other SDK error",
    }
}
async fn seed(c: &Config, state: &Path) -> Result<()> {
    if state.exists() {
        return Err("refuse existing proof state");
    }
    let writer_client = client(c)?;
    let reader_client = client(c)?;
    let project = writer_client
        .project(&c.project_id)
        .map_err(|_| "project")?;
    let reader = reader_client
        .project(&c.project_id)
        .map_err(|_| "reader project")?;
    let mut proof = Proof { tables: vec![] };
    for is_historical in [true, false] {
        let path = format!(
            "http_{}_{}",
            c.run_id.simple(),
            if is_historical { "historical" } else { "new" }
        );
        let head = project.branch("main").await.map_err(|_| "branch")?;
        let table = project
            .write_table(RecordBatch::new_empty(logs_schema()))
            .await
            .map_err(empty_table_error)?;
        let table = if is_historical {
            table
        } else {
            ensure_http_log_columns(&table)
                .await
                .map_err(|_| "new declaration")?
        };
        let mut commit = head.commit();
        commit
            .create_table(&path, &table)
            .map_err(|_| "create staging")?;
        commit.publish().await.map_err(|_| "create publication")?;
        let table = project
            .table("main", &path)
            .await
            .map_err(|_| "initial bound Table reopen")?;
        let id = table.identity().resource_id;
        let snap = snapshot(c, id);
        let writer = SpiralLogsWriter::new(
            project.clone(),
            "main".into(),
            path.clone(),
            snap.installation.clone(),
            TableId(id),
        )
        .map_err(|_| "writer")?;
        let initial = table
            .append(
                project_logs(&export(c, 0), &snap, CLOCK + 200)
                    .map_err(|_| "initial projection")?,
            )
            .await
            .map_err(|_| "initial append")?;
        let head = project.branch("main").await.map_err(|_| "initial branch")?;
        let mut commit = head.commit();
        commit
            .update_table(&initial)
            .map_err(|_| "initial staging")?;
        commit.publish().await.map_err(|_| "initial publication")?;
        let raw = reader
            .table("main", &path)
            .await
            .map_err(|_| "raw reopen")?;
        let raw_values = read(&raw, c, !is_historical, 6).await?;
        app_queries(c, &path, id, !is_historical, 6).await?;
        let head = project.branch("main").await.map_err(|_| "declare branch")?;
        let source = head.table(&path).await.map_err(|_| "declare source")?;
        if is_historical {
            let declared = ensure_http_log_columns(&source)
                .await
                .map_err(|_| "historical declaration")?;
            let mut commit = head.commit();
            commit
                .update_table(&declared)
                .map_err(|_| "declare staging")?;
            commit.publish().await.map_err(|_| "declare publication")?;
        } else {
            let (name, expression) = http_log_column_definitions()
                .map_err(|_| "HTTP definitions")?
                .remove(0);
            let expected = format!("field `{name}` already exists");
            match source
                .alter_schema([SchemaChange::AddDerivedColumn { name, expression }])
                .await
            {
                Err(SdkError::Scandal(ScandalError::InvalidArgument { message }))
                    if message.contains(&expected) => {}
                _ => return Err("duplicate addition did not return a definite name conflict"),
            }
        }
        let declared = reader
            .table("main", &path)
            .await
            .map_err(|_| "declared reopen")?;
        if declared.identity().resource_id != id
            || (!is_historical && declared.identity().version_id != raw.identity().version_id)
        {
            return Err("duplicate addition changed the published Table");
        }
        read(&declared, c, true, 6).await?;
        app_queries(c, &path, id, true, 6).await?;
        writer
            .publish(&snap, &export(c, 6))
            .await
            .map_err(|_| "sync publication")?;
        let logs = export(c, 12);
        writer
            .publish_batch(
                &snap,
                &[LogWrite {
                    logs: &logs,
                    accepted_at_unix_nanos: CLOCK + 200,
                }],
            )
            .await
            .map_err(|_| "grouped publication")?;
        let current = reader
            .table("main", &path)
            .await
            .map_err(|_| "current reopen")?;
        let before_fill = read(&current, c, true, 18).await?;
        app_queries(c, &path, id, true, 18).await?;
        for (marker, values) in &raw_values {
            let current = before_fill.get(marker).ok_or("raw marker disappeared")?;
            if &current[..values.len()] != values {
                return Err("raw canonical values or RowIDs changed");
            }
        }
        let scan = current
            .scan(ScanOptions {
                limit: Some(0),
                ..Default::default()
            })
            .await
            .map_err(|_| "field IDs")?;
        let derived_fields = scan
            .source_fields()
            .ok_or("source field IDs absent")?
            .iter()
            .filter(|(name, _)| matches!(name.as_str(), METHOD | STATUS))
            .map(|(name, id)| (name.clone(), *id))
            .collect::<BTreeMap<_, _>>();
        if derived_fields.len() != 2 {
            return Err("derived field IDs absent");
        }
        let branch_id = project
            .branch("main")
            .await
            .map_err(|_| "fill branch")?
            .branch_id()
            .0;
        for (column, id) in &derived_fields {
            let definition = TaskDefinition::DerivedColumnFill(DerivedColumnFillDefinition {
                field_id: *id,
                max_fragments: Some(1),
                max_rows: Some(6),
                read_target: TaskReadTarget::LatestOnBranch(TaskReadTargetLatestOnBranch {
                    branch_id,
                }),
                table_resource_id: table.identity().resource_id,
            });
            fs::write(
                state.with_extension(format!("{is_historical}.{column}.fill.json")),
                serde_json::to_vec_pretty(&definition).map_err(|_| "fill definition encode")?,
            )
            .map_err(|_| "fill definition write")?;
        }
        proof.tables.push(TableProof {
            derived_fields,
            branch_id,
            path,
            table_id: id,
            raw_version: raw.identity().version_id,
            declared_version: declared.identity().version_id,
            before_fill_version: current.identity().version_id,
            raw_schema: serde_json::to_value(
                raw.schema().await.map_err(|_| "raw schema")?.as_ref(),
            )
            .map_err(|_| "raw schema encode")?,
            before_fill_schema: serde_json::to_value(
                current
                    .schema()
                    .await
                    .map_err(|_| "prefill schema")?
                    .as_ref(),
            )
            .map_err(|_| "prefill schema encode")?,
            raw: raw_values,
            before_fill,
        });
    }
    fs::write(
        state,
        serde_json::to_vec_pretty(&proof).map_err(|_| "proof encode")?,
    )
    .map_err(|_| "proof write")?;
    Ok(())
}
async fn verify(c: &Config, state: &Path) -> Result<()> {
    let proof: Proof = serde_json::from_slice(&fs::read(state).map_err(|_| "proof read")?)
        .map_err(|_| "proof decode")?;
    let reader_client = client(c)?;
    let reader = reader_client
        .project(&c.project_id)
        .map_err(|_| "reader project")?;
    for entry in &proof.tables {
        let current = reader
            .table("main", &entry.path)
            .await
            .map_err(|_| "current reopen")?;
        if current.identity().resource_id != entry.table_id
            || read(&current, c, true, 18).await? != entry.before_fill
        {
            return Err("fill changed logical values or RowIDs");
        }
        app_queries(c, &entry.path, entry.table_id, true, 18).await?;
        if serde_json::to_value(
            current
                .schema()
                .await
                .map_err(|_| "current schema")?
                .as_ref(),
        )
        .map_err(|_| "current schema encode")?
            != entry.before_fill_schema
        {
            return Err("fill changed schema");
        }
        let retained = reader_client.table_by_id(entry.table_id, entry.before_fill_version);
        if read(&retained, c, true, 18).await? != entry.before_fill
            || serde_json::to_value(
                retained
                    .schema()
                    .await
                    .map_err(|_| "retained schema")?
                    .as_ref(),
            )
            .map_err(|_| "retained schema encode")?
                != entry.before_fill_schema
        {
            return Err("retained prefill snapshot changed");
        }
        let old = reader_client.table_by_id(entry.table_id, entry.raw_version);
        let is_historical = entry.path.ends_with("historical");
        if read(&old, c, !is_historical, 6).await? != entry.raw
            || serde_json::to_value(old.schema().await.map_err(|_| "old schema")?.as_ref())
                .map_err(|_| "old schema encode")?
                != entry.raw_schema
        {
            return Err("old exact snapshot changed");
        }
        if is_historical
            && old
                .schema()
                .await
                .map_err(|_| "old schema")?
                .field_with_name(METHOD)
                .is_ok()
        {
            return Err("old schema changed");
        }
    }
    Ok(())
}
async fn replace(c: &Config, state: &Path) -> Result<()> {
    let proof: Proof = serde_json::from_slice(&fs::read(state).map_err(|_| "proof read")?)
        .map_err(|_| "proof decode")?;
    let entry = proof.tables.first().ok_or("proof empty")?;
    let project = client(c)?
        .project(&c.project_id)
        .map_err(|_| "replacement project")?;
    let head = project
        .branch("main")
        .await
        .map_err(|_| "replacement branch")?;
    let table = head
        .table(&entry.path)
        .await
        .map_err(|_| "replacement source")?;
    let changed = table
        .replace_derived_column(
            METHOD,
            to_wire(col("service_name")).map_err(|_| "replacement expression")?,
        )
        .await
        .map_err(|_| "replacement declaration")?;
    let mut commit = head.commit();
    commit
        .update_table(&changed)
        .map_err(|_| "replacement staging")?;
    commit
        .publish()
        .await
        .map_err(|_| "replacement publication")?;
    let snap = snapshot(c, entry.table_id);
    let searcher = SpiralLogsSearcher::new(
        project.clone(),
        "main".into(),
        entry.path.clone(),
        snap.installation.clone(),
        TableId(entry.table_id),
    )
    .map_err(|_| "replacement searcher")?;
    let result = searcher
        .search(&snap, search_request())
        .await
        .map_err(|_| "replacement search")?;
    if !result.http_columns_available
        || result.rows.len() != 18
        || result
            .rows
            .iter()
            .any(|row| row.http_method != row.service_name)
    {
        return Err("replacement values were not read normally");
    }
    let method = result
        .rows
        .iter()
        .find_map(|row| row.http_method.clone())
        .ok_or("replacement method missing")?;
    let mut filtered = search_request();
    filtered.http_method = Some(method.clone());
    let filtered = searcher
        .search(&snap, filtered)
        .await
        .map_err(|_| "replacement filter")?;
    if filtered.rows.is_empty()
        || filtered
            .rows
            .iter()
            .any(|row| row.http_method.as_ref() != Some(&method))
    {
        return Err("replacement method filter differs");
    }
    let summary = searcher
        .summarize(&snap, summary_request())
        .await
        .map_err(|_| "replacement summary")?;
    if summary.matched_rows != 18 || summary.http_status_codes.is_none() {
        return Err("replacement summary differs");
    }
    let current = project
        .table("main", &entry.path)
        .await
        .map_err(|_| "replacement reopen")?;
    if current.identity().version_id != changed.identity().version_id {
        return Err("replacement reads changed the Table version");
    }
    let expected_stored = entry
        .before_fill
        .iter()
        .map(|(marker, values)| {
            (
                marker.clone(),
                values[..logs_schema().fields().len() + 1].to_vec(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    if read(&current, c, false, 18).await? != expected_stored {
        return Err("replacement changed stored data or RowIDs");
    }
    let old = client(c)?.table_by_id(entry.table_id, entry.before_fill_version);
    if read(&old, c, true, 18).await? != entry.before_fill {
        return Err("replacement changed the retained version");
    }
    Ok(())
}
#[tokio::main]
async fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    let result = async {
        if args.len() != 3 {
            return Err("usage: qualify_http_columns seed|verify|replace CONFIG_JSON PROOF_JSON");
        }
        let config: Config =
            serde_json::from_slice(&fs::read(&args[1]).map_err(|_| "config read")?)
                .map_err(|_| "config invalid")?;
        match args[0].as_str() {
            "seed" => seed(&config, Path::new(&args[2])).await,
            "verify" => verify(&config, Path::new(&args[2])).await,
            "replace" => replace(&config, Path::new(&args[2])).await,
            _ => Err("unknown phase"),
        }
    }
    .await;
    if let Err(stage) = result {
        eprintln!("HTTP DerivedColumn qualification failed: {stage}");
        std::process::exit(1);
    }
    println!("HTTP DerivedColumn phase passed");
}
