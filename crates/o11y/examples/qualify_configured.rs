//! Opt-in real configured-runtime proof against one explicitly owned existing fixture.
//! Creates only the fixture's local sink row and one synthetic log; never cloud resources.
use std::env;
use std::fs::File;
use std::io::Read as _;
use std::net::IpAddr;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use arrow_array::{Array as _, BinaryArray, StringArray, UInt64Array};
use o11y_api::{O11yApi as _, O11yClient};
use o11y_model::{
    ClientId, ContractVersion, CurrentSink, DomainError, InstallationScope, OrgId,
    ProcessingRevision, Signal, SignalDestination, SinkId, SinkLifecycle, SinkReference,
    SinkRevision, SinkSnapshot, TableId, WorkloadId,
};
use o11y_state::{LogsBinding, NamedSink, PostgresSinkDatabase};
use o11y_telemetry::otlp::{
    collector::logs::v1::{ExportLogsServiceRequest, ExportLogsServiceResponse},
    common::v1::{AnyValue, KeyValue, any_value::Value},
    logs::v1::{LogRecord, ResourceLogs, ScopeLogs},
    resource::v1::Resource,
};
use prost::Message as _;
use serde::Deserialize;
use spiral::api::apps::objects::InstallationStatus;
use spiral::auth::{CredentialChain, PrivateKeyCredentials, PrivateKeyJwtProvider, TokenSource};
use spiral::expr::{col, eq, lit};
use spiral::http::default_http_client;
use spiral::{AuthHeader, CallError, Client, Expression, ScanOptions};
use tokio_postgres::{
    Config as PostgresConfig, NoTls,
    config::{Host, SslMode},
};
use url::Url;
use uuid::Uuid;

const TABLE_PATH: &str = "logs_qualification";
const SERVICE: &str = "o11y-configured-qualification";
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
fn private_key(path: &str) -> Result<String, &'static str> {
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
fn provider(fixture: &Fixture, id: &str, key: &str) -> Result<PrivateKeyJwtProvider, &'static str> {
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
fn installation_client(
    fixture: &Fixture,
    key: &str,
    scandal: &str,
) -> Result<Client, &'static str> {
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
fn local_database() -> Result<PostgresConfig, &'static str> {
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
fn request(marker: &str) -> Result<(Vec<u8>, LogRecord), &'static str> {
    let now = u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "clock unavailable")?
            .as_nanos(),
    )
    .map_err(|_| "clock overflow")?;
    let record = LogRecord {
        time_unix_nano: now,
        observed_time_unix_nano: now,
        severity_number: 9,
        severity_text: "INFO".into(),
        body: Some(AnyValue {
            value: Some(Value::StringValue(marker.into())),
        }),
        ..Default::default()
    };
    let export = ExportLogsServiceRequest {
        resource_logs: vec![ResourceLogs {
            resource: Some(Resource {
                attributes: vec![KeyValue {
                    key: "service.name".into(),
                    value: Some(AnyValue {
                        value: Some(Value::StringValue(SERVICE.into())),
                    }),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            scope_logs: vec![ScopeLogs {
                log_records: vec![record.clone()],
                ..Default::default()
            }],
            ..Default::default()
        }],
    };
    Ok((export.encode_to_vec(), record))
}
fn error_status<E>(error: CallError<E>) -> Option<u16> {
    match error {
        CallError::Service(error) => Some(error.status()),
        CallError::UnknownRemote(error) => Some(error.status()),
        _ => None,
    }
}
async fn qualify() -> Result<(), &'static str> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.len() != 6 {
        return Err(
            "usage: qualify_configured MANIFEST APP_JWK PRODUCER_JWK LOOPBACK_RUNTIME_ORIGIN EXPECTED_TABLE_ID SCANDAL_URL",
        );
    }
    let fixture: Fixture = serde_json::from_slice(
        &std::fs::read(Path::new(&args[0])).map_err(|_| "fixture manifest unreadable")?,
    )
    .map_err(|_| "fixture manifest invalid")?;
    let origin: Url = fixture
        .origin
        .parse()
        .map_err(|_| "invalid fixture origin")?;
    let runtime: Url = args[3].parse().map_err(|_| "invalid runtime origin")?;
    if fixture.version != 1
        || !fixture.provisioned
        || fixture.run_id.len() != 32
        || !fixture.run_id.bytes().all(|byte| byte.is_ascii_hexdigit())
        || !fixture.resources.project_id.starts_with("o11y-fixture-")
        || fixture.api_url != "https://api.spiraldb.dev"
        || fixture.auth_url != "https://auth.spiraldb.com"
        || origin.scheme() != "https"
        || origin.origin().ascii_serialization() != fixture.origin
        || runtime.scheme() != "http"
        || !matches!(runtime.host_str(), Some("127.0.0.1" | "localhost"))
        || runtime.path() != "/"
        || runtime.query().is_some()
        || runtime.fragment().is_some()
        || !runtime.username().is_empty()
        || runtime.password().is_some()
    {
        return Err("refusing non-owned fixture or non-loopback runtime");
    }
    let expected: Uuid = args[4].parse().map_err(|_| "expected Table ID invalid")?;
    let app_key = private_key(&args[1])?;
    let producer_key = private_key(&args[2])?;
    let owner = installation_client(&fixture, &app_key, &args[5])?;
    let installation = owner
        .installations()
        .current()
        .get()
        .await
        .map_err(|_| "live installation lookup failed")?
        .installation;
    if installation.id != fixture.resources.installation_id
        || installation.organization_id != fixture.organization_id
        || installation.application_id != fixture.resources.application_id
        || installation.status != InstallationStatus::Active
    {
        return Err("fixture installation binding is not active");
    }
    let table = owner
        .project(&fixture.resources.project_id)
        .map_err(|_| "fixture Project invalid")?
        .table("main", TABLE_PATH)
        .await
        .map_err(|_| "fixture Table lookup failed")?;
    if table.identity().resource_id != expected {
        return Err("fixture Table ID mismatch");
    }
    let metadata = owner
        .tables()
        .get_version(TableId(expected), table.identity().version_id)
        .await
        .map_err(|_| "fixture Table metadata denied")?;
    if metadata.project_id != fixture.resources.project_id {
        return Err("fixture Table ownership mismatch");
    }
    let scope = InstallationScope {
        organization_id: OrgId::from(fixture.organization_id.clone()),
        installation_id: ClientId::from(fixture.resources.installation_id.clone()),
    };
    let named = NamedSink {
        log_resource_columns: vec![],
        traces_binding: None,
        metrics_binding: None,
        name: format!("runtime-qualification-{}", fixture.run_id),
        logs_binding: Some(
            LogsBinding::new(fixture.resources.project_id.clone(), "main", TABLE_PATH)
                .map_err(|_| "fixture locator invalid")?,
        ),
        sink: CurrentSink {
            lifecycle: SinkLifecycle::Active,
            snapshot: SinkSnapshot {
                version: ContractVersion::V1,
                reference: SinkReference {
                    id: SinkId(fixture.sink_id),
                    revision: SinkRevision(1u64.into()),
                },
                installation: scope.clone(),
                destinations: vec![SignalDestination {
                    signal: Signal::Logs,
                    table_id: TableId(expected),
                    processing: ProcessingRevision {
                        // Fixed app V1 storage/projection identities, matching ControlPlane creation.
                        schema: Uuid::from_u128(0x914b1e43_7696_4dbb_9b65_6137b10f753c),
                        processor: Uuid::from_u128(0xb9e49b41_3579_4f4c_a272_d580a9562e03),
                    },
                }],
                allowed_producer_ids: vec![WorkloadId::from(fixture.resources.workload_id.clone())],
            },
        },
    };
    let (database, connection) = local_database()?
        .connect(NoTls)
        .await
        .map_err(|_| "local fixture database unavailable")?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    let database = PostgresSinkDatabase::open(database)
        .await
        .map_err(|_| "local state migrations failed")?;
    let store = database.installation(scope);
    match store.named(SinkId(fixture.sink_id)).await {
        Ok(existing) if existing == named => {}
        Ok(_) => return Err("local fixture sink differs; refusing overwrite"),
        Err(DomainError::NotFound) => store
            .create(named)
            .await
            .map_err(|_| "fixture sink create failed; no overwrite attempted")?,
        Err(_) => return Err("fixture sink lookup failed"),
    }
    let audience = fixture.origin.clone();
    let source: TokenSource = CredentialChain::new(vec![
        provider(&fixture, &fixture.resources.workload_id, &producer_key)?
            .with_resource(audience)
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
        .map_err(|_| "exact sink producer token denied")?;
    let marker = format!("o11y-configured:{}:{}", fixture.run_id, Uuid::new_v4());
    let (payload, record) = request(&marker)?;
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(45))
        .build()
        .map_err(|_| "HTTP setup failed")?;
    let endpoint = runtime
        .join(&format!("/sinks/{}/v1/logs", fixture.sink_id))
        .map_err(|_| "runtime endpoint invalid")?;
    let denied = http
        .post(endpoint.clone())
        .bearer_auth("invalid-qualification-token")
        .header("content-type", "application/x-protobuf")
        .body(payload.clone())
        .send()
        .await
        .map_err(|_| "invalid producer request failed")?;
    if denied.status().as_u16() != 401 {
        return Err("invalid producer was not rejected");
    }
    let app = O11yClient::new(runtime.as_str()).map_err(|_| "generated app client setup failed")?;
    let denial = app
        .get_sink(
            AuthHeader::new(format!("Bearer {}", token.expose_secret())),
            SinkId(fixture.sink_id),
        )
        .await
        .err()
        .ok_or("producer credential unexpectedly read app resource")?;
    if error_status(denial) != Some(401) {
        return Err("producer app-resource denial had unexpected status");
    }
    let response = http
        .post(endpoint)
        .bearer_auth(token.expose_secret())
        .header("content-type", "application/x-protobuf")
        .body(payload)
        .send()
        .await
        .map_err(|_| "OTLP response unavailable; outcome may be ambiguous")?;
    if response.status().as_u16() != 200 {
        return Err("configured intake did not acknowledge publication");
    }
    let response = ExportLogsServiceResponse::decode(
        response
            .bytes()
            .await
            .map_err(|_| "OTLP response unreadable")?,
    )
    .map_err(|_| "OTLP response invalid")?;
    if response.partial_success.is_some_and(|partial| {
        partial.rejected_log_records != 0 || !partial.error_message.is_empty()
    }) {
        return Err("OTLP response reported partial success");
    }
    let reader = installation_client(&fixture, &app_key, &args[5])?;
    let table = reader
        .project(&fixture.resources.project_id)
        .map_err(|_| "reader Project invalid")?
        .table("main", TABLE_PATH)
        .await
        .map_err(|_| "independent Table lookup failed")?;
    if table.identity().resource_id != expected {
        return Err("independent Table identity changed");
    }
    let version = table.identity().version_id;
    let mut stream = table
        .scan(ScanOptions {
            filter: Some(
                Expression::try_from(eq(col("body_text"), lit(marker.clone())))
                    .map_err(|_| "native exact-marker predicate invalid")?,
            ),
            limit: Some(3),
            batch_rows: Some(3),
            ..Default::default()
        })
        .await
        .map_err(|_| "independent filtered scan planning failed")?
        .into_stream();
    let mut rows = 0;
    while let Some(batch) = stream.next_batch().await {
        let batch = batch.map_err(|_| "independent filtered scan failed")?;
        let bodies = batch
            .column_by_name("body_text")
            .and_then(|column| column.as_any().downcast_ref::<StringArray>())
            .ok_or("body column missing")?;
        let services = batch
            .column_by_name("service_name")
            .and_then(|column| column.as_any().downcast_ref::<StringArray>())
            .ok_or("service column missing")?;
        let timestamps = batch
            .column_by_name("time_unix_nano")
            .and_then(|column| column.as_any().downcast_ref::<UInt64Array>())
            .ok_or("timestamp column missing")?;
        let protobuf = batch
            .column_by_name("log_record_proto")
            .and_then(|column| column.as_any().downcast_ref::<BinaryArray>())
            .ok_or("record protobuf column missing")?;
        for row in 0..batch.num_rows() {
            if bodies.is_null(row)
                || bodies.value(row) != marker
                || services.is_null(row)
                || services.value(row) != SERVICE
                || timestamps.value(row) != record.time_unix_nano
                || protobuf.is_null(row)
                || LogRecord::decode(protobuf.value(row))
                    .map_err(|_| "stored official log protobuf invalid")?
                    .encode_to_vec()
                    != record.encode_to_vec()
            {
                return Err("independent native/protobuf row mismatch");
            }
            rows += 1;
        }
    }
    if rows != 1 {
        return Err(
            "exact synthetic marker was missing or unexpectedly duplicated in controlled one-request proof",
        );
    }
    println!(
        "{}",
        serde_json::json!({"proof":"configured PostgreSQL directory + exact retained revision + real publisher", "project_id":fixture.resources.project_id,"table_id":expected,"version_id":version,"marker":marker,"http_status":200,"rows":rows,"invalid_producer_status":401,"producer_app_resource_status":401,"human_oauth_qualified":false})
    );
    Ok(())
}
#[tokio::main]
async fn main() {
    let provider = o11y::self_trace::init().expect("self trace configuration");
    let result = qualify().await;
    if let Some(provider) = provider {
        let _ = provider.shutdown_with_timeout(Duration::from_secs(3));
    }
    if let Err(error) = result {
        eprintln!("configured runtime qualification failed: {error}");
        std::process::exit(1);
    }
}
