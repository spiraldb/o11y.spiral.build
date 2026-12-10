//! Opt-in operational nullable-column/backfill proof; not an app promotion/enrichment API.
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::Path,
    sync::Arc,
    time::Duration,
};

use arrow_array::{Array, ArrayRef, BinaryArray, RecordBatch, StringArray, UInt64Array};
use arrow_schema::{DataType, Field, Schema};
use o11y_model::{
    ClientId, ContractVersion, InstallationScope, OrgId, ProcessingRevision, Signal,
    SignalDestination, SinkId, SinkReference, SinkRevision, SinkSnapshot, TableId,
};
use o11y_storage::{SpiralLogsWriter, logs_schema};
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
use reqwest::Url;
use serde::Deserialize;
use serde_json::{Value as Json, json};
use spiral::auth::TokenEndpoint;
use spiral::{
    Client, Error as SdkError, Project, PublishError, ROW_ID_COLUMN, ScanOptions, SchemaChange,
    Table,
    api::apps::objects::InstallationStatus,
    auth::{CredentialChain, PrivateKeyCredentials, PrivateKeyJwtProvider, TokenSource},
    http::default_http_client,
};
use uuid::Uuid;

type Result<T> = std::result::Result<T, &'static str>;
const PATH: &str = "schema_backfill_logs";
const EXTRA: &str = "qualification_customer_tier";
#[derive(Deserialize)]
struct Fixture {
    version: u32,
    run_id: String,
    name: String,
    organization_id: String,
    api_url: String,
    auth_url: String,
    sink_id: Uuid,
    resources: Resources,
    provisioned: bool,
}
#[derive(Deserialize)]
struct Resources {
    project_id: String,
    application_id: String,
    installation_id: String,
}
impl Fixture {
    fn client(&self, key: &str) -> Result<Client> {
        let auth: Url = self.auth_url.parse().map_err(|_| "auth origin invalid")?;
        let provider = PrivateKeyJwtProvider::new(
            default_http_client().map_err(|_| "HTTP setup failed")?,
            TokenEndpoint::discovered(&auth),
        )
        .with_credentials(
            PrivateKeyCredentials::from_jwk(self.resources.application_id.clone(), key)
                .map_err(|_| "app key invalid")?,
        );
        let source: TokenSource = CredentialChain::new(vec![provider.into()]).into();
        Client::builder()
            .api_url(&self.api_url)
            .auth_url(&self.auth_url)
            .scandal_url("https://scandal.spiraldb.dev")
            .trusted_issuer(&self.resources.installation_id, source)
            .build()
            .map_err(|_| "installation client failed")
    }
    fn scope(&self) -> InstallationScope {
        InstallationScope {
            organization_id: OrgId::from(self.organization_id.clone()),
            installation_id: ClientId::from(self.resources.installation_id.clone()),
        }
    }
    async fn project(&self, client: &Client) -> Result<Project> {
        let inst = client
            .installations()
            .current()
            .get()
            .await
            .map_err(|_| "live installation unavailable")?
            .installation;
        if inst.id != self.resources.installation_id
            || inst.application_id != self.resources.application_id
            || inst.organization_id != self.organization_id
            || inst.status != InstallationStatus::Active
        {
            return Err("live installation scope mismatch");
        }
        let project = client
            .project(&self.resources.project_id)
            .map_err(|_| "Project invalid")?;
        let info = project
            .get()
            .await
            .map_err(|_| "Project metadata unavailable")?;
        if info.organization_id != self.organization_id
            || info.description.as_deref() != Some(self.name.as_str())
        {
            return Err("Project ownership mismatch");
        }
        Ok(project)
    }
    fn snapshot(&self, id: Uuid) -> SinkSnapshot {
        SinkSnapshot {
            version: ContractVersion::V1,
            reference: SinkReference {
                id: SinkId(self.sink_id),
                revision: SinkRevision(1.into()),
            },
            installation: self.scope(),
            destinations: vec![SignalDestination {
                signal: Signal::Logs,
                table_id: TableId(id),
                processing: ProcessingRevision {
                    schema: Uuid::from_u128(0x914b1e43_7696_4dbb_9b65_6137b10f753c),
                    processor: Uuid::from_u128(0xb9e49b41_3579_4f4c_a272_d580a9562e03),
                },
            }],
            allowed_producer_ids: vec![],
        }
    }
}
fn private(path: &Path) -> Result<String> {
    use std::os::unix::fs::PermissionsExt;
    let info = fs::symlink_metadata(path).map_err(|_| "private key unavailable")?;
    if !info.is_file() || info.permissions().mode() & 0o077 != 0 || info.len() > 65536 {
        return Err("private key permissions/size invalid");
    }
    fs::read_to_string(path).map_err(|_| "private key unreadable")
}
fn attr(key: &str, value: &str) -> KeyValue {
    KeyValue {
        key: key.into(),
        value: Some(AnyValue {
            value: Some(Value::StringValue(value.into())),
        }),
        key_strindex: 0,
    }
}
struct LogInput {
    logs: Logs,
    records: BTreeMap<String, Vec<u8>>,
    resource: Vec<u8>,
    scope: Vec<u8>,
}
fn payload(f: &Fixture, phase: &str, count: usize) -> Result<LogInput> {
    let records = (0..count)
        .map(|i| LogRecord {
            time_unix_nano: 1_700_000_000_000_000_001 + i as u64,
            observed_time_unix_nano: 1_700_000_000_000_000_002 + i as u64,
            severity_number: 9,
            severity_text: "INFO".into(),
            body: Some(AnyValue {
                value: Some(Value::StringValue(format!("{}:{phase}:{i}", f.run_id))),
            }),
            attributes: vec![attr(
                "customer.tier",
                if i % 2 == 0 { "gold" } else { "silver" },
            )],
            trace_id: vec![1; 16],
            span_id: vec![2; 8],
            ..Default::default()
        })
        .collect::<Vec<_>>();
    let expected = records
        .iter()
        .map(|record| {
            let Some(Value::StringValue(body)) =
                record.body.as_ref().and_then(|v| v.value.as_ref())
            else {
                unreachable!()
            };
            (body.clone(), record.encode_to_vec())
        })
        .collect();
    let resource = Resource {
        attributes: vec![attr(
            "service.name",
            &format!("schema-backfill-{}", f.run_id),
        )],
        ..Default::default()
    };
    let scope = InstrumentationScope {
        name: "schema-backfill-qualification".into(),
        ..Default::default()
    };
    let export = ExportLogsServiceRequest {
        resource_logs: vec![ResourceLogs {
            resource: Some(resource.clone()),
            scope_logs: vec![ScopeLogs {
                scope: Some(scope.clone()),
                log_records: records,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };
    Ok(LogInput {
        logs: Logs::decode(export.encode_to_vec()).map_err(|_| "official logs encoding failed")?,
        records: expected,
        resource: resource.encode_to_vec(),
        scope: scope.encode_to_vec(),
    })
}
struct Row {
    canonical: Vec<ArrayRef>,
    body: String,
    extra: Option<String>,
}
struct View {
    rows: BTreeMap<u64, Row>,
    schema: Arc<Schema>,
    fragments: Option<BTreeSet<Uuid>>,
    version: Uuid,
}
fn column<'a, T: 'static>(batch: &'a RecordBatch, name: &str) -> Result<&'a T> {
    batch
        .column_by_name(name)
        .and_then(|v| v.as_any().downcast_ref())
        .ok_or("native column unavailable/type mismatch")
}
fn record_unique_marker(seen: &mut BTreeSet<String>, marker: &str) -> Result<()> {
    if !seen.insert(marker.to_owned()) {
        return Err("duplicate known marker observed");
    }
    Ok(())
}
async fn read(
    table: &Table,
    expected: &BTreeMap<String, Vec<u8>>,
    resource: &[u8],
    scope: &[u8],
) -> Result<View> {
    let scan = table
        .scan(ScanOptions {
            row_id_column: Some(ROW_ID_COLUMN.into()),
            limit: Some(501),
            batch_rows: Some(128),
            ..Default::default()
        })
        .await
        .map_err(|_| "exact scan unavailable")?;
    let schema = scan.schema();
    let fragments = scan
        .splits()
        .iter()
        .map(|s| s.fragment_id)
        .collect::<Option<BTreeSet<_>>>();
    let mut stream = scan.into_stream();
    let mut rows = BTreeMap::new();
    let mut seen = BTreeSet::new();
    while let Some(batch) = stream.next_batch().await {
        let batch = batch.map_err(|_| "exact scan batch unavailable")?;
        let ids = column::<UInt64Array>(&batch, ROW_ID_COLUMN)?;
        let bodies = column::<StringArray>(&batch, "body_text")?;
        let raw = column::<BinaryArray>(&batch, "log_record_proto")?;
        let resources = column::<BinaryArray>(&batch, "resource_proto")?;
        let scopes = column::<BinaryArray>(&batch, "scope_proto")?;
        let extra = if batch.column_by_name(EXTRA).is_some() {
            Some(column::<StringArray>(&batch, EXTRA)?)
        } else {
            None
        };
        for row in 0..batch.num_rows() {
            if ids.is_null(row)
                || bodies.is_null(row)
                || raw.is_null(row)
                || resources.is_null(row)
                || scopes.is_null(row)
            {
                return Err("required native/proto value null");
            }
            let body = bodies.value(row);
            record_unique_marker(&mut seen, body)?;
            if expected.get(body).map(Vec::as_slice) != Some(raw.value(row))
                || resources.value(row) != resource
                || scopes.value(row) != scope
            {
                return Err("known protobuf/context mismatch");
            }
            let canonical = logs_schema()
                .fields()
                .iter()
                .map(|field| {
                    batch
                        .column_by_name(field.name())
                        .map(|v| v.slice(row, 1))
                        .ok_or("canonical column absent")
                })
                .collect::<Result<Vec<_>>>()?;
            let extra =
                extra.and_then(|value| (!value.is_null(row)).then(|| value.value(row).to_owned()));
            if rows
                .insert(
                    ids.value(row),
                    Row {
                        canonical,
                        body: body.into(),
                        extra,
                    },
                )
                .is_some()
            {
                return Err("duplicate real RowID");
            }
            if rows.len() > 500 {
                return Err("row budget exceeded");
            }
        }
    }
    if rows.len() != expected.len() || seen != expected.keys().cloned().collect() {
        return Err("known row cardinality mismatch");
    }
    Ok(View {
        rows,
        schema,
        fragments,
        version: table.identity().version_id,
    })
}
fn require_same_schema(before: &Schema, after: &Schema) -> Result<()> {
    if before != after {
        return Err("retained exact schema mismatch");
    }
    Ok(())
}
fn preserved(before: &View, after: &View) -> Result<()> {
    for field in logs_schema().fields() {
        if before
            .schema
            .field_with_name(field.name())
            .map_err(|_| "old canonical schema absent")?
            != after
                .schema
                .field_with_name(field.name())
                .map_err(|_| "new canonical schema absent")?
        {
            return Err("canonical schema changed");
        }
    }
    for (id, row) in &before.rows {
        let next = after.rows.get(id).ok_or("real RowID lost")?;
        if row.body != next.body
            || row
                .canonical
                .iter()
                .zip(&next.canonical)
                .any(|(left, right)| left.to_data() != right.to_data())
        {
            return Err("canonical native/proto values changed");
        }
    }
    Ok(())
}
fn coverage(view: &View, filled: &BTreeMap<u64, String>) -> Result<()> {
    for (id, row) in &view.rows {
        if row.extra.as_ref() != filled.get(id) {
            return Err("partial backfill/null coverage mismatch");
        }
    }
    Ok(())
}
fn patch_batch(values: &BTreeMap<u64, String>) -> Result<RecordBatch> {
    RecordBatch::try_new(
        Arc::new(Schema::new(vec![
            Field::new(ROW_ID_COLUMN, DataType::UInt64, false),
            Field::new(EXTRA, DataType::Utf8, true),
        ])),
        vec![
            Arc::new(UInt64Array::from_iter_values(values.keys().copied())),
            Arc::new(StringArray::from_iter_values(
                values.values().map(String::as_str),
            )),
        ],
    )
    .map_err(|_| "typed patch batch invalid")
}
async fn patch(table: &Table, values: &BTreeMap<u64, String>) -> Result<Table> {
    let mut write = table
        .writer()
        .await
        .map_err(|_| "patch writer unavailable")?;
    write
        .patch_rows(patch_batch(values)?)
        .await
        .map_err(|_| "RowID patch rejected")?;
    write
        .finish()
        .await
        .map_err(|_| "patch version finish failed")
}
fn stage(name: &str, view: &View) -> Json {
    json!({"stage":name,"extra_column_present":view.schema.field_with_name(EXTRA).is_ok(),"version_id":view.version,"rows":view.rows.len(),"filled":view.rows.values().filter(|r|r.extra.is_some()).count(),"null":view.rows.values().filter(|r|r.extra.is_none()).count(),"fragment_ids":view.fragments})
}
async fn qualify() -> Result<()> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.len() != 3 {
        return Err("usage: qualify_schema_backfill OWNED_MANIFEST PRIVATE_APP_JWK EVIDENCE_FILE");
    }
    let f: Fixture =
        serde_json::from_slice(&fs::read(&args[0]).map_err(|_| "manifest unavailable")?)
            .map_err(|_| "manifest invalid")?;
    if f.version != 1
        || !f.provisioned
        || f.run_id.len() != 32
        || f.name != format!("o11y-fixture-{}", f.run_id)
        || !f.resources.project_id.starts_with("o11y-fixture-")
        || f.api_url != "https://api.spiraldb.dev"
        || f.auth_url != "https://auth.spiraldb.com"
    {
        return Err("explicit owned canonical fixture required");
    }
    let key = private(Path::new(&args[1]))?;
    let client = f.client(&key)?;
    let project = f.project(&client).await?;
    let reader = f.client(&key)?;
    let independent = f.project(&reader).await?;
    let head = project
        .branch("main")
        .await
        .map_err(|_| "initial branch unavailable")?;
    match head.table(PATH).await {
        Err(SdkError::NotFound(_)) => {}
        _ => return Err("refusing existing Table binding"),
    }
    let empty = project
        .write_table(RecordBatch::new_empty(logs_schema()))
        .await
        .map_err(|_| "empty Table create failed")?;
    let id = empty.identity().resource_id;
    let mut create = head.commit();
    create
        .create_table(PATH, &empty)
        .map_err(|_| "Table staging failed")?;
    create
        .publish()
        .await
        .map_err(|_| "Table publication failed or ambiguous")?;
    println!(
        "{}",
        json!({"owned_table_id":id,"project_id":f.resources.project_id,"path":PATH})
    );
    let snapshot = f.snapshot(id);
    let writer = SpiralLogsWriter::new(
        project.clone(),
        "main".into(),
        PATH.into(),
        f.scope(),
        TableId(id),
    )
    .map_err(|_| "writer target invalid")?;
    let mut expected = BTreeMap::new();
    let mut resource = Vec::new();
    let mut scope = Vec::new();
    for phase in ["old-a", "old-b"] {
        let LogInput {
            logs,
            records,
            resource: res,
            scope: sc,
        } = payload(&f, phase, 3)?;
        writer
            .publish(&snapshot, &logs)
            .await
            .map_err(|_| "initial app publication failed or ambiguous")?;
        expected.extend(records);
        resource = res;
        scope = sc;
    }
    let old = independent
        .branch("main")
        .await
        .map_err(|_| "old branch unavailable")?
        .table(PATH)
        .await
        .map_err(|_| "old Table unavailable")?;
    let before = read(&old, &expected, &resource, &scope).await?;
    if before.schema.field_with_name(EXTRA).is_ok() {
        return Err("extra field already exists");
    }
    let expected_old = expected.clone();
    let head = project
        .branch("main")
        .await
        .map_err(|_| "alter branch unavailable")?;
    let source = head
        .table(PATH)
        .await
        .map_err(|_| "alter source unavailable")?;
    let altered = source
        .alter_schema([SchemaChange::AddColumn {
            field: Arc::new(Field::new(EXTRA, DataType::Utf8, true)),
            after: None,
        }])
        .await
        .map_err(|_| "public nullable alter_schema failed")?;
    let mut commit = head.commit();
    commit
        .update_table(&altered)
        .map_err(|_| "alter staging failed")?;
    commit
        .publish()
        .await
        .map_err(|_| "alter publication failed or ambiguous")?;
    let altered = independent
        .branch("main")
        .await
        .map_err(|_| "altered branch unavailable")?
        .table(PATH)
        .await
        .map_err(|_| "altered Table unavailable")?;
    let nulls = read(&altered, &expected, &resource, &scope).await?;
    let extra_field = nulls
        .schema
        .field_with_name(EXTRA)
        .map_err(|_| "nullable added field absent")?;
    if extra_field.data_type() != &DataType::Utf8 || !extra_field.is_nullable() {
        return Err("added field type/nullability mismatch");
    }
    preserved(&before, &nulls)?;
    coverage(&nulls, &BTreeMap::new())?;
    let LogInput { logs, records, .. } = payload(&f, "after-alter", 2)?;
    writer
        .publish(&snapshot, &logs)
        .await
        .map_err(|_| "schema-aware app append failed or ambiguous")?;
    expected.extend(records);
    let head = project
        .branch("main")
        .await
        .map_err(|_| "patch base branch unavailable")?;
    let base = head
        .table(PATH)
        .await
        .map_err(|_| "patch base Table unavailable")?;
    let prepatch = read(&base, &expected, &resource, &scope).await?;
    let expected_prepatch = expected.clone();
    preserved(&before, &prepatch)?;
    coverage(&prepatch, &BTreeMap::new())?;
    let mut filled = BTreeMap::new();
    for (row_id, row) in &before.rows {
        if row.body.ends_with("old-a:0") {
            filled.insert(*row_id, "gold".into());
        }
        if row.body.ends_with("old-b:1") {
            filled.insert(*row_id, "silver".into());
        }
    }
    if filled.len() != 2 {
        return Err("real RowID subset selection failed");
    }
    let LogInput { logs, records, .. } = payload(&f, "concurrent-append", 2)?;
    let (patch_result, append_result) =
        tokio::join!(patch(&base, &filled), writer.publish(&snapshot, &logs));
    let stale = patch_result?;
    append_result.map_err(|_| "concurrent app publication failed or ambiguous")?;
    expected.extend(records);
    let mut stale_commit = head.commit();
    stale_commit
        .update_table(&stale)
        .map_err(|_| "stale patch staging failed")?;
    let conflict = match stale_commit.publish().await {
        Err(PublishError::Conflict(_)) => "conflict",
        Err(PublishError::BranchMoved { .. }) => "branch_moved",
        _ => return Err("stale patch did not produce definite conflict"),
    };
    let head = project
        .branch("main")
        .await
        .map_err(|_| "retry branch unavailable")?;
    let latest = head
        .table(PATH)
        .await
        .map_err(|_| "retry source unavailable")?;
    let appended = read(&latest, &expected, &resource, &scope).await?;
    preserved(&prepatch, &appended)?;
    coverage(&appended, &BTreeMap::new())?;
    let retry = patch(&latest, &filled).await?;
    let mut commit = head.commit();
    commit
        .update_table(&retry)
        .map_err(|_| "retry staging failed")?;
    commit
        .publish()
        .await
        .map_err(|_| "retry publication failed or ambiguous")?;
    let patched = independent
        .branch("main")
        .await
        .map_err(|_| "patched branch unavailable")?
        .table(PATH)
        .await
        .map_err(|_| "patched Table unavailable")?;
    let partial = read(&patched, &expected, &resource, &scope).await?;
    preserved(&appended, &partial)?;
    coverage(&partial, &filled)?;
    let LogInput { logs, records, .. } = payload(&f, "after-backfill", 2)?;
    writer
        .publish(&snapshot, &logs)
        .await
        .map_err(|_| "post-backfill app append failed or ambiguous")?;
    expected.extend(records);
    let final_table = independent
        .branch("main")
        .await
        .map_err(|_| "final branch unavailable")?
        .table(PATH)
        .await
        .map_err(|_| "final Table unavailable")?;
    if final_table.identity().resource_id != id {
        return Err("stable Table identity changed");
    }
    let final_view = read(&final_table, &expected, &resource, &scope).await?;
    preserved(&partial, &final_view)?;
    coverage(&final_view, &filled)?;
    let retained = reader.table_by_id(id, old.identity().version_id);
    let old_again = read(&retained, &expected_old, &resource, &scope).await?;
    preserved(&before, &old_again)?;
    if old_again.schema != before.schema || old_again.rows.len() != 6 {
        return Err("old exact snapshot changed");
    }
    let prepatch_again = read(
        &reader.table_by_id(id, base.identity().version_id),
        &expected_prepatch,
        &resource,
        &scope,
    )
    .await?;
    require_same_schema(&prepatch.schema, &prepatch_again.schema)?;
    preserved(&prepatch, &prepatch_again)?;
    coverage(&prepatch_again, &BTreeMap::new())?;
    let evidence = json!({"operational_schema_backfill_only":true,"table_id":id,"project_id":f.resources.project_id,"path":PATH,"extra_column":EXTRA,"total_published_rows":final_view.rows.len(),"partial_backfill_row_ids":filled.keys().map(u64::to_string).collect::<Vec<_>>(),"stale_publish_result":conflict,"concurrency_scope":"patch version preparation overlaps real app append; stale Catalog publication occurs after append acknowledgement","raw_file_identity_proven":false,"canonical_all_v1_columns_equal_for_retained_row_ids":true,"known_proto_context_equal":true,"complete_unique_marker_set_equal":true,"old_exact_versions_retained":true,"both_retained_full_schemas_equal":true,"additional_table_enrichment_qualified":false,"configured_promotion_qualified":false,"stages":[stage("before-alter",&before),stage("alter-existing-null",&nulls),stage("append-after-alter-null",&prepatch),stage("append-wins-stale-patch",&appended),stage("partial-backfill",&partial),stage("append-after-backfill",&final_view)]});
    fs::write(
        &args[2],
        serde_json::to_vec_pretty(&evidence).map_err(|_| "evidence encoding failed")?,
    )
    .map_err(|_| "evidence write failed")?;
    println!("{evidence}");
    Ok(())
}
#[tokio::main]
async fn main() {
    match tokio::time::timeout(Duration::from_secs(240), qualify()).await {
        Ok(Ok(())) => {}
        Ok(Err(stage)) => {
            eprintln!("Schema/backfill qualification failed: {stage}");
            std::process::exit(1)
        }
        Err(_) => {
            eprintln!("Schema/backfill qualification deadline; outcome may be ambiguous");
            std::process::exit(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retained_added_field_cannot_disappear_or_change_nullability() {
        let expected = Schema::new(vec![Field::new(EXTRA, DataType::Utf8, true)]);
        assert!(require_same_schema(&expected, &expected).is_ok());
        assert!(require_same_schema(&expected, &Schema::empty()).is_err());
        let changed = Schema::new(vec![Field::new(EXTRA, DataType::Utf8, false)]);
        assert!(require_same_schema(&expected, &changed).is_err());
    }
    #[test]
    fn duplicate_marker_cannot_mask_a_missing_expected_marker() {
        let mut seen = BTreeSet::new();
        record_unique_marker(&mut seen, "first").unwrap();
        assert!(record_unique_marker(&mut seen, "first").is_err());
        record_unique_marker(&mut seen, "second").unwrap();
        assert_eq!(seen, BTreeSet::from(["first".into(), "second".into()]));
    }
    #[test]
    fn partial_patch_keeps_real_uint64_ids_exact_and_pairs_values() {
        let values = BTreeMap::from([(u64::MAX - 1, "gold".into()), (u64::MAX, "silver".into())]);
        let batch = patch_batch(&values).unwrap();
        let ids = column::<UInt64Array>(&batch, ROW_ID_COLUMN).unwrap();
        let tiers = column::<StringArray>(&batch, EXTRA).unwrap();
        assert_eq!(ids.values(), &[u64::MAX - 1, u64::MAX]);
        assert_eq!((tiers.value(0), tiers.value(1)), ("gold", "silver"));
        assert!(
            !batch
                .schema()
                .field_with_name(ROW_ID_COLUMN)
                .unwrap()
                .is_nullable()
        );
        assert!(batch.schema().field_with_name(EXTRA).unwrap().is_nullable());
    }
    #[test]
    fn missing_values_and_wrong_row_assignments_do_not_count_as_coverage() {
        let rows = BTreeMap::from([
            (
                1,
                Row {
                    canonical: vec![],
                    body: "a".into(),
                    extra: Some("gold".into()),
                },
            ),
            (
                2,
                Row {
                    canonical: vec![],
                    body: "b".into(),
                    extra: None,
                },
            ),
        ]);
        let view = View {
            rows,
            schema: logs_schema(),
            fragments: None,
            version: Uuid::nil(),
        };
        assert!(coverage(&view, &BTreeMap::from([(1, "gold".into())])).is_ok());
        assert!(coverage(&view, &BTreeMap::from([(2, "gold".into())])).is_err());
    }
}
