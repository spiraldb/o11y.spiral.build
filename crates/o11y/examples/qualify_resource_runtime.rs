//! Opt-in configured resource-column proof. Installation SDK seed/oracle is not human OAuth.
use arrow_array::{
    Array, BinaryArray, Int32Array, RecordBatch, StringArray, UInt32Array, UInt64Array,
};
use o11y_api::{O11yApi as _, O11yClient};
use o11y_model::{
    ClientId, ContractVersion, CurrentSink, DomainError, InstallationScope, OrgId,
    ProcessingRevision, ResourceStringPromotion, Signal, SignalDestination, SinkId, SinkLifecycle,
    SinkReference, SinkRevision, SinkSnapshot, TableId, WorkloadId, logs_processor_revision,
};
use o11y_state::{NamedSink, PostgresSinkDatabase, TableBinding};
use o11y_storage::{ResourceStringFilter, SearchLogsRequest, SpiralLogsSearcher, logs_schema};
use o11y_telemetry::otlp::{
    collector::logs::v1::{ExportLogsServiceRequest, ExportLogsServiceResponse},
    common::v1::{AnyValue, InstrumentationScope, KeyValue, any_value::Value},
    logs::v1::{LogRecord, ResourceLogs, ScopeLogs},
    resource::v1::Resource,
};
use prost::Message;
use serde::{Deserialize, Serialize};
use spiral::api::apps::objects::InstallationStatus;
use spiral::arrow_schema::{DataType, Field};
use spiral::auth::{CredentialChain, PrivateKeyCredentials, PrivateKeyJwtProvider, TokenSource};
use spiral::http::default_http_client;
use spiral::{AuthHeader, CallError, Client, Error as SdkError, ScanOptions, SchemaChange, Table};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::Read as _,
    net::IpAddr,
    path::Path,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio_postgres::{
    Config as PostgresConfig, NoTls,
    config::{Host, SslMode},
};
use url::Url;
use uuid::Uuid;

type Result<T> = std::result::Result<T, &'static str>;
const TABLE_PATH: &str = "resource_logs";
const SCHEMA: Uuid = Uuid::from_u128(0x914b1e43_7696_4dbb_9b65_6137b10f753c);
const COLUMN: &str = "attr_customer";
const KEY: &str = "customer.tier";
#[derive(Deserialize)]
struct Fixture {
    version: u32,
    run_id: String,
    organization_id: String,
    api_url: String,
    auth_url: String,
    origin: String,
    sink_id: Uuid,
    resources: Resources,
    provisioned: bool,
}
#[derive(Deserialize)]
struct Resources {
    project_id: String,
    application_id: String,
    installation_id: String,
    workload_id: String,
}
fn private_key(path: &str) -> Result<String> {
    let file = File::open(path).map_err(|_| "private fixture key unavailable")?;
    let metadata = file
        .metadata()
        .map_err(|_| "private fixture key unavailable")?;
    #[cfg(unix)]
    if metadata.permissions().mode() & 0o077 != 0 {
        return Err("fixture key permissions must be private");
    }
    if !metadata.is_file() || metadata.len() > 64 * 1024 {
        return Err("invalid fixture key file");
    }
    let mut text = String::new();
    file.take(64 * 1024 + 1)
        .read_to_string(&mut text)
        .map_err(|_| "fixture key unreadable")?;
    if text.len() > 64 * 1024 {
        return Err("fixture key exceeds bound");
    }
    Ok(text)
}
fn provider(fixture: &Fixture, id: &str, key: &str) -> Result<PrivateKeyJwtProvider> {
    Ok(PrivateKeyJwtProvider::new(
        default_http_client().map_err(|_| "HTTP setup failed")?,
        &fixture
            .auth_url
            .parse()
            .map_err(|_| "invalid fixture auth URL")?,
    )
    .map_err(|_| "credential provider setup failed")?
    .with_credentials(
        PrivateKeyCredentials::from_jwk(id.into(), key)
            .map_err(|_| "invalid fixture private key")?,
    ))
}
fn installation_client(fixture: &Fixture, key: &str, scandal: &str) -> Result<Client> {
    let source: TokenSource = CredentialChain::new(vec![
        provider(fixture, &fixture.resources.application_id, key)?.into(),
    ])
    .into();
    Client::builder()
        .api_url(&fixture.api_url)
        .auth_url(&fixture.auth_url)
        .scandal_url(scandal)
        .trusted_issuer(&fixture.resources.installation_id, source)
        .build()
        .map_err(|_| "installation client setup failed")
}
fn local_database() -> Result<PostgresConfig> {
    let mut config = env::var("O11Y_DATABASE_URL")
        .map_err(|_| "explicit local O11Y_DATABASE_URL required")?
        .parse::<PostgresConfig>()
        .map_err(|_| "invalid local database configuration")?;
    let is_loopback = |host: &str| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<IpAddr>()
                .is_ok_and(|address| address.is_loopback())
    };
    if config.get_ssl_mode() == SslMode::Require
        || (config.get_hosts().is_empty() && config.get_hostaddrs().is_empty())
        || config
            .get_hostaddrs()
            .iter()
            .any(|address| !address.is_loopback())
    {
        return Err("only explicit local plaintext fixture database supported");
    }
    for host in config.get_hosts() {
        if !match host {
            Host::Tcp(host) => is_loopback(host),
            #[cfg(unix)]
            Host::Unix(path) => path.is_absolute(),
        } {
            return Err("remote plaintext database forbidden");
        }
    }
    config
        .ssl_mode(SslMode::Disable)
        .connect_timeout(Duration::from_secs(5));
    Ok(config)
}
#[derive(Serialize, Deserialize)]
struct Proof {
    table_id: Uuid,
    old_version: Option<Uuid>,
    old_rows: BTreeMap<String, Vec<serde_json::Value>>,
    timestamp: u64,
}
fn definitions() -> Vec<ResourceStringPromotion> {
    vec![ResourceStringPromotion {
        column_name: COLUMN.into(),
        attribute_key: KEY.into(),
    }]
}
fn scope(f: &Fixture) -> InstallationScope {
    InstallationScope {
        organization_id: OrgId::from(f.organization_id.clone()),
        installation_id: ClientId::from(f.resources.installation_id.clone()),
    }
}
fn snapshot(f: &Fixture, p: &Proof, revision: u64) -> SinkSnapshot {
    SinkSnapshot {
        version: ContractVersion::V1,
        reference: SinkReference {
            id: SinkId(f.sink_id),
            revision: SinkRevision(revision.into()),
        },
        installation: scope(f),
        allowed_producer_ids: vec![WorkloadId::from(f.resources.workload_id.clone())],
        destinations: vec![SignalDestination {
            signal: Signal::Logs,
            table_id: TableId(p.table_id),
            processing: ProcessingRevision {
                schema: SCHEMA,
                processor: logs_processor_revision(&if revision == 1 {
                    vec![]
                } else {
                    definitions()
                })
                .unwrap(),
            },
        }],
    }
}
async fn database() -> Result<PostgresSinkDatabase> {
    let (c, d) = local_database()?
        .connect(NoTls)
        .await
        .map_err(|_| "PG unavailable")?;
    tokio::spawn(async move {
        let _ = d.await;
    });
    PostgresSinkDatabase::open(c)
        .await
        .map_err(|_| "committed PG migrations failed")
}
fn save(run: &Path, p: &Proof) -> Result<()> {
    fs::write(
        run.join("proof.json"),
        serde_json::to_vec_pretty(p).map_err(|_| "proof encode")?,
    )
    .map_err(|_| "proof write")
}
fn load(run: &Path) -> Result<Proof> {
    serde_json::from_slice(&fs::read(run.join("proof.json")).map_err(|_| "proof missing")?)
        .map_err(|_| "proof invalid")
}
fn marker(f: &Fixture, i: usize) -> String {
    format!("resource-{}-{i:03}", f.run_id)
}
fn export(f: &Fixture, p: &Proof, phase: &str) -> ExportLogsServiceRequest {
    let indices: Vec<usize> = match phase {
        "old" => (0..2).collect(),
        "new" => (2..138).collect(),
        "duplicate" => vec![138],
        _ => vec![],
    };
    ExportLogsServiceRequest {
        resource_logs: indices
            .into_iter()
            .map(|i| {
                let value = match i {
                    0 | 132 => Some(Value::StringValue("gold".into())),
                    133 => Some(Value::StringValue("".into())),
                    134 => Some(Value::StringValue(" \t ".into())),
                    136 => Some(Value::IntValue(7)),
                    137 => None,
                    _ => Some(Value::StringValue("noise".into())),
                };
                let mut attributes = vec![KeyValue {
                    key_strindex: 0,
                    key: "service.name".into(),
                    value: Some(AnyValue {
                        value: Some(Value::StringValue("resource-proof".into())),
                    }),
                }];
                if i != 135 {
                    attributes.push(KeyValue {
                        key_strindex: 0,
                        key: KEY.into(),
                        value: Some(AnyValue { value }),
                    });
                }
                if phase == "duplicate" {
                    attributes.push(KeyValue {
                        key_strindex: 0,
                        key: KEY.into(),
                        value: Some(AnyValue {
                            value: Some(Value::StringValue("duplicate".into())),
                        }),
                    });
                }
                ResourceLogs {
                    resource: Some(Resource {
                        attributes,
                        dropped_attributes_count: 0,
                        entity_refs: vec![],
                    }),
                    schema_url: "resource-schema".into(),
                    scope_logs: vec![ScopeLogs {
                        scope: Some(InstrumentationScope {
                            name: "resource-proof".into(),
                            version: "1".into(),
                            ..Default::default()
                        }),
                        schema_url: "scope-schema".into(),
                        log_records: vec![LogRecord {
                            time_unix_nano: p.timestamp + i as u64,
                            observed_time_unix_nano: p.timestamp + i as u64 + 1,
                            severity_number: 9,
                            severity_text: "INFO".into(),
                            body: Some(AnyValue {
                                value: Some(Value::StringValue(marker(f, i))),
                            }),
                            flags: 1,
                            trace_id: vec![1; 16],
                            span_id: vec![2; 8],
                            event_name: format!("event-{i}"),
                            ..Default::default()
                        }],
                    }],
                }
            })
            .collect(),
    }
}
async fn seed(f: &Fixture, key: &str, run: &Path) -> Result<()> {
    if run.join("proof.json").exists() {
        return Err("refuse existing proof");
    }
    let c = installation_client(f, key, "https://scandal.spiraldb.dev")?;
    let active = c
        .installations()
        .current()
        .get()
        .await
        .map_err(|_| "installation unavailable")?
        .installation;
    if active.id != f.resources.installation_id
        || active.application_id != f.resources.application_id
        || active.organization_id != f.organization_id
        || active.status != InstallationStatus::Active
    {
        return Err("installation mismatch");
    }
    let project = c
        .project(&f.resources.project_id)
        .map_err(|_| "Project invalid")?;
    let meta = project.get().await.map_err(|_| "Project unavailable")?;
    if meta.organization_id != f.organization_id
        || meta.description.as_deref() != Some(format!("o11y-fixture-{}", f.run_id).as_str())
    {
        return Err("Project ownership mismatch");
    }
    let head = project
        .branch("main")
        .await
        .map_err(|_| "branch unavailable")?;
    if !matches!(head.table(TABLE_PATH).await, Err(SdkError::NotFound(_))) {
        return Err("refuse existing binding");
    }
    let table = project
        .write_table(RecordBatch::new_empty(logs_schema()))
        .await
        .map_err(|_| "Table create failed")?;
    let mut commit = head.commit();
    commit
        .create_table(TABLE_PATH, &table)
        .map_err(|_| "binding stage failed")?;
    commit
        .publish()
        .await
        .map_err(|_| "binding publish ambiguous")?;
    let p = Proof {
        table_id: table.identity().resource_id,
        old_version: None,
        old_rows: BTreeMap::new(),
        timestamp: u64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| "clock")?
                .as_nanos(),
        )
        .map_err(|_| "clock overflow")?,
    };
    let store = database().await?.installation(scope(f));
    if !matches!(
        store.named(SinkId(f.sink_id)).await,
        Err(DomainError::NotFound)
    ) {
        return Err("refuse existing sink");
    }
    store
        .create(NamedSink {
            name: format!("resource-{}", f.run_id),
            logs_binding: Some(
                TableBinding::new(f.resources.project_id.clone(), "main", TABLE_PATH)
                    .map_err(|_| "binding invalid")?,
            ),
            traces_binding: None,
            metrics_binding: None,
            log_resource_columns: vec![],
            sink: CurrentSink {
                lifecycle: SinkLifecycle::Active,
                snapshot: snapshot(f, &p, 1),
            },
        })
        .await
        .map_err(|_| "PG seed failed")?;
    save(run, &p)?;
    for phase in ["old", "new", "duplicate"] {
        fs::write(
            run.join(format!("{phase}.pb")),
            export(f, &p, phase).encode_to_vec(),
        )
        .map_err(|_| "payload write")?;
    }
    Ok(())
}
fn column<'a, T: 'static>(b: &'a RecordBatch, name: &str) -> Result<&'a T> {
    b.column_by_name(name)
        .and_then(|a| a.as_any().downcast_ref())
        .ok_or("native column missing/type")
}
fn canonical_row(b: &RecordBatch, row: usize) -> Result<Vec<serde_json::Value>> {
    use serde_json::{Value as Json, json};
    logs_schema()
        .fields()
        .iter()
        .map(|f| {
            let a = b.column_by_name(f.name()).ok_or("canonical missing")?;
            if a.is_null(row) {
                return Ok(Json::Null);
            }
            Ok(match f.data_type() {
                DataType::Utf8 => json!(column::<StringArray>(b, f.name())?.value(row)),
                DataType::Binary => json!(column::<BinaryArray>(b, f.name())?.value(row)),
                DataType::UInt64 => json!(column::<UInt64Array>(b, f.name())?.value(row)),
                DataType::Int32 => {
                    json!(column::<Int32Array>(b, f.name())?.value(row))
                }
                DataType::UInt32 => {
                    json!(column::<UInt32Array>(b, f.name())?.value(row))
                }
                _ => return Err("unexpected canonical type"),
            })
        })
        .collect()
}
fn expected_native(f: &Fixture, p: &Proof, i: usize, ingested: u64) -> Vec<serde_json::Value> {
    use serde_json::json;
    let req = export(f, p, if i < 2 { "old" } else { "new" });
    let r = &req.resource_logs[if i < 2 { i } else { i - 2 }];
    let s = &r.scope_logs[0];
    let l = &s.log_records[0];
    let revision = if i < 2 { 1 } else { 2 };
    vec![
        json!(l.time_unix_nano),
        json!(l.observed_time_unix_nano),
        json!(ingested),
        json!(l.severity_number),
        json!(l.severity_text),
        json!(marker(f, i)),
        json!("resource-proof"),
        json!(l.trace_id),
        json!(l.span_id),
        json!(l.flags),
        json!(l.event_name),
        json!(r.schema_url),
        json!(s.schema_url),
        json!(l.encode_to_vec()),
        json!(r.resource.as_ref().unwrap().encode_to_vec()),
        json!(s.scope.as_ref().unwrap().encode_to_vec()),
        json!(f.sink_id.to_string()),
        json!(revision),
        json!(SCHEMA.to_string()),
        json!(
            snapshot(f, p, revision).destinations[0]
                .processing
                .processor
                .to_string()
        ),
    ]
}
fn complete_markers(
    f: &Fixture,
    rows: &BTreeMap<String, Vec<serde_json::Value>>,
    count: usize,
) -> Result<()> {
    let wanted = (0..count).map(|i| marker(f, i)).collect::<Vec<_>>();
    if rows.keys().any(|key| !wanted.contains(key)) {
        return Err("unexpected phase marker");
    }
    if rows.len() != wanted.len() {
        return Err("publication pending");
    }
    Ok(())
}

fn validate_ingestion_clock(value: u64, lower: u64, upper: u64) -> Result<()> {
    if value == 0 || value < lower || value > upper {
        return Err("ingestion clock outside scenario");
    }
    Ok(())
}

async fn read(
    f: &Fixture,
    p: &Proof,
    t: &Table,
    old: bool,
) -> Result<BTreeMap<String, Vec<serde_json::Value>>> {
    let scan = t
        .scan(ScanOptions {
            limit: Some(139),
            batch_rows: Some(128),
            ..Default::default()
        })
        .await
        .map_err(|_| "oracle scan unavailable")?;
    if old {
        if scan.schema() != logs_schema() {
            return Err("retained old full schema changed");
        }
    } else {
        let schema = scan.schema();
        let field = schema
            .field_with_name(COLUMN)
            .map_err(|_| "promoted field missing")?;
        if field.data_type() != &DataType::Utf8 || !field.is_nullable() {
            return Err("promoted field incompatible");
        }
    }
    let read_time = u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "clock")?
            .as_nanos(),
    )
    .map_err(|_| "clock overflow")?;
    let mut stream = scan.into_stream();
    let mut seen = BTreeMap::new();
    while let Some(b) = stream.next_batch().await {
        let b = b.map_err(|_| "oracle batch unavailable")?;
        for row in 0..b.num_rows() {
            let name = column::<StringArray>(&b, "body_text")?.value(row);
            let i = (0..138)
                .find(|i| marker(f, *i) == name)
                .ok_or("unexpected marker")?;
            let native = canonical_row(&b, row)?;
            let ingested = column::<UInt64Array>(&b, "ingested_at_unix_nano")?;
            if ingested.is_null(row) || native != expected_native(f, p, i, ingested.value(row)) {
                return Err("canonical/proto/context mismatch");
            }
            validate_ingestion_clock(ingested.value(row), p.timestamp, read_time)?;
            if !old {
                let values = column::<StringArray>(&b, COLUMN)?;
                let actual = (!values.is_null(row)).then(|| values.value(row));
                let expected = match i {
                    0 | 1 | 135..=137 => None,
                    132 => Some("gold"),
                    133 => Some(""),
                    134 => Some(" \t "),
                    _ => Some("noise"),
                };
                if actual != expected {
                    return Err("promoted value mismatch");
                }
            }
            if seen.insert(name.to_owned(), native).is_some() {
                return Err("duplicate marker");
            }
        }
    }
    complete_markers(f, &seen, if old { 2 } else { 138 })?;
    Ok(seen)
}
async fn advance(f: &Fixture, key: &str, run: &Path) -> Result<()> {
    let mut p = load(run)?;
    if p.old_version.is_some() {
        return Err("refuse repeated advance");
    }
    let c = installation_client(f, key, "https://scandal.spiraldb.dev")?;
    let project = c
        .project(&f.resources.project_id)
        .map_err(|_| "Project invalid")?;
    let head = project
        .branch("main")
        .await
        .map_err(|_| "branch unavailable")?;
    let t = head
        .table(TABLE_PATH)
        .await
        .map_err(|_| "Table unavailable")?;
    if t.identity().resource_id != p.table_id {
        return Err("stable Table changed");
    }
    p.old_rows = read(f, &p, &t, true).await?;
    p.old_version = Some(t.identity().version_id);
    let altered = t
        .alter_schema([SchemaChange::AddColumn {
            field: Arc::new(Field::new(COLUMN, DataType::Utf8, true)),
            after: None,
        }])
        .await
        .map_err(|_| "alter failed")?;
    let mut commit = head.commit();
    commit.update_table(&altered).map_err(|_| "alter staging")?;
    commit
        .publish()
        .await
        .map_err(|_| "alter publication ambiguous")?;
    let store = database().await?.installation(scope(f));
    let mut named = store
        .named(SinkId(f.sink_id))
        .await
        .map_err(|_| "PG current missing")?;
    if named.sink.snapshot != snapshot(f, &p, 1) || !named.log_resource_columns.is_empty() {
        return Err("unexpected previous config");
    }
    named.log_resource_columns = definitions();
    named.sink.snapshot.destinations[0].processing.processor =
        logs_processor_revision(&definitions()).map_err(|_| "processor invalid")?;
    let next = store.replace(named).await.map_err(|_| "PG CAS failed")?;
    if next.sink.snapshot != snapshot(f, &p, 2) {
        return Err("PG revision mismatch");
    }
    save(run, &p)
}
async fn verify(f: &Fixture, key: &str, run: &Path) -> Result<()> {
    let p = load(run)?;
    let c = installation_client(f, key, "https://scandal.spiraldb.dev")?;
    let project = c
        .project(&f.resources.project_id)
        .map_err(|_| "Project invalid")?;
    let t = project
        .branch("main")
        .await
        .map_err(|_| "branch unavailable")?
        .table(TABLE_PATH)
        .await
        .map_err(|_| "Table unavailable")?;
    if t.identity().resource_id != p.table_id {
        return Err("stable Table changed");
    }
    let observed_rows = read(f, &p, &t, false).await?;
    let old = c.table_by_id(p.table_id, p.old_version.ok_or("old version missing")?);
    if read(f, &p, &old, true).await? != p.old_rows {
        return Err("old exact values changed");
    }
    let db = database().await?;
    let directory = db.directory();
    for revision in [1, 2] {
        let named = directory
            .retained_named(snapshot(f, &p, revision).reference)
            .await
            .map_err(|_| "retained PG missing")?;
        if named.sink.snapshot != snapshot(f, &p, revision)
            || named.logs_binding
                != Some(
                    TableBinding::new(f.resources.project_id.clone(), "main", TABLE_PATH)
                        .map_err(|_| "retained binding invalid")?,
                )
            || named.log_resource_columns != if revision == 1 { vec![] } else { definitions() }
        {
            return Err("retained PG mapping mismatch");
        }
    }
    let req = |value: Option<&str>| SearchLogsRequest {
        start_time_unix_nanos: p.timestamp,
        end_time_unix_nanos: p.timestamp + 1000,
        service_name: Some("resource-proof".into()),
        trace_id: None,
        span_id: None,
        resource_filters: value
            .map(|v: &str| {
                vec![ResourceStringFilter {
                    column_name: COLUMN.into(),
                    value: v.into(),
                }]
            })
            .unwrap_or_default(),
        minimum_severity: None,
        body_contains: None,
        max_rows: 1,
        max_response_bytes: 16384,
        deadline: Instant::now() + Duration::from_secs(20),
    };
    let searcher = SpiralLogsSearcher::new(
        project,
        "main".into(),
        TABLE_PATH.into(),
        scope(f),
        TableId(p.table_id),
    )
    .map_err(|_| "search setup")?
    .with_resource_promotions(definitions())
    .map_err(|_| "search defs")?;
    let control = searcher
        .search(&snapshot(f, &p, 2), req(None))
        .await
        .map_err(|_| "control search")?;
    if control.rows.len() != 1
        || control.rows[0].body_text.as_deref() != Some(marker(f, 0).as_str())
        || control.truncation.is_none()
    {
        return Err("sparse control vacuous");
    }
    for (value, index) in [("gold", 132), ("", 133), (" \t ", 134)] {
        let result = searcher
            .search(&snapshot(f, &p, 2), req(Some(value)))
            .await
            .map_err(|_| "native filtered search")?;
        if result.rows.len() != 1
            || result.truncation.is_some()
            || result.rows[0].body_text.as_deref() != Some(marker(f, index).as_str())
            || result.rows[0].resource_values.get(COLUMN) != Some(&Some(value.into()))
        {
            return Err("native sparse marker mismatch");
        }
    }
    let result = serde_json::json!({
        "table_id": p.table_id,
        "current_version": t.identity().version_id,
        "old_version": p.old_version,
        "published_rows": 138,
        "ingestion_clock_lower_unix_nanos": p.timestamp,
        "ingestion_clock_upper_unix_nanos": SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_|"clock")?.as_nanos().to_string(),
        "ingested_min": observed_rows.values().map(|r| r[2].as_u64().unwrap()).min(),
        "ingested_max": observed_rows.values().map(|r| r[2].as_u64().unwrap()).max(),
        "complete_unique_markers": true,
        "all_canonical_and_known_proto_context": true,
        "old_whole_schema_values_retained": true,
        "retained_pg_revisions": [1,2],
        "retained_logs_binding": {"project_id": f.resources.project_id, "branch":"main", "path":TABLE_PATH},
        "v2_definition": {"column_name":COLUMN,"attribute_key":KEY},
        "processor_v2": logs_processor_revision(&definitions()).unwrap(),
        "exact_sparse_matches": {"gold":1,"empty":1,"whitespace":1},
        "seeded_config_only": true,
        "human_oauth_qualified": false
    });
    fs::write(
        run.join("result.json"),
        serde_json::to_vec_pretty(&result).map_err(|_| "result encode")?,
    )
    .map_err(|_| "result write")?;
    Ok(())
}
async fn send(f: &Fixture, run: &Path, phase: &str, endpoint: &str, runtime: &str) -> Result<()> {
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(40))
        .build()
        .map_err(|_| "HTTP setup")?;
    let origin = Url::parse(endpoint).map_err(|_| "endpoint invalid")?;
    if origin.scheme() != "http" || origin.host_str() != Some("127.0.0.1") || origin.path() != "/" {
        return Err("loopback endpoint required");
    }
    let bytes = fs::read(run.join(format!("{phase}.pb"))).map_err(|_| "payload unavailable")?;
    let suffix = if phase == "duplicate" {
        format!("/sinks/{}/v1/logs", f.sink_id)
    } else {
        "/v1/logs".into()
    };
    let mut request = http
        .post(origin.join(&suffix).map_err(|_| "path")?)
        .header("content-type", "application/x-protobuf")
        .body(bytes);
    if phase == "duplicate" {
        request = request.bearer_auth(private_key(
            run.join("tokens/access.token")
                .to_str()
                .ok_or("token path")?,
        )?);
    }
    let response = request.send().await.map_err(|_| "export ambiguous")?;
    if phase == "duplicate" {
        if response.status().as_u16() != 400 {
            return Err("duplicate key not rejected");
        }
        return Ok(());
    }
    if response.status().as_u16() != 200 {
        return Err("Collector export not200");
    }
    let reply = ExportLogsServiceResponse::decode(
        response.bytes().await.map_err(|_| "response unavailable")?,
    )
    .map_err(|_| "official reply invalid")?;
    if reply
        .partial_success
        .is_some_and(|p| p.rejected_log_records != 0 || !p.error_message.is_empty())
    {
        return Err("partial success");
    }
    let token = private_key(
        run.join("tokens/access.token")
            .to_str()
            .ok_or("token path")?,
    )?;
    let api = O11yClient::new(runtime).map_err(|_| "generated client setup")?;
    let error = api
        .get_sink(
            AuthHeader::new(format!("Bearer {token}")),
            SinkId(f.sink_id),
        )
        .await
        .err()
        .ok_or("producer interactive access")?;
    let status = match error {
        CallError::Service(e) => e.status(),
        CallError::UnknownRemote(e) => e.status(),
        _ => return Err("interactive negative unavailable"),
    };
    if status != 401 {
        return Err("interactive negative not401");
    }
    let wrong = http
        .post(format!("{runtime}/sinks/{}/v1/logs", Uuid::new_v4()))
        .header("content-type", "application/x-protobuf")
        .bearer_auth(token)
        .body(Vec::new())
        .send()
        .await
        .map_err(|_| "wrong audience unavailable")?;
    if wrong.status().as_u16() != 401 {
        return Err("wrong audience not401");
    }
    Ok(())
}
fn validate_fixture(f: &Fixture) -> Result<()> {
    if f.version != 1
        || !f.provisioned
        || f.run_id.len() != 32
        || !f.run_id.bytes().all(|v| v.is_ascii_hexdigit())
        || !f.resources.project_id.starts_with("o11y-fixture-")
        || !f
            .resources
            .project_id
            .bytes()
            .all(|v| v.is_ascii_alphanumeric() || v == b'-')
    {
        return Err("explicit owned fixture required");
    }
    let origin = Url::parse(&f.origin).map_err(|_| "fixture origin invalid")?;
    if origin.scheme() != "https"
        || origin.origin().ascii_serialization() != f.origin
        || f.api_url != "https://api.spiraldb.dev"
        || f.auth_url != "https://auth.spiraldb.com"
    {
        return Err("fixture endpoints not canonical authorized stack");
    }
    Ok(())
}
fn loopback_origin(value: &str) -> Result<()> {
    let url = Url::parse(value).map_err(|_| "loopback origin invalid")?;
    if url.scheme() != "http"
        || url.host_str() != Some("127.0.0.1")
        || url.origin().ascii_serialization() != value
    {
        return Err("explicit loopback origin required");
    }
    Ok(())
}

#[tokio::main]
async fn main() {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let result = async {
        if args.len() < 4 {
            return Err("usage mode manifest appJWK run [phase endpoint runtime]");
        }
        let f: Fixture =
            serde_json::from_slice(&fs::read(&args[1]).map_err(|_| "manifest unavailable")?)
                .map_err(|_| "manifest invalid")?;
        validate_fixture(&f)?;
        if args[0] == "send" {
            if args.len() != 7 {
                return Err("send arguments invalid");
            }
            loopback_origin(&args[5])?;
            loopback_origin(&args[6])?;
        }
        let key = private_key(&args[2])?;
        let run = Path::new(&args[3]);
        match args[0].as_str() {
            "seed" => seed(&f, &key, run).await,
            "advance" => advance(&f, &key, run).await,
            "verify" => verify(&f, &key, run).await,
            "send" if args.len() == 7 => send(&f, run, &args[4], &args[5], &args[6]).await,
            _ => Err("unknown mode"),
        }
    };
    match tokio::time::timeout(Duration::from_secs(100), result).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            eprintln!("Resource qualification failed: {e}");
            std::process::exit(if e == "publication pending" { 2 } else { 1 })
        }
        Err(_) => {
            eprintln!("Resource qualification failed: deadline");
            std::process::exit(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use o11y_storage::{project_logs, project_logs_for_schema};
    use o11y_telemetry::Logs;
    use spiral::arrow_schema::Schema;
    fn fixture() -> Fixture {
        Fixture {
            version: 1,
            run_id: "test".into(),
            organization_id: "org_test".into(),
            api_url: "https://api.example".into(),
            auth_url: "https://auth.example".into(),
            origin: "https://proof.invalid".into(),
            sink_id: Uuid::new_v4(),
            resources: Resources {
                project_id: "proof".into(),
                application_id: "client_test".into(),
                installation_id: "inst_test".into(),
                workload_id: "work_test".into(),
            },
            provisioned: true,
        }
    }
    fn proof() -> Proof {
        Proof {
            table_id: Uuid::new_v4(),
            old_version: None,
            old_rows: BTreeMap::new(),
            timestamp: 100,
        }
    }
    #[test]
    fn all_canonical_expected_values_match_original_payloads_in_both_revisions() {
        let f = fixture();
        let p = proof();
        for (phase, revision, start) in [("old", 1, 0), ("new", 2, 2)] {
            let export = export(&f, &p, phase);
            let logs = Logs::decode(export.encode_to_vec()).unwrap();
            let b = project_logs(&logs, &snapshot(&f, &p, revision), 999).unwrap();
            for row in 0..b.num_rows() {
                assert_eq!(
                    canonical_row(&b, row).unwrap(),
                    expected_native(&f, &p, start + row, 999)
                );
            }
        }
    }
    #[test]
    fn coverage_requires_complete_unique_markers_not_just_count() {
        let f = fixture();
        let mut seen = BTreeMap::from([(marker(&f, 0), vec![]), (marker(&f, 2), vec![])]);
        assert_eq!(
            complete_markers(&f, &seen, 2),
            Err("unexpected phase marker")
        );
        seen.remove(&marker(&f, 2));
        assert_eq!(complete_markers(&f, &seen, 2), Err("publication pending"));
        seen.remove(&marker(&f, 2));
        seen.insert(marker(&f, 1), vec![]);
        complete_markers(&f, &seen, 2).unwrap();
    }
    #[test]
    fn fixture_endpoints_and_send_targets_are_checked_before_credential_use() {
        let mut f = fixture();
        f.run_id = "a".repeat(32);
        f.resources.project_id = "o11y-fixture-test".into();
        f.api_url = "https://api.spiraldb.dev".into();
        f.auth_url = "https://auth.spiraldb.com".into();
        validate_fixture(&f).unwrap();
        f.auth_url = "https://attacker.invalid".into();
        assert!(validate_fixture(&f).is_err());
        f.auth_url = "https://auth.spiraldb.com".into();
        f.origin.push_str("/path");
        assert!(validate_fixture(&f).is_err());
        loopback_origin("http://127.0.0.1:18080").unwrap();
        for origin in [
            "https://attacker.invalid",
            "http://localhost:18080",
            "http://127.0.0.1:18080/path",
            "http://user@127.0.0.1:18080",
        ] {
            assert!(loopback_origin(origin).is_err());
        }
    }
    #[test]
    fn ingestion_clock_is_bounded_by_independent_scenario_clocks() {
        validate_ingestion_clock(100, 100, 200).unwrap();
        validate_ingestion_clock(200, 100, 200).unwrap();
        for value in [0, 99, 201] {
            assert_eq!(
                validate_ingestion_clock(value, 100, 200),
                Err("ingestion clock outside scenario")
            );
        }
    }
    #[test]
    fn selected_cases_preserve_empty_whitespace_and_distinct_original_null_shapes() {
        let f = fixture();
        let p = proof();
        let request = export(&f, &p, "new");
        assert!(
            !request.resource_logs[133]
                .resource
                .as_ref()
                .unwrap()
                .attributes
                .iter()
                .any(|a| a.key == KEY)
        ); //135 missing
        assert!(
            request.resource_logs[135]
                .resource
                .as_ref()
                .unwrap()
                .attributes
                .iter()
                .any(|a| a.key == KEY && a.value.as_ref().unwrap().value.is_none())
        ); //137 explicit empty AnyValue
        let mut fields = logs_schema().fields().to_vec();
        fields.push(Arc::new(Field::new(COLUMN, DataType::Utf8, true)));
        let schema = Arc::new(Schema::new(fields));
        let b = project_logs_for_schema(
            &Logs::decode(request.encode_to_vec()).unwrap(),
            &snapshot(&f, &p, 2),
            999,
            &schema,
            &definitions(),
        )
        .unwrap();
        let values = column::<StringArray>(&b, COLUMN).unwrap();
        assert_eq!(
            (130..136)
                .map(|i| if values.is_null(i) {
                    None
                } else {
                    Some(values.value(i))
                })
                .collect::<Vec<_>>(),
            vec![Some("gold"), Some(""), Some(" \t "), None, None, None]
        );
        assert!(
            project_logs_for_schema(
                &Logs::decode(export(&f, &p, "duplicate").encode_to_vec()).unwrap(),
                &snapshot(&f, &p, 2),
                999,
                &schema,
                &definitions()
            )
            .is_err()
        );
    }
}
