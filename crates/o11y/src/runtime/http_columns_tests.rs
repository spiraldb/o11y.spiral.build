//! Opt-in local integration of the actual buffered publisher with real installation authority.
use super::*;
use crate::testing::Database;
use arrow_array::{Array, BinaryArray, Int64Array, RecordBatch, StringArray};
use bytes::Bytes;
use o11y_model::{
    AcceptedEnvelope, ContractVersion, CurrentSink, InstallationScope, OrgId, ProcessingRevision,
    SignalDestination, SinkReference, SinkRevision, WorkloadId, logs_processor_revision,
};
use o11y_storage::{log_write_size, logs_schema, project_logs};
use o11y_telemetry::{
    Logs,
    otlp::{
        collector::logs::v1::{ExportLogsServiceRequest, ExportLogsServiceResponse},
        common::v1::{AnyValue, InstrumentationScope, KeyValue, any_value::Value},
        logs::v1::{LogRecord, ResourceLogs, ScopeLogs},
        resource::v1::Resource,
    },
};
use prost::Message;
use serde::Deserialize;
use serde_json::json;
use spiral::{ScanOptions, Table};
use std::{
    collections::BTreeMap,
    fs,
    net::TcpListener,
    path::PathBuf,
    process::{Child, Command, Stdio},
};
use uuid::Uuid;

#[derive(Deserialize)]
struct Fixture {
    organization_id: String,
    installation_id: String,
    project_id: String,
    producer_id: WorkloadId,
    sink_id: Uuid,
    producer_pem_file: String,
    producer_key_id: String,
    run_directory: String,
}
fn payload(marker: &str, method: &str, status: i64) -> Logs {
    Logs::decode(
        ExportLogsServiceRequest {
            resource_logs: vec![ResourceLogs {
                resource: Some(Resource {
                    attributes: vec![KeyValue {
                        key: "service.name".into(),
                        value: Some(AnyValue {
                            value: Some(Value::StringValue("http-runtime-proof".into())),
                        }),
                        key_strindex: 0,
                    }],
                    ..Default::default()
                }),
                schema_url: "resource-schema".into(),
                scope_logs: vec![ScopeLogs {
                    scope: Some(InstrumentationScope {
                        name: "http-runtime-proof".into(),
                        version: "1".into(),
                        ..Default::default()
                    }),
                    schema_url: "scope-schema".into(),
                    log_records: vec![LogRecord {
                        time_unix_nano: 1_800_000_000_000_000_000,
                        observed_time_unix_nano: 1_800_000_000_000_000_001,
                        severity_number: 9,
                        severity_text: "INFO".into(),
                        trace_id: vec![1; 16],
                        span_id: vec![2; 8],
                        flags: 1,
                        event_name: "http-proof".into(),
                        body: Some(AnyValue {
                            value: Some(Value::StringValue(marker.into())),
                        }),
                        attributes: vec![
                            KeyValue {
                                key: "exact_integer".into(),
                                value: Some(AnyValue {
                                    value: Some(Value::IntValue(9_007_199_254_740_993)),
                                }),
                                key_strindex: 0,
                            },
                            KeyValue {
                                key: "http.request.method".into(),
                                value: Some(AnyValue {
                                    value: Some(Value::StringValue(method.into())),
                                }),
                                key_strindex: 0,
                            },
                            KeyValue {
                                key: "http.response.status_code".into(),
                                value: Some(AnyValue {
                                    value: Some(Value::IntValue(status)),
                                }),
                                key_strindex: 0,
                            },
                        ],
                        ..Default::default()
                    }],
                }],
            }],
        }
        .encode_to_vec(),
    )
    .unwrap()
}
struct Setup {
    config: RuntimeConfig,
    fixture: Fixture,
    installation: InstallationScope,
    database: PostgresSinkDatabase,
    clients: Arc<InstallationClients>,
    snapshot: SinkSnapshot,
    id: Uuid,
    path: String,
    raw: Table,
    pg: Database,
}
async fn setup(kind: &str) -> Setup {
    let fixture_path = env::var("O11Y_QUALIFY_BUFFERED_FIXTURE")
        .expect("explicit local owned fixture file required");
    let fixture: Fixture = serde_json::from_slice(&fs::read(fixture_path).unwrap()).unwrap();
    let installation = InstallationScope {
        organization_id: OrgId::from(fixture.organization_id.clone()),
        installation_id: ClientId::from(fixture.installation_id.clone()),
    };
    let mut config = RuntimeConfig::read(|name| env::var_os(name))
        .unwrap()
        .expect("explicit app runtime configuration required");
    for endpoint in [&config.api, &config.auth, &config.scandal] {
        assert_eq!(endpoint.scheme(), "http");
        assert!(
            matches!(
                endpoint.host_str(),
                Some("localhost" | "127.0.0.1" | "[::1]")
            ),
            "local services only"
        );
    }
    // The app schema is always committed migrations in a fresh containerized PostgreSQL.
    let pg = Database::start().await;
    config.database = pg.dsn().parse().unwrap();
    config.database_migrations = MigrationMode::Apply;
    let (database, clients) = connect_runtime(&config, default_http_client().unwrap())
        .await
        .unwrap();
    let sdk = clients.client(&installation.installation_id).unwrap();
    let project = sdk.project(&fixture.project_id).unwrap();
    let run = if kind == "collector" {
        fixture.sink_id
    } else {
        Uuid::new_v4()
    };
    let path = format!("{kind}_http_{}", run.simple());
    let head = project.branch("main").await.unwrap();
    let empty = project
        .write_table(RecordBatch::new_empty(logs_schema()))
        .await
        .unwrap();
    let id = empty.identity().resource_id;
    let snapshot = SinkSnapshot {
        version: ContractVersion::V1,
        reference: SinkReference {
            id: SinkId(run),
            revision: SinkRevision(1.into()),
        },
        installation: installation.clone(),
        allowed_producer_ids: vec![fixture.producer_id.clone()],
        destinations: vec![SignalDestination {
            signal: Signal::Logs,
            table_id: TableId(id),
            processing: ProcessingRevision {
                schema: Uuid::from_u128(0x914b1e4376964dbb9b656137b10f753c),
                processor: logs_processor_revision(&[]).unwrap(),
            },
        }],
    };
    let old = payload("historical", "GET", 200);
    let raw = empty
        .append(project_logs(&old, &snapshot, 1_800_000_000_000_000_001).unwrap())
        .await
        .unwrap();
    let mut commit = head.commit();
    commit.create_table(&path, &raw).unwrap();
    commit.publish().await.unwrap();
    assert!(
        raw.schema()
            .await
            .unwrap()
            .field_with_name("http_request_method")
            .is_err()
    );
    database
        .installation(installation.clone())
        .create(NamedSink {
            name: format!("{kind} HTTP {run}"),
            logs_binding: Some(LogsBinding::new(&fixture.project_id, "main", &path).unwrap()),
            traces_binding: None,
            metrics_binding: None,
            log_resource_columns: vec![],
            sink: CurrentSink {
                snapshot: snapshot.clone(),
                lifecycle: SinkLifecycle::Active,
            },
        })
        .await
        .unwrap();
    Setup {
        config,
        fixture,
        installation,
        database,
        clients,
        snapshot,
        id,
        path,
        raw,
        pg,
    }
}
async fn verify(setup: &Setup, incoming_marker: &str) {
    let Setup {
        config,
        fixture,
        installation,
        id,
        path,
        raw,
        ..
    } = setup;
    let independent = connect_runtime(config, default_http_client().unwrap())
        .await
        .unwrap()
        .1;
    let independent = independent.client(&installation.installation_id).unwrap();
    let table = independent
        .project(&fixture.project_id)
        .unwrap()
        .table("main", path)
        .await
        .unwrap();
    assert_eq!(table.identity().resource_id, *id);
    let mut rows = BTreeMap::new();
    let mut stream = table
        .scan(ScanOptions {
            limit: Some(3),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_stream();
    while let Some(batch) = stream.next_batch().await {
        let batch = batch.unwrap();
        let strings = |name| {
            batch
                .column_by_name(name)
                .unwrap()
                .as_any()
                .downcast_ref::<StringArray>()
                .unwrap()
        };
        let statuses = batch
            .column_by_name("http_response_status_code")
            .unwrap()
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        let protos = batch
            .column_by_name("log_record_proto")
            .unwrap()
            .as_any()
            .downcast_ref::<BinaryArray>()
            .unwrap();
        for row in 0..batch.num_rows() {
            assert!(!strings("http_request_method").is_null(row));
            assert!(!statuses.is_null(row));
            let marker = strings("body_text").value(row);
            let (method, status) = match marker {
                "historical" => ("GET", 200),
                value if value == incoming_marker => ("POST", 503),
                _ => panic!("unexpected log"),
            };
            assert_eq!(strings("http_request_method").value(row), method);
            assert_eq!(statuses.value(row), status);
            let expected = payload(marker, method, status);
            assert_eq!(
                protos.value(row),
                expected.message().resource_logs[0].scope_logs[0].log_records[0].encode_to_vec()
            );
            for (name, expected) in [
                (
                    "resource_proto",
                    expected.message().resource_logs[0]
                        .resource
                        .as_ref()
                        .unwrap()
                        .encode_to_vec(),
                ),
                (
                    "scope_proto",
                    expected.message().resource_logs[0].scope_logs[0]
                        .scope
                        .as_ref()
                        .unwrap()
                        .encode_to_vec(),
                ),
            ] {
                assert_eq!(
                    batch
                        .column_by_name(name)
                        .unwrap()
                        .as_any()
                        .downcast_ref::<BinaryArray>()
                        .unwrap()
                        .value(row),
                    expected
                );
            }
            assert!(rows.insert(marker.to_owned(), status).is_none());
        }
    }
    assert_eq!(
        rows,
        BTreeMap::from([(incoming_marker.into(), 503), ("historical".into(), 200)])
    );
    let retained = independent.table_by_id(*id, raw.identity().version_id);
    assert_eq!(
        retained.schema().await.unwrap(),
        raw.schema().await.unwrap()
    );
}
#[tokio::test]
#[ignore = "requires explicitly provisioned local Application/installation/Project and local ScanDAL"]
async fn local_buffered_publisher_preserves_http_derived_columns() {
    let setup = setup("buffered").await;
    let logs = payload("buffered", "POST", 503);
    let queued = QueuedLogs {
        size: log_write_size(&logs).unwrap(),
        envelope: AcceptedEnvelope {
            version: ContractVersion::V1,
            operation_id: Uuid::new_v4(),
            sink: setup.snapshot.reference.clone(),
            signal: Signal::Logs,
            producer_id: setup.fixture.producer_id.clone(),
            accepted_at_unix_nanos: 1_800_000_000_000_000_002,
            protobuf: Bytes::copy_from_slice(logs.raw()),
        },
        logs,
    };
    let publisher = DynamicPublisher {
        directory: setup.database.directory(),
        clients: Arc::clone(&setup.clients),
    };
    // The consumer uses this retained-config/admission/installation writer adapter.
    publisher.publish_queued(&[queued]).await.unwrap();
    verify(&setup, "buffered").await;
}
struct Backend(Child);
impl Drop for Backend {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
struct Collector(String);
impl Drop for Collector {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "--force", &self.0])
            .output();
    }
}
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}
#[tokio::test]
#[ignore = "requires the frozen real app binary, owned local platform fixture and Docker Collector"]
async fn local_stock_collector_preserves_http_derived_columns() {
    let setup = setup("collector").await;
    let binary = PathBuf::from(
        env::var("O11Y_QUALIFY_BACKEND_BINARY").expect("frozen real app binary required"),
    );
    assert!(binary.is_absolute() && binary.is_file());
    let run = PathBuf::from(&setup.fixture.run_directory);
    let port = free_port();
    let log = fs::File::create(run.join("real-backend.log")).unwrap();
    let mut backend = Command::new(binary);
    backend.env("O11Y_BIND", format!("127.0.0.1:{port}"));
    backend.env("O11Y_DATABASE_URL", setup.pg.dsn());
    backend
        .stdout(Stdio::from(log.try_clone().unwrap()))
        .stderr(Stdio::from(log));
    let _backend = Backend(backend.spawn().unwrap());
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(40))
        .build()
        .unwrap();
    let mut ready = false;
    for _ in 0..100 {
        if http
            .get(format!("http://127.0.0.1:{port}/api/health"))
            .send()
            .await
            .is_ok_and(|response| response.status().is_success())
        {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(ready, "real backend failed readiness");
    let token_url = setup.config.auth.join("oauth/token").unwrap();
    let transport_token_url = format!(
        "http://host.docker.internal:{}/oauth/token",
        setup.config.auth.port().unwrap()
    );
    let config = json!({
        "extensions": {"oauth2client/spiral": {
            "token_url": transport_token_url,
            "grant_type": "urn:ietf:params:oauth:grant-type:jwt-bearer",
            "client_id": setup.fixture.producer_id.as_str(),
            "client_certificate_key_file": "/run/producer.pem",
            "client_certificate_key_id": setup.fixture.producer_key_id,
            "audience": token_url.as_str(),
            "expiry_buffer": "10s",
            "endpoint_params": {"resource": [format!("{}/sinks/{}", setup.config.origin, setup.fixture.sink_id)]}
        }},
        "receivers": {"otlp": {"protocols": {"http": {"endpoint": "0.0.0.0:4318"}}}},
        "exporters": {"otlp_http/o11y": {
            "endpoint": format!("http://host.docker.internal:{port}/sinks/{}", setup.fixture.sink_id),
            "compression": "none",
            "auth": {"authenticator": "oauth2client/spiral"},
            "sending_queue": {"enabled": false},
            "retry_on_failure": {"enabled": false}
        }},
        "service": {"extensions": ["oauth2client/spiral"], "pipelines": {"logs": {"receivers": ["otlp"], "exporters": ["otlp_http/o11y"]}}}
    });
    let config_path = run.join("real-collector.json");
    fs::write(&config_path, serde_json::to_vec_pretty(&config).unwrap()).unwrap();
    let name = format!("o11y-http-collector-{}", Uuid::new_v4());
    let collector = Command::new("docker").args([
        "run", "--detach", "--rm", "--name", &name, "--user", "0:0",
        "--label", "build.spiral.o11y.http-proof=true", "-p", "127.0.0.1::4318",
        "-v", &format!("{}:/run/config.json:ro", config_path.display()),
        "-v", &format!("{}:/run/producer.pem:ro", setup.fixture.producer_pem_file),
        "otel/opentelemetry-collector-contrib:0.165.0@sha256:e40d61f10c9a617cca1ffd1be4d7e2b3a4b0f0001798ff07e58cabe82e618cea",
        "--config=/run/config.json"
    ]).output().unwrap();
    assert!(collector.status.success(), "stock Collector did not start");
    let collector = Collector(String::from_utf8(collector.stdout).unwrap().trim().into());
    let mapped = Command::new("docker")
        .args(["port", &collector.0, "4318/tcp"])
        .output()
        .unwrap();
    assert!(mapped.status.success());
    let mapped = String::from_utf8(mapped.stdout).unwrap();
    let address = mapped.trim();
    let mut ready = false;
    for _ in 0..100 {
        if http
            .get(format!("http://{address}/v1/logs"))
            .send()
            .await
            .is_ok_and(|response| response.status() == reqwest::StatusCode::METHOD_NOT_ALLOWED)
        {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(ready, "stock Collector receiver failed readiness");
    let reply = http
        .post(format!("http://{address}/v1/logs"))
        .header("content-type", "application/x-protobuf")
        .body(payload("collector", "POST", 503).raw().to_vec())
        .send()
        .await
        .unwrap();
    assert!(
        reply.status().is_success(),
        "Collector export failed with {}",
        reply.status()
    );
    let reply = ExportLogsServiceResponse::decode(reply.bytes().await.unwrap()).unwrap();
    assert!(
        reply
            .partial_success
            .is_none_or(|value| value.rejected_log_records == 0 && value.error_message.is_empty())
    );
    verify(&setup, "collector").await;
}
