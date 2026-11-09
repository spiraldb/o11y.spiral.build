//! Opt-in existing owned-fixture qualification. Only prepare creates its two Tables/local sink.
//! Collector/server lifecycle belongs to the operator; credentials never appear in output.
use arrow_array::{Array as _, BinaryArray, RecordBatch, StringArray, UInt64Array};
use o11y_api::{O11yApi as _, O11yClient};
use o11y_model::{
    ClientId, ContractVersion, CurrentSink, DomainError, InstallationScope, OrgId,
    ProcessingRevision, Signal, SignalDestination, SinkId, SinkLifecycle, SinkReference,
    SinkRevision, SinkSnapshot, TableId, WorkloadId,
};
use o11y_state::{LogsBinding, NamedSink, PostgresSinkDatabase};
use o11y_storage::{logs_schema, traces_schema};
use o11y_telemetry::otlp::{
    collector::trace::v1::{ExportTraceServiceRequest, ExportTraceServiceResponse},
    common::v1::{AnyValue, InstrumentationScope, KeyValue, any_value::Value},
    resource::v1::Resource,
    trace::v1::{
        ResourceSpans, ScopeSpans, Span, Status,
        span::{Event, Link},
    },
};
use prost::Message as _;
use serde::{Deserialize, Serialize};
use spiral::api::apps::objects::InstallationStatus;
use spiral::auth::{
    AppTokenVerifier, CredentialChain, PrivateKeyCredentials, PrivateKeyJwtProvider, TokenSource,
};
use spiral::http::default_http_client;
use spiral::{AuthHeader, CallError, Client, Error as SdkError, Expression, ScanOptions, Table};
use std::env;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{Read as _, Write as _};
use std::net::IpAddr;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio_postgres::{
    Config as PostgresConfig, NoTls,
    config::{Host, SslMode},
};
use url::Url;
use uuid::Uuid;
use vortex_array::expr::{col, eq, lit};

const LOGS_PATH: &str = "logs_qualification";
const SPANS_PATH: &str = "spans_qualification";
const SERVICE: &str = "o11y-traces-runtime-qualification";
#[derive(Deserialize, Serialize)]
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
#[derive(Deserialize, Serialize)]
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

const TRACE_SCHEMA: u128 = 0x5033820e_b9a8_41f6_a061_4ee5183b1782;
const TRACE_PROCESSOR: u128 = 0x72b875f0_0d89_4340_8f86_8675d8ebc39b;
#[derive(Serialize, Deserialize)]
struct Proof {
    run_id: String,
    sink_id: Uuid,
    logs_table_id: Uuid,
    spans_table_id: Uuid,
    sink_revision: u64,
    traces: [Uuid; 2],
}
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut file| file.write_all(bytes))
        .map_err(|_| "private artifact exists or could not be written")
}
fn token_directory(run: &Path) -> Result<PathBuf, &'static str> {
    let path = run.join("token");
    if !path.exists() {
        DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|_| "private token directory unavailable")?;
    }
    let metadata =
        fs::symlink_metadata(&path).map_err(|_| "private token directory unavailable")?;
    if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
        return Err("token directory must be real/private");
    }
    Ok(path)
}
fn loopback_origin(value: &str) -> Result<Url, &'static str> {
    let url = Url::parse(value).map_err(|_| "invalid loopback origin")?;
    if url.scheme() != "http"
        || !matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("only explicit loopback HTTP origins allowed");
    }
    Ok(url)
}
fn attribute(name: &str, value: Value) -> KeyValue {
    KeyValue {
        key: name.into(),
        value: Some(AnyValue { value: Some(value) }),
        ..Default::default()
    }
}
fn traces(id: Uuid, transport: &str) -> Result<ExportTraceServiceRequest, &'static str> {
    let now = u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "clock unavailable")?
            .as_nanos(),
    )
    .map_err(|_| "clock overflow")?;
    let root_id = vec![1; 8];
    let root = Span {
        trace_id: id.as_bytes().to_vec(),
        span_id: root_id.clone(),
        name: format!("o11y-runtime-{transport}"),
        kind: 2,
        start_time_unix_nano: now,
        end_time_unix_nano: now + 1_000_000,
        flags: 1,
        attributes: vec![attribute(
            "exact_integer",
            Value::IntValue(9_007_199_254_740_993),
        )],
        events: vec![Event {
            time_unix_nano: now + 1,
            name: "fixture-event".into(),
            attributes: vec![attribute(
                "event.detail",
                Value::StringValue(transport.into()),
            )],
            ..Default::default()
        }],
        links: vec![Link {
            trace_id: Uuid::new_v4().as_bytes().to_vec(),
            span_id: vec![3; 8],
            flags: 1,
            attributes: vec![attribute("link.fixture", Value::BoolValue(true))],
            ..Default::default()
        }],
        status: Some(Status {
            code: 1,
            message: "fixture-status".into(),
        }),
        ..Default::default()
    };
    let child = Span {
        span_id: vec![2; 8],
        parent_span_id: root_id,
        name: format!("o11y-runtime-{transport}-child"),
        ..root.clone()
    };
    Ok(ExportTraceServiceRequest {
        resource_spans: vec![ResourceSpans {
            resource: Some(Resource {
                attributes: vec![attribute(
                    "service.name",
                    Value::StringValue(SERVICE.into()),
                )],
                ..Default::default()
            }),
            schema_url: "https://opentelemetry.io/schemas/1.25.0".into(),
            scope_spans: vec![ScopeSpans {
                scope: Some(InstrumentationScope {
                    name: "o11y-trace-proof".into(),
                    version: "1".into(),
                    ..Default::default()
                }),
                schema_url: "https://opentelemetry.io/schemas/1.25.0".into(),
                spans: vec![root, child],
            }],
        }],
    })
}
async fn provision(
    client: &Client,
    fixture: &Fixture,
    path: &str,
    empty: RecordBatch,
) -> Result<Table, &'static str> {
    let project = client
        .project(&fixture.resources.project_id)
        .map_err(|_| "fixture Project invalid")?;
    let head = project
        .branch("main")
        .await
        .map_err(|_| "fixture branch unavailable")?;
    let table = match head.table(path).await {
        Ok(table) => table,
        Err(SdkError::NotFound(_)) => {
            let table = project
                .write_table(empty.clone())
                .await
                .map_err(|_| "empty fixture Table write failed")?;
            let mut commit = head.commit();
            commit
                .create_table(path, &table)
                .map_err(|_| "fixture binding staging failed")?;
            let head = commit.publish().await.map_err(
                |_| "fixture Table publication failed or ambiguous; do not retry blindly",
            )?;
            head.table(path)
                .await
                .map_err(|_| "published fixture Table reopen failed")?
        }
        Err(_) => return Err("fixture Table lookup failed"),
    };
    let metadata = client
        .tables()
        .get_version(
            TableId(table.identity().resource_id),
            table.identity().version_id,
        )
        .await
        .map_err(|_| "actual Table metadata denied")?;
    let scan = table
        .scan(ScanOptions {
            limit: Some(1),
            ..Default::default()
        })
        .await
        .map_err(|_| "fixture Table schema lookup failed")?;
    if metadata.project_id != fixture.resources.project_id
        || scan.schema().fields() != empty.schema().fields()
    {
        return Err("fixture Table ownership/schema mismatch");
    }
    Ok(table)
}
async fn prepare(
    fixture: &Fixture,
    app_key: &str,
    producer_key: &str,
    run: &Path,
) -> Result<(), &'static str> {
    if run.join("trace-proof.json").exists() {
        return Err("proof already prepared; refusing mutation");
    }
    let client = installation_client(fixture, app_key, "https://scandal.spiraldb.dev")?;
    let current = client
        .installations()
        .current()
        .get()
        .await
        .map_err(|_| "live installation denied")?
        .installation;
    if current.id != fixture.resources.installation_id
        || current.organization_id != fixture.organization_id
        || current.application_id != fixture.resources.application_id
        || current.status != InstallationStatus::Active
    {
        return Err("installation is not exact active fixture");
    }
    let logs = provision(
        &client,
        fixture,
        LOGS_PATH,
        RecordBatch::new_empty(logs_schema()),
    )
    .await?;
    println!("owned logs Table={}", logs.identity().resource_id);
    let spans = provision(
        &client,
        fixture,
        SPANS_PATH,
        RecordBatch::new_empty(traces_schema()),
    )
    .await?;
    println!("owned spans Table={}", spans.identity().resource_id);
    let scope = InstallationScope {
        organization_id: OrgId::from(fixture.organization_id.clone()),
        installation_id: ClientId::from(fixture.resources.installation_id.clone()),
    };
    let named = NamedSink {
        log_resource_columns: vec![],
        metrics_binding: None,
        name: format!("trace-runtime-{}", fixture.run_id),
        logs_binding: Some(
            LogsBinding::new(fixture.resources.project_id.clone(), "main", LOGS_PATH)
                .map_err(|_| "invalid logs locator")?,
        ),
        traces_binding: Some(
            LogsBinding::new(fixture.resources.project_id.clone(), "main", SPANS_PATH)
                .map_err(|_| "invalid spans locator")?,
        ),
        sink: CurrentSink {
            lifecycle: SinkLifecycle::Active,
            snapshot: SinkSnapshot {
                version: ContractVersion::V1,
                reference: SinkReference {
                    id: SinkId(fixture.sink_id),
                    revision: SinkRevision(1.into()),
                },
                installation: scope.clone(),
                allowed_producer_ids: vec![WorkloadId::from(fixture.resources.workload_id.clone())],
                destinations: vec![
                    SignalDestination {
                        signal: Signal::Logs,
                        table_id: TableId(logs.identity().resource_id),
                        processing: ProcessingRevision {
                            schema: Uuid::from_u128(0x914b1e43_7696_4dbb_9b65_6137b10f753c),
                            processor: Uuid::from_u128(0xb9e49b41_3579_4f4c_a272_d580a9562e03),
                        },
                    },
                    SignalDestination {
                        signal: Signal::Traces,
                        table_id: TableId(spans.identity().resource_id),
                        processing: ProcessingRevision {
                            schema: Uuid::from_u128(TRACE_SCHEMA),
                            processor: Uuid::from_u128(TRACE_PROCESSOR),
                        },
                    },
                ],
            },
        },
    };
    let (pg, connection) = local_database()?
        .connect(NoTls)
        .await
        .map_err(|_| "local PG unavailable")?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    let database = PostgresSinkDatabase::open(pg)
        .await
        .map_err(|_| "committed state migrations failed")?;
    let store = database.installation(scope);
    match store.named(SinkId(fixture.sink_id)).await {
        Err(DomainError::NotFound) => store
            .create(named)
            .await
            .map_err(|_| "fixture sink creation failed; no overwrite attempted")?,
        _ => return Err("local sink already exists or lookup failed; no overwrite attempted"),
    }
    let proof = Proof {
        run_id: fixture.run_id.clone(),
        sink_id: fixture.sink_id,
        logs_table_id: logs.identity().resource_id,
        spans_table_id: spans.identity().resource_id,
        sink_revision: 1,
        traces: [Uuid::new_v4(), Uuid::new_v4()],
    };
    for (index, transport) in ["grpc", "http"].iter().enumerate() {
        write_private(
            &run.join(format!("{transport}.pb")),
            &traces(proof.traces[index], transport)?.encode_to_vec(),
        )?;
    }
    let source: TokenSource = CredentialChain::new(vec![
        provider(fixture, &fixture.resources.workload_id, producer_key)?
            .with_resource(format!("{}/sinks/{}", fixture.origin, fixture.sink_id))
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
    write_private(
        &token_directory(run)?.join("access.token"),
        token.expose_secret().as_bytes(),
    )?;
    write_private(
        &run.join("trace-proof.json"),
        &serde_json::to_vec_pretty(&proof).map_err(|_| "proof metadata encoding failed")?,
    )?;
    println!(
        "{}",
        serde_json::to_string(&proof).map_err(|_| "proof report failed")?
    );
    Ok(())
}
async fn refresh(fixture: &Fixture, producer_key: &str, run: &Path) -> Result<(), &'static str> {
    let audience = format!("{}/sinks/{}", fixture.origin, fixture.sink_id);
    let token = provider(fixture, &fixture.resources.workload_id, producer_key)?
        .with_resource(audience.clone())
        .token()
        .await
        .map_err(|_| "producer exchange failed")?
        .ok_or("producer token unavailable")?;
    let lifetime = token
        .remaining_lifetime()
        .map_err(|_| "SDK token lifetime unavailable")?
        .as_secs();
    let claims = AppTokenVerifier::new(
        reqwest::Client::new(),
        &fixture.origin,
        fixture.auth_url.parse().map_err(|_| "auth URL invalid")?,
    )
    .verify(token.expose_secret())
    .await
    .map_err(|_| "SDK fresh producer verification failed")?;
    if claims.aud != [audience]
        || claims.sub != fixture.resources.workload_id
        || claims.client_id != fixture.resources.workload_id
        || claims.inst.as_deref() != Some(&fixture.resources.installation_id)
        || claims.org_id.as_deref() != Some(&fixture.organization_id)
    {
        return Err("SDK verified producer binding mismatch");
    }
    let temporary = token_directory(run)?.join(format!(".producer-{}", Uuid::new_v4()));
    write_private(&temporary, token.expose_secret().as_bytes())?;
    fs::rename(temporary, token_directory(run)?.join("access.token"))
        .map_err(|_| "private token replacement failed")?;
    println!("public SDK producer verified exact scope; remaining_lifetime_seconds={lifetime}");
    Ok(())
}
async fn send(
    fixture: &Fixture,
    run: &Path,
    producer_key: &str,
    endpoints: &[String],
) -> Result<(), &'static str> {
    if endpoints.len() != 3 {
        return Err(
            "send requires Collector gRPC-pipeline HTTP origin, Collector HTTP-pipeline origin, runtime origin",
        );
    }
    refresh(fixture, producer_key, run).await?;
    let token = private_key(
        token_directory(run)?
            .join("access.token")
            .to_str()
            .ok_or("private token path invalid")?,
    )?;
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(45))
        .build()
        .map_err(|_| "HTTP setup failed")?;
    let runtime = loopback_origin(&endpoints[2])?;
    let wrong = runtime
        .join(&format!("/sinks/{}/v1/traces", Uuid::new_v4()))
        .map_err(|_| "wrong sink endpoint invalid")?;
    let response = http
        .post(wrong)
        .bearer_auth(&token)
        .header("content-type", "application/x-protobuf")
        .body(Vec::new())
        .send()
        .await
        .map_err(|_| "wrong sink smoke unavailable")?;
    if response.status().as_u16() != 401 {
        return Err("wrong sink audience was not denied");
    }
    let app = O11yClient::new(runtime.as_str()).map_err(|_| "generated app client setup failed")?;
    let denied = app
        .get_sink(
            AuthHeader::new(format!("Bearer {token}")),
            SinkId(fixture.sink_id),
        )
        .await
        .err()
        .ok_or("producer queried app API")?;
    let status = match denied {
        CallError::Service(error) => error.status(),
        CallError::UnknownRemote(error) => error.status(),
        _ => return Err("generated app denial unavailable"),
    };
    if status != 401 {
        return Err("producer app query did not return401");
    }
    for (index, transport) in ["grpc", "http"].iter().enumerate() {
        let endpoint = loopback_origin(&endpoints[index])?
            .join("/v1/traces")
            .map_err(|_| "Collector endpoint invalid")?;
        let payload = fs::read(run.join(format!("{transport}.pb")))
            .map_err(|_| "expected trace export unavailable")?;
        let response = http
            .post(endpoint)
            .header("content-type", "application/x-protobuf")
            .body(payload)
            .send()
            .await
            .map_err(|_| "Collector outcome ambiguous; do not retry blindly")?;
        if response.status().as_u16() != 200 {
            return Err("Collector did not acknowledge trace export");
        }
        let response = ExportTraceServiceResponse::decode(
            response
                .bytes()
                .await
                .map_err(|_| "Collector response unreadable")?,
        )
        .map_err(|_| "Collector response is not official OTLP")?;
        if response
            .partial_success
            .is_some_and(|partial| partial.rejected_spans != 0 || !partial.error_message.is_empty())
        {
            return Err("Collector returned partial success");
        }
    }
    println!(
        "Collector gRPC and HTTP exporter pipelines acknowledged; wrong_sink_status=401 producer_query_status=401"
    );
    Ok(())
}
async fn probe(
    fixture: &Fixture,
    app_key: &str,
    run: &Path,
    endpoints: &[String],
) -> Result<(), &'static str> {
    if endpoints.len() != 2 {
        return Err("probe requires both Collector HTTP receiver origins");
    }
    // Use new non-empty traces: Collectors can optimize empty exports without authenticating upstream.
    // This phase never exchanges a producer token or touches the token file; the running helper owns it.
    let previous: Proof = serde_json::from_slice(
        &fs::read(run.join("trace-proof.json")).map_err(|_| "initial proof unavailable")?,
    )
    .map_err(|_| "initial proof invalid")?;
    if previous.run_id != fixture.run_id || previous.sink_id != fixture.sink_id {
        return Err("initial proof scope mismatch");
    }
    let rotation = run.join("rotation");
    DirBuilder::new()
        .mode(0o700)
        .create(&rotation)
        .map_err(|_| "rotation proof already exists or directory unavailable")?;
    let proof = Proof {
        traces: [Uuid::new_v4(), Uuid::new_v4()],
        ..previous
    };
    write_private(
        &rotation.join("trace-proof.json"),
        &serde_json::to_vec_pretty(&proof).map_err(|_| "rotation proof encoding failed")?,
    )?;
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(35))
        .build()
        .map_err(|_| "probe HTTP setup failed")?;
    for (index, endpoint) in endpoints.iter().enumerate() {
        let transport = ["grpc", "http"][index];
        let payload = traces(proof.traces[index], transport)?.encode_to_vec();
        write_private(&rotation.join(format!("{transport}.pb")), &payload)?;
        let response = http
            .post(
                loopback_origin(endpoint)?
                    .join("/v1/traces")
                    .map_err(|_| "probe URL invalid")?,
            )
            .header("content-type", "application/x-protobuf")
            .body(payload)
            .send()
            .await
            .map_err(|_| "rotation probe outcome ambiguous; do not retry blindly")?;
        if response.status().as_u16() != 200 {
            return Err("rotation probe was not acknowledged");
        }
        let response = ExportTraceServiceResponse::decode(
            response
                .bytes()
                .await
                .map_err(|_| "rotation probe response unreadable")?,
        )
        .map_err(|_| "rotation probe OTLP response invalid")?;
        if response
            .partial_success
            .is_some_and(|partial| partial.rejected_spans != 0 || !partial.error_message.is_empty())
        {
            return Err("rotation probe returned partial success");
        }
    }
    verify(fixture, app_key, &rotation).await?;
    println!(
        "same running Collector gRPC and HTTP exporters published new spans using only the helper-renewed token file"
    );
    Ok(())
}
async fn verify(fixture: &Fixture, app_key: &str, run: &Path) -> Result<(), &'static str> {
    let proof: Proof = serde_json::from_slice(
        &fs::read(run.join("trace-proof.json")).map_err(|_| "proof unavailable")?,
    )
    .map_err(|_| "invalid proof")?;
    if proof.run_id != fixture.run_id || proof.sink_id != fixture.sink_id {
        return Err("proof is not owned fixture");
    }
    let client = installation_client(fixture, app_key, "https://scandal.spiraldb.dev")?;
    let table = client
        .project(&fixture.resources.project_id)
        .map_err(|_| "reader Project invalid")?
        .table("main", SPANS_PATH)
        .await
        .map_err(|_| "independent spans Table denied")?;
    if table.identity().resource_id != proof.spans_table_id {
        return Err("independent stable TableID mismatch");
    }
    for (index, transport) in ["grpc", "http"].iter().enumerate() {
        let expected = ExportTraceServiceRequest::decode(
            fs::read(run.join(format!("{transport}.pb")))
                .map_err(|_| "expected export unavailable")?
                .as_slice(),
        )
        .map_err(|_| "expected export invalid")?;
        let resource = &expected.resource_spans[0];
        let scope = &resource.scope_spans[0];
        let mut stream = table
            .scan(ScanOptions {
                filter: Some(
                    Expression::new(eq(
                        col("trace_id"),
                        lit(proof.traces[index].as_bytes().as_slice()),
                    ))
                    .map_err(|_| "native binary predicate invalid")?,
                ),
                limit: Some(3),
                batch_rows: Some(3),
                ..Default::default()
            })
            .await
            .map_err(|_| "independent exact trace scan failed")?
            .into_stream();
        let mut seen = Vec::new();
        while let Some(batch) = stream.next_batch().await {
            let batch = batch.map_err(|_| "independent native trace read failed")?;
            let column = |name: &str| {
                batch
                    .column_by_name(name)
                    .and_then(|c| c.as_any().downcast_ref::<BinaryArray>())
                    .ok_or("binary span projection missing")
            };
            let ids = column("trace_id")?;
            let spans = column("span_proto")?;
            let resources = column("resource_proto")?;
            let scopes = column("scope_proto")?;
            let names = batch
                .column_by_name("name")
                .and_then(|c| c.as_any().downcast_ref::<StringArray>())
                .ok_or("native name projection missing")?;
            let revisions = batch
                .column_by_name("sink_revision")
                .and_then(|c| c.as_any().downcast_ref::<UInt64Array>())
                .ok_or("sink revision missing")?;
            for row in 0..batch.num_rows() {
                if ids.is_null(row)
                    || spans.is_null(row)
                    || resources.is_null(row)
                    || scopes.is_null(row)
                    || names.is_null(row)
                    || revisions.is_null(row)
                {
                    return Err("null required trace projection");
                }
                let span =
                    Span::decode(spans.value(row)).map_err(|_| "stored official Span invalid")?;
                let Some(expected_span) = scope
                    .spans
                    .iter()
                    .find(|candidate| candidate.span_id == span.span_id)
                else {
                    return Err("unexpected span ID");
                };
                if ids.value(row) != proof.traces[index].as_bytes()
                    || &span != expected_span
                    || names.value(row) != span.name
                    || revisions.value(row) != proof.sink_revision
                    || Resource::decode(resources.value(row))
                        .map_err(|_| "stored resource invalid")?
                        != *resource
                            .resource
                            .as_ref()
                            .ok_or("expected resource missing")?
                    || InstrumentationScope::decode(scopes.value(row))
                        .map_err(|_| "stored scope invalid")?
                        != *scope.scope.as_ref().ok_or("expected scope missing")?
                {
                    return Err("native trace or official span/event/link/context mismatch");
                }
                if seen.contains(&span.span_id) {
                    return Err("duplicate span in bounded one-request proof");
                }
                seen.push(span.span_id);
            }
        }
        if seen.len() != 2 {
            return Err("expected root and child spans missing");
        }
    }
    println!(
        "{}",
        serde_json::json!({"proof":"configured PostgreSQL runtime + stock Collector gRPC/HTTP traces + independent native binary-filtered read", "project_id":fixture.resources.project_id, "spans_table_id":proof.spans_table_id,"version_id":table.identity().version_id,"traces":proof.traces,"matched_spans":4,"official_span_event_link_context_equal":true,"human_oauth_qualified":false})
    );
    Ok(())
}
async fn run() -> Result<(), &'static str> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.len() < 5 {
        return Err(
            "usage: qualify_traces_runtime prepare|refresh|send|verify|probe MANIFEST APP_JWK PRODUCER_JWK PRIVATE_RUN_DIR [COLLECTOR_GRPC_PIPELINE_HTTP_ORIGIN COLLECTOR_HTTP_PIPELINE_ORIGIN RUNTIME_ORIGIN]",
        );
    }
    let fixture: Fixture =
        serde_json::from_slice(&fs::read(&args[1]).map_err(|_| "owned manifest unavailable")?)
            .map_err(|_| "invalid fixture")?;
    let origin = Url::parse(&fixture.origin).map_err(|_| "invalid fixture origin")?;
    if fixture.version != 1
        || !fixture.provisioned
        || fixture.run_id.len() != 32
        || !fixture.run_id.bytes().all(|b| b.is_ascii_hexdigit())
        || !fixture.resources.project_id.starts_with("o11y-fixture-")
        || fixture.api_url != "https://api.spiraldb.dev"
        || fixture.auth_url != "https://auth.spiraldb.com"
        || origin.scheme() != "https"
        || origin.origin().ascii_serialization() != fixture.origin
    {
        return Err("not explicitly provisioned owned fixture");
    }
    let run = Path::new(&args[4]);
    let metadata = fs::metadata(run).map_err(|_| "private run directory unavailable")?;
    if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
        return Err("run directory must be private0700");
    }
    let app_key = private_key(&args[2])?;
    match args[0].as_str() {
        "prepare" if args.len() == 5 => {
            prepare(&fixture, &app_key, &private_key(&args[3])?, run).await
        }
        "refresh" if args.len() == 5 => refresh(&fixture, &private_key(&args[3])?, run).await,
        "send" => send(&fixture, run, &private_key(&args[3])?, &args[5..]).await,
        "probe" => probe(&fixture, &app_key, run, &args[5..]).await,
        "verify" if args.len() == 5 => verify(&fixture, &app_key, run).await,
        _ => Err("unknown qualification phase or invalid argument count"),
    }
}
#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("trace runtime qualification failed: {error}");
        std::process::exit(1);
    }
}
