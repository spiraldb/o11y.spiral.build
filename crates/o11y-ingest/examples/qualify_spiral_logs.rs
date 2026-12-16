//! Opt-in real Collector -> authenticated intake -> Spiral -> independent SDK qualification.
//! Only the explicitly provisioned disposable fixture is used. Root owns eventual cleanup.

use std::env;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use arrow_array::{Array as _, BinaryArray, StringArray};
use futures::future::BoxFuture;
use o11y_auth::{
    AuthenticatedSink, InstallationAdmission as _, ProducerAuthenticator,
    SpiralInstallationAdmission,
};
use o11y_ingest::{IntakeLimits, LogsPublisher, PublishError, router};
use o11y_model::{
    ClientId, ContractVersion, CurrentSink, DomainError, InstallationScope, OrgId,
    ProcessingRevision, Signal, SignalDestination, SinkId, SinkLifecycle, SinkReference,
    SinkRepository, SinkRevision, SinkSnapshot, TableId, WorkloadId,
};
use o11y_storage::{SpiralLogsWriter, StorageError};
use o11y_telemetry::{
    Logs,
    otlp::{
        collector::logs::v1::{ExportLogsServiceRequest, ExportLogsServiceResponse},
        common::v1::{AnyValue, KeyValue, any_value::Value},
        logs::v1::{LogRecord, ResourceLogs, ScopeLogs},
        resource::v1::Resource,
    },
};
use prost::Message as _;
use reqwest::Url;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest as _, Sha256};
use spiral::auth::{
    AppTokenVerifier, CredentialChain, PrivateKeyCredentials, PrivateKeyJwtProvider, TokenEndpoint,
    TokenSource,
};
use spiral::http::default_http_client;
use spiral::{Client, ScanOptions};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

const TABLE_PATH: &str = "logs_qualification";
const OWNER: &str = "build.spiral.o11y.local-run";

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

#[derive(Clone)]
struct FixtureSinks(Arc<SinkSnapshot>);
impl SinkRepository for FixtureSinks {
    fn current(&self, sink: SinkId) -> BoxFuture<'_, Result<CurrentSink, DomainError>> {
        Box::pin(async move {
            if sink != self.0.reference.id {
                return Err(DomainError::NotFound);
            }
            Ok(CurrentSink {
                snapshot: self.0.as_ref().clone(),
                lifecycle: SinkLifecycle::Active,
            })
        })
    }
    fn retained(
        &self,
        reference: SinkReference,
    ) -> BoxFuture<'_, Result<SinkSnapshot, DomainError>> {
        Box::pin(async move {
            if reference != self.0.reference {
                return Err(DomainError::NotFound);
            }
            Ok(self.0.as_ref().clone())
        })
    }
}
struct Publisher(SpiralLogsWriter);
impl LogsPublisher for Publisher {
    fn publish(
        &self,
        sink: AuthenticatedSink,
        logs: Logs,
    ) -> BoxFuture<'_, Result<(), PublishError>> {
        Box::pin(async move {
            self.0
                .publish(sink.snapshot(), &logs)
                .await
                .map_err(|error| match error {
                    StorageError::Invalid => PublishError::Invalid,
                    StorageError::NotFound => PublishError::NotFound,
                    StorageError::Unavailable => PublishError::Unavailable,
                    StorageError::Ambiguous => PublishError::Ambiguous,
                    StorageError::Mismatched => PublishError::Mismatched,
                })
        })
    }
}
fn private_key(path: &Path) -> Result<String, &'static str> {
    let metadata = fs::metadata(path).map_err(|_| "private key unavailable")?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
        return Err("private key must have private file permissions");
    }
    fs::read_to_string(path).map_err(|_| "private key unreadable")
}
fn provider(fixture: &Fixture, id: &str, key: &str) -> Result<PrivateKeyJwtProvider, &'static str> {
    let auth: Url = fixture.auth_url.parse().map_err(|_| "invalid auth URL")?;
    let credentials =
        PrivateKeyCredentials::from_jwk(id.to_owned(), key).map_err(|_| "invalid private JWK")?;
    Ok(PrivateKeyJwtProvider::new(
        default_http_client().map_err(|_| "HTTP client unavailable")?,
        TokenEndpoint::discovered(&auth),
    )
    .with_credentials(credentials))
}
fn app_token_source(fixture: &Fixture, key: &str) -> Result<TokenSource, &'static str> {
    Ok(CredentialChain::new(vec![
        provider(fixture, &fixture.resources.application_id, key)?.into(),
    ])
    .into())
}
fn installation_client(
    fixture: &Fixture,
    source: TokenSource,
    scandal: &str,
) -> Result<Client, &'static str> {
    Client::builder()
        .api_url(&fixture.api_url)
        .auth_url(&fixture.auth_url)
        .scandal_url(scandal)
        .trusted_issuer(&fixture.resources.installation_id, source)
        .build()
        .map_err(|_| "installation client setup failed")
}
fn write_private(path: &Path, contents: &[u8]) -> Result<(), &'static str> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut file| file.write_all(contents))
        .map_err(|_| "private run file creation failed")
}

/// Reuse the repository's exact ownership checks; do not implement an alternate cleanup policy.
fn start_collector(state: &Path) -> Result<String, &'static str> {
    let script = r#"
import sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
from integration import compose, owned_resources
state = Path(sys.argv[2])
if owned_resources(state):
    raise ValueError('refusing existing project namespace')
compose(state, 'config', '--quiet')
compose(state, 'up', '-d', '--wait', '--wait-timeout', '90')
print(compose(state, 'port', 'collector', '4318'))
"#;
    let output = Command::new("python3")
        .args(["-c", script])
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts"))
        .arg(state)
        .output()
        .map_err(|_| "Collector lifecycle helper unavailable")?;
    if !output.status.success() {
        return Err("owned Collector startup failed; inspect private run state");
    }
    let binding = String::from_utf8(output.stdout).map_err(|_| "invalid Collector binding")?;
    let port = binding
        .trim()
        .rsplit(':')
        .next()
        .ok_or("missing Collector port")?;
    let port: u16 = port.parse().map_err(|_| "invalid Collector port")?;
    Ok(format!("http://127.0.0.1:{port}"))
}
fn collector_state(
    intake_port: u16,
    fixture: &Fixture,
    token: &str,
) -> Result<PathBuf, &'static str> {
    let run_token = Uuid::new_v4().simple().to_string();
    let state = env::temp_dir().join(format!("o11y-intake-collector-{run_token}"));
    DirBuilder::new()
        .mode(0o700)
        .create(&state)
        .map_err(|_| "private run directory unavailable")?;
    // Emit recovery path before Docker actions, without credentials or raw upstream errors.
    println!("Collector recovery state: {}", state.display());
    let config = json!({
        "receivers":{"otlp":{"protocols":{"http":{"endpoint":"0.0.0.0:4318"}}}},
        "exporters":{"otlphttp/intake":{
            "endpoint":format!("http://host.docker.internal:{intake_port}/sinks/{}", fixture.sink_id),
            "compression":"none", "headers":{"Authorization":format!("Bearer {token}")},
            "timeout":"20s", "sending_queue":{"enabled":false},
            "retry_on_failure":{"enabled":true,"initial_interval":"1s","max_interval":"2s","max_elapsed_time":"30s"}
        }},
        "service":{"pipelines":{"logs":{"receivers":["otlp"],"exporters":["otlphttp/intake"]}}}
    });
    write_private(
        &state.join("collector.json"),
        &serde_json::to_vec_pretty(&config).map_err(|_| "Collector config encoding failed")?,
    )?;
    let labels = json!({OWNER:run_token});
    let compose = json!({
        "services":{"collector":{
            "image":"otel/opentelemetry-collector-contrib:0.139.0",
            "user":"0:0",
            "command":["--config=/etc/otelcol/config.json"],
            "volumes":[format!("{}:/etc/otelcol/config.json:ro", state.join("collector.json").display())],
            "ports":["127.0.0.1::4318"],
            "extra_hosts":["host.docker.internal:host-gateway"], "labels":labels
        }},
        "networks":{"default":{"labels":labels}}
    });
    let compose = serde_json::to_vec_pretty(&compose).map_err(|_| "Compose encoding failed")?;
    write_private(&state.join("compose.json"), &compose)?;
    let manifest = json!({"token":run_token,"project":format!("o11y-local-{run_token}"),"compose_sha256":format!("{:x}",Sha256::digest(&compose))});
    write_private(
        &state.join("manifest.json"),
        &serde_json::to_vec_pretty(&manifest).map_err(|_| "manifest encoding failed")?,
    )?;
    Ok(state)
}

fn export(marker: &str) -> (ExportLogsServiceRequest, LogRecord) {
    let record = LogRecord {
        time_unix_nano: 1_700_000_000_000_000_001,
        observed_time_unix_nano: 1_700_000_000_000_000_009,
        severity_number: 9,
        severity_text: "INFO".into(),
        body: Some(AnyValue {
            value: Some(Value::StringValue(marker.into())),
        }),
        trace_id: vec![3; 16],
        span_id: vec![4; 8],
        attributes: vec![KeyValue {
            key: "exact_integer".into(),
            value: Some(AnyValue {
                value: Some(Value::IntValue(9_007_199_254_740_993)),
            }),
            key_strindex: 0,
        }],
        ..Default::default()
    };
    (
        ExportLogsServiceRequest {
            resource_logs: vec![ResourceLogs {
                resource: Some(Resource {
                    attributes: vec![KeyValue {
                        key: "service.name".into(),
                        value: Some(AnyValue {
                            value: Some(Value::StringValue("o11y-intake-qualification".into())),
                        }),
                        key_strindex: 0,
                    }],
                    ..Default::default()
                }),
                scope_logs: vec![ScopeLogs {
                    scope: None,
                    log_records: vec![record.clone()],
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }],
        },
        record,
    )
}
async fn observe(
    fixture: &Fixture,
    key: &str,
    scandal: &str,
    table_id: &TableId,
    expected: &[(String, LogRecord)],
) -> Result<bool, &'static str> {
    let client = installation_client(fixture, app_token_source(fixture, key)?, scandal)?;
    let table = client
        .project(&fixture.resources.project_id)
        .map_err(|_| "reader Project invalid")?
        .table("main", TABLE_PATH)
        .await
        .map_err(|_| "independent Table lookup failed")?;
    if table.identity().resource_id != table_id.0 {
        return Err("independent read changed stable Table ID");
    }
    let mut stream = table
        .scan(ScanOptions {
            limit: Some(100),
            batch_rows: Some(32),
            ..Default::default()
        })
        .await
        .map_err(|_| "independent scan planning failed")?
        .into_stream();
    let mut found = vec![false; expected.len()];
    while let Some(batch) = stream.next_batch().await {
        let batch = batch.map_err(|_| "independent scan failed")?;
        let body = batch
            .column_by_name("body_text")
            .and_then(|v| v.as_any().downcast_ref::<StringArray>())
            .ok_or("body column missing")?;
        let service = batch
            .column_by_name("service_name")
            .and_then(|v| v.as_any().downcast_ref::<StringArray>())
            .ok_or("service column missing")?;
        let proto = batch
            .column_by_name("log_record_proto")
            .and_then(|v| v.as_any().downcast_ref::<BinaryArray>())
            .ok_or("proto column missing")?;
        for row in 0..batch.num_rows() {
            for (index, (marker, record)) in expected.iter().enumerate() {
                if !body.is_null(row) && body.value(row) == marker {
                    if service.is_null(row) || service.value(row) != "o11y-intake-qualification" {
                        return Err("service name changed");
                    }
                    let actual = LogRecord::decode(proto.value(row))
                        .map_err(|_| "stored record protobuf invalid")?;
                    if actual.encode_to_vec() != record.encode_to_vec() {
                        return Err("stored typed record changed");
                    }
                    found[index] = true;
                }
            }
        }
    }
    Ok(found.into_iter().all(|found| found))
}

async fn qualify() -> Result<(), &'static str> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.len() != 5 {
        return Err(
            "usage: qualify_spiral_logs OWNED_FIXTURE_MANIFEST PRIVATE_APP_JWK PRIVATE_PRODUCER_JWK REMOTE_SCANDAL_URL EXISTING_TABLE_UUID",
        );
    }
    let fixture: Fixture =
        serde_json::from_slice(&fs::read(&args[0]).map_err(|_| "fixture unavailable")?)
            .map_err(|_| "fixture invalid")?;
    if fixture.version != 1
        || !fixture.provisioned
        || !fixture.resources.project_id.starts_with("o11y-fixture-")
        || fixture.run_id.len() != 32
        || !fixture.run_id.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("not an explicitly provisioned disposable fixture");
    }
    let app_key = private_key(Path::new(&args[1]))?;
    let producer_key = private_key(Path::new(&args[2]))?;
    let table_id = TableId(args[4].parse().map_err(|_| "invalid Table UUID")?);
    let source = app_token_source(&fixture, &app_key)?;
    let client = installation_client(&fixture, source.clone(), &args[3])?;
    let application = Client::builder()
        .api_url(&fixture.api_url)
        .auth_url(&fixture.auth_url)
        .token_source(source)
        .build()
        .map_err(|_| "application client setup failed")?;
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
        allowed_producer_ids: vec![WorkloadId::from(fixture.resources.workload_id.clone())],
    };
    let writer = SpiralLogsWriter::new(
        client
            .project(&fixture.resources.project_id)
            .map_err(|_| "writer Project invalid")?,
        "main".into(),
        TABLE_PATH.into(),
        installation,
        table_id.clone(),
    )
    .map_err(|_| "writer target invalid")?;
    let gate = SpiralInstallationAdmission::new(
        application,
        ClientId::from(fixture.resources.application_id.clone()),
    );
    // Stop before Docker if the real platform/gate combination cannot authorize this Table.
    gate.current(&snapshot)
        .await
        .map_err(|_| "live installation/Table admission preflight failed; no Collector started")?;
    let verifier = AppTokenVerifier::new(
        reqwest::Client::new(),
        &fixture.origin,
        fixture.auth_url.parse().map_err(|_| "invalid issuer URL")?,
    );
    let authenticator = ProducerAuthenticator::new(
        &fixture.origin,
        verifier,
        FixtureSinks(Arc::new(snapshot)),
        gate,
    )
    .map_err(|_| "producer authentication setup failed")?;
    let app = router(authenticator, Publisher(writer), IntakeLimits::default());
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|_| "loopback bind failed")?;
    let intake_port = listener
        .local_addr()
        .map_err(|_| "loopback address unavailable")?
        .port();
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let source: TokenSource = CredentialChain::new(vec![
        provider(&fixture, &fixture.resources.workload_id, &producer_key)?
            .with_resource(fixture.origin.clone())
            .into(),
    ])
    .into();
    let producer = Client::builder()
        .api_url(&fixture.api_url)
        .auth_url(&fixture.auth_url)
        .token_source(source)
        .build()
        .map_err(|_| "producer client setup failed")?;
    let token = producer
        .access_token()
        .await
        .map_err(|_| "exact sink producer token exchange failed")?;
    let state = collector_state(intake_port, &fixture, token.expose_secret())?;
    let collector = start_collector(&state)?;
    let address = collector
        .strip_prefix("http://")
        .ok_or("invalid local Collector URL")?;
    timeout(Duration::from_secs(10), async {
        while TcpStream::connect(address).await.is_err() {
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .map_err(|_| "Collector receiver did not become ready")?;
    let http = reqwest::Client::new();
    let mut expected = Vec::new();
    for suffix in ["first", "second"] {
        let marker = format!("{}:{}:{suffix}", fixture.run_id, Uuid::new_v4());
        let (request, record) = export(&marker);
        let response = http
            .post(format!("{collector}/v1/logs"))
            .header("content-type", "application/x-protobuf")
            .body(request.encode_to_vec())
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|_| "Collector export request failed")?;
        if response.status() != 200 {
            return Err("Collector rejected logs export; inspect owned Collector logs");
        }
        let result = ExportLogsServiceResponse::decode(
            response
                .bytes()
                .await
                .map_err(|_| "Collector response read failed")?,
        )
        .map_err(|_| "Collector response protobuf invalid")?;
        if result.partial_success.is_some_and(|partial| {
            partial.rejected_log_records != 0 || !partial.error_message.is_empty()
        }) {
            return Err("Collector reported partial success");
        }
        expected.push((marker, record));
    }
    timeout(Duration::from_secs(60), async {
        loop {
            if observe(&fixture, &app_key, &args[3], &table_id, &expected).await? {
                return Ok::<(), &'static str>(());
            }
            sleep(Duration::from_secs(1)).await;
        }
    })
    .await
    .map_err(|_| "independent SDK read deadline exceeded")??;
    server.abort();
    println!(
        "qualified stock Collector -> real auth/current gate -> append/commit -> independent SDK read; two distinctive logs; stable Table {table_id}"
    );
    println!(
        "in-memory fixture sink directory only; owned Collector and Spiral fixtures retained for root cleanup"
    );
    Ok(())
}
#[tokio::main]
async fn main() {
    if let Err(stage) = qualify().await {
        eprintln!("qualification failed: {stage}");
        std::process::exit(1);
    }
}
