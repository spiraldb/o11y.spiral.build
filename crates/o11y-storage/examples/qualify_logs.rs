//! Opt-in real-service test. Only run against an explicitly owned disposable fixture Project.
//! Uses a registered app JWK and renewable installation tokens, never ambient/user tokens.
use o11y_storage::VortexExpressionExt;
use std::env;
use std::fs;
use std::time::{Duration, Instant};

use arrow_array::{Array, BinaryArray, Int32Array, RecordBatch, StringArray, UInt64Array};
use o11y_model::{
    ClientId, ContractVersion, InstallationScope, OrgId, ProcessingRevision, Signal,
    SignalDestination, SinkId, SinkReference, SinkRevision, SinkSnapshot, TableId,
};
use o11y_storage::{
    LogSearchLimit, SearchLogsRequest, SpiralLogsSearcher, SpiralLogsWriter, logs_schema,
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
use reqwest::Url;
use serde::Deserialize;
use spiral::auth::{CredentialChain, PrivateKeyCredentials, PrivateKeyJwtProvider, TokenSource};
use spiral::http::default_http_client;
use spiral::{Client, Error as SdkError, Expression, ScanOptions};
use uuid::Uuid;
use vortex_array::expr::{col, eq, lit, or};

const TABLE_PATH: &str = "logs_qualification";
#[derive(Deserialize)]
struct Fixture {
    version: u32,
    run_id: String,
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

fn client(fixture: &Fixture, key: &str, scandal: &str) -> Result<Client, &'static str> {
    let auth: Url = fixture
        .auth_url
        .parse()
        .map_err(|_| "invalid auth endpoint")?;
    let credentials =
        PrivateKeyCredentials::from_jwk(fixture.resources.application_id.clone(), key)
            .map_err(|_| "invalid app key")?;
    let provider = PrivateKeyJwtProvider::new(
        default_http_client().map_err(|_| "HTTP client setup failed")?,
        &auth,
    )
    .map_err(|_| "app provider setup failed")?
    .with_credentials(credentials);
    let source: TokenSource = CredentialChain::new(vec![provider.into()]).into();
    Client::builder()
        .api_url(&fixture.api_url)
        .auth_url(&fixture.auth_url)
        .scandal_url(scandal)
        .trusted_issuer(&fixture.resources.installation_id, source)
        .build()
        .map_err(|_| "installation client setup failed")
}
fn logs(marker: &str) -> (Logs, LogRecord) {
    let record = LogRecord {
        time_unix_nano: 1_700_000_000_000_000_001,
        observed_time_unix_nano: 1_700_000_000_000_000_002,
        severity_number: 9,
        severity_text: "INFO".into(),
        body: Some(AnyValue {
            value: Some(Value::StringValue(marker.into())),
        }),
        trace_id: vec![1; 16],
        span_id: vec![2; 8],
        attributes: vec![KeyValue {
            key: "exact_integer".into(),
            value: Some(AnyValue {
                value: Some(Value::IntValue(9_007_199_254_740_993)),
            }),
            key_strindex: 0,
        }],
        ..Default::default()
    };
    let export = ExportLogsServiceRequest {
        resource_logs: vec![ResourceLogs {
            resource: Some(Resource {
                attributes: vec![KeyValue {
                    key: "service.name".into(),
                    value: Some(AnyValue {
                        value: Some(Value::StringValue("o11y-qualification".into())),
                    }),
                    key_strindex: 0,
                }],
                ..Default::default()
            }),
            scope_logs: vec![ScopeLogs {
                scope: Some(InstrumentationScope {
                    name: "o11y-storage-qualification".into(),
                    ..Default::default()
                }),
                log_records: vec![record.clone()],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };
    (
        Logs::decode(export.encode_to_vec()).expect("official export encoding"),
        record,
    )
}

async fn qualify() -> Result<(), &'static str> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.len() != 3 {
        return Err(
            "usage: qualify_logs OWNED_FIXTURE_MANIFEST PRIVATE_APP_JWK REMOTE_SCANDAL_URL",
        );
    }
    let fixture: Fixture =
        serde_json::from_slice(&fs::read(&args[0]).map_err(|_| "fixture file unavailable")?)
            .map_err(|_| "invalid fixture manifest")?;
    if fixture.version != 1
        || !fixture.provisioned
        || !fixture.resources.project_id.starts_with("o11y-fixture-")
        || fixture.run_id.len() != 32
    {
        return Err("not an explicitly provisioned o11y fixture Project");
    }
    let key = fs::read_to_string(&args[1]).map_err(|_| "app key file unavailable")?;
    let writer_client = client(&fixture, &key, &args[2])?;
    let project = writer_client
        .project(&fixture.resources.project_id)
        .map_err(|_| "invalid fixture Project ID")?;
    let head = project
        .branch("main")
        .await
        .map_err(|_| "fixture branch lookup failed")?;
    let table = match head.table(TABLE_PATH).await {
        Ok(table) => table,
        Err(SdkError::NotFound(_)) => {
            let table = project
                .write_table(RecordBatch::new_empty(logs_schema()))
                .await
                .map_err(|_| "empty Table write failed")?;
            let mut commit = head.commit();
            commit
                .create_table(TABLE_PATH, &table)
                .map_err(|_| "Table binding staging failed")?;
            let head = commit
                .publish()
                .await
                .map_err(|_| "Table binding publication failed or ambiguous")?;
            head.table(TABLE_PATH)
                .await
                .map_err(|_| "published Table reopen failed")?
        }
        Err(_) => return Err("Table lookup failed"),
    };
    let table_id = TableId(table.identity().resource_id);
    // Resource identity is printed before subsequent mutations so root can coordinate cleanup
    // even if a later stage fails. Credentials and raw upstream errors never leave this process.
    println!(
        "owned Project={} branch=main Table={} path={TABLE_PATH}",
        fixture.resources.project_id, table_id
    );
    let installation = InstallationScope {
        organization_id: OrgId::from(fixture.organization_id.clone()),
        installation_id: ClientId::from(fixture.resources.installation_id.clone()),
    };
    let snapshot = SinkSnapshot {
        version: ContractVersion::V1,
        reference: SinkReference {
            id: SinkId(fixture.sink_id),
            revision: SinkRevision(1.into()),
        },
        installation: installation.clone(),
        destinations: vec![SignalDestination {
            signal: Signal::Logs,
            table_id: table_id.clone(),
            processing: ProcessingRevision {
                schema: Uuid::new_v4(),
                processor: Uuid::new_v4(),
            },
        }],
        allowed_producer_ids: vec![],
    };
    let writer = SpiralLogsWriter::new(
        project,
        "main".into(),
        TABLE_PATH.into(),
        installation,
        table_id.clone(),
    )
    .map_err(|_| "resolved target invalid")?;
    let attempt = Uuid::new_v4();
    let mut expected = Vec::new();
    for suffix in ["first", "second"] {
        let marker = format!("{}:{attempt}:{suffix}", fixture.run_id);
        let (logs, record) = logs(&marker);
        writer
            .publish(&snapshot, &logs)
            .await
            .map_err(|_| "logs append/publication failed or ambiguous")?;
        expected.push((marker, record));
    }
    let reader_client = client(&fixture, &key, &args[2])?;
    let reopened = reader_client
        .project(&fixture.resources.project_id)
        .map_err(|_| "reader Project invalid")?
        .table("main", TABLE_PATH)
        .await
        .map_err(|_| "independent Table reopen failed")?;
    if reopened.identity().resource_id != table_id.0 {
        return Err("stable Table ID changed");
    }
    // Independent reader selects this run's exact markers before its bound, so reruns
    // remain valid after earlier sparse fixtures have accumulated.
    let mut stream = reopened
        .scan(ScanOptions {
            filter: Some(
                Expression::new(or(
                    eq(col("body_text"), lit(expected[0].0.clone())),
                    eq(col("body_text"), lit(expected[1].0.clone())),
                ))
                .map_err(|_| "independent reader predicate invalid")?,
            ),
            limit: Some(100),
            batch_rows: Some(32),
            ..Default::default()
        })
        .await
        .map_err(|_| "independent scan planning failed")?
        .into_stream();
    let mut found = [false; 2];
    while let Some(batch) = stream.next_batch().await {
        let batch = batch.map_err(|_| "independent scan stream failed")?;
        let body = batch
            .column_by_name("body_text")
            .and_then(|v| v.as_any().downcast_ref::<StringArray>())
            .ok_or("body projection missing")?;
        let service = batch
            .column_by_name("service_name")
            .and_then(|v| v.as_any().downcast_ref::<StringArray>())
            .ok_or("service projection missing")?;
        let encoded = batch
            .column_by_name("log_record_proto")
            .and_then(|v| v.as_any().downcast_ref::<BinaryArray>())
            .ok_or("protobuf projection missing")?;
        for row in 0..batch.num_rows() {
            for (index, (marker, record)) in expected.iter().enumerate() {
                if !body.is_null(row) && body.value(row) == marker {
                    if service.is_null(row) || service.value(row) != "o11y-qualification" {
                        return Err("service projection mismatch");
                    }
                    let timestamp = batch
                        .column_by_name("time_unix_nano")
                        .and_then(|v| v.as_any().downcast_ref::<UInt64Array>())
                        .ok_or("timestamp projection missing")?;
                    let severity = batch
                        .column_by_name("severity_number")
                        .and_then(|v| v.as_any().downcast_ref::<Int32Array>())
                        .ok_or("severity projection missing")?;
                    if timestamp.value(row) != record.time_unix_nano
                        || severity.value(row) != record.severity_number
                    {
                        return Err("native timestamp/severity mismatch");
                    }
                    let resource = batch
                        .column_by_name("resource_proto")
                        .and_then(|v| v.as_any().downcast_ref::<BinaryArray>())
                        .ok_or("Resource protobuf missing")?;
                    let scope = batch
                        .column_by_name("scope_proto")
                        .and_then(|v| v.as_any().downcast_ref::<BinaryArray>())
                        .ok_or("Scope protobuf missing")?;
                    let resource = Resource::decode(resource.value(row))
                        .map_err(|_| "Resource protobuf invalid")?;
                    let scope = InstrumentationScope::decode(scope.value(row))
                        .map_err(|_| "Scope protobuf invalid")?;
                    if scope.name != "o11y-storage-qualification"
                        || resource.attributes.len() != 1
                        || resource.attributes[0]
                            .value
                            .as_ref()
                            .and_then(|v| v.value.as_ref())
                            != Some(&Value::StringValue("o11y-qualification".into()))
                    {
                        return Err("stored context protobuf mismatch");
                    }
                    let decoded = LogRecord::decode(encoded.value(row))
                        .map_err(|_| "stored official protobuf invalid")?;
                    if decoded.encode_to_vec() != record.encode_to_vec() {
                        return Err("stored typed log roundtrip mismatch");
                    }
                    found[index] = true;
                }
            }
        }
    }
    if found != [true, true] {
        return Err("independent reader did not find both published batches");
    }
    // Qualify real remote predicate execution separately from delegated-user authentication.
    // This explicitly uses the installation fixture, not a production interactive credential.
    let sparse_marker = format!("{}:{attempt}:sparse", fixture.run_id);
    let (sample, record) = logs("qualification noise");
    let mut export = ExportLogsServiceRequest::decode(sample.raw())
        .map_err(|_| "qualification export decode failed")?;
    export.resource_logs[0].scope_logs[0].log_records = (0..300)
        .map(|index| {
            let mut row = record.clone();
            row.body = Some(AnyValue {
                value: Some(Value::StringValue(if index == 299 {
                    sparse_marker.clone()
                } else {
                    format!("noise-{index}")
                })),
            });
            row
        })
        .collect();
    writer
        .publish(
            &snapshot,
            &Logs::decode(export.encode_to_vec()).map_err(|_| "qualification export invalid")?,
        )
        .await
        .map_err(|_| "sparse fixture publication failed")?;
    let searcher = SpiralLogsSearcher::new(
        reader_client
            .project(&fixture.resources.project_id)
            .map_err(|_| "search Project invalid")?,
        "main".into(),
        TABLE_PATH.into(),
        snapshot.installation.clone(),
        table_id.clone(),
    )
    .map_err(|_| "search target invalid")?;
    let request = |body_contains| SearchLogsRequest {
        start_time_unix_nanos: 1_700_000_000_000_000_000,
        end_time_unix_nanos: 1_700_000_000_000_000_010,
        service_name: Some("o11y-qualification".into()),
        http_method: None,
        http_status_code: None,
        trace_id: None,
        span_id: None,
        minimum_severity: Some(9),
        body_contains,
        resource_filters: vec![],
        attribute_filters: vec![],
        attribute_columns: vec![],
        max_rows: 1,
        max_response_bytes: 128 * 1024,
        deadline: Instant::now() + Duration::from_secs(20),
    };
    let sparse = searcher
        .search(&snapshot, request(Some(sparse_marker.clone())))
        .await
        .map_err(|_| "remote sparse filtered search failed")?;
    if sparse.rows.len() != 1
        || sparse.rows[0].body_text.as_deref() != Some(sparse_marker.as_str())
        || sparse.truncation.is_some()
    {
        return Err("filter-before-limit search omitted the sparse match");
    }
    let literal = searcher
        .search(&snapshot, request(Some(".*".into())))
        .await
        .map_err(|_| "remote literal body search failed")?;
    if !literal.rows.is_empty() || literal.truncation.is_some() {
        return Err("literal contains was evaluated as regex");
    }
    let limited = searcher
        .search(&snapshot, request(None))
        .await
        .map_err(|_| "remote limited search failed")?;
    if limited.rows.len() != 1 || limited.truncation != Some(LogSearchLimit::Rows) {
        return Err("matching extra rows did not report truncation");
    }
    println!(
        "qualified two batches and independent native/protobuf reads at stable Table {table_id}"
    );
    println!(
        "qualified remote time/service/severity/sink and literal body predicates before a one-row limit, including a sparse match beyond 300 earlier rows; installation execution fixture only"
    );
    Ok(())
}

#[tokio::main]
async fn main() {
    let result = tokio::time::timeout(Duration::from_secs(120), qualify()).await;
    match result {
        Ok(Ok(())) => {}
        Ok(Err(stage)) => {
            eprintln!("qualification failed: {stage}");
            std::process::exit(1);
        }
        Err(_) => {
            eprintln!("qualification deadline exceeded; publication outcome may be unknown");
            std::process::exit(1);
        }
    }
}
