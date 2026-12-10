//! Opt-in real configured metrics runtime proof. Reuses the explicitly owned points Table;
//! prepare creates only its empty logs Table and local sink. No producer token overrides.
use arrow_array::{
    Array, BinaryArray, Float64Array, Int32Array, Int64Array, ListArray, RecordBatch, StringArray,
    UInt64Array,
};
use o11y_api::{O11yApi as _, O11yClient};
use o11y_model::{
    ClientId, ContractVersion, CurrentSink, DomainError, InstallationScope, OrgId,
    ProcessingRevision, Signal, SignalDestination, SinkId, SinkLifecycle, SinkReference,
    SinkRevision, SinkSnapshot, TableId, WorkloadId,
};
use o11y_state::{LogsBinding, NamedSink, PostgresSinkDatabase};
use o11y_storage::{logs_schema, metrics_schema};
use o11y_telemetry::{
    Metrics, descriptor_identity,
    otlp::{
        collector::metrics::v1::{ExportMetricsServiceRequest, ExportMetricsServiceResponse},
        common::v1::{AnyValue, KeyValue, any_value::Value},
        metrics::v1::{
            ExponentialHistogramDataPoint, Gauge, HistogramDataPoint, Metric, NumberDataPoint,
            SummaryDataPoint, metric::Data, number_data_point,
        },
        resource::v1::Resource,
    },
    series_identity,
};
use prost::Message;
use serde::{Deserialize, Serialize};
use spiral::api::apps::objects::InstallationStatus;
use spiral::auth::{
    CredentialChain, PrivateKeyCredentials, PrivateKeyJwtProvider, TokenEndpoint, TokenSource,
};
use spiral::expr::{col, eq, lit};
use spiral::http::default_http_client;
use spiral::{AuthHeader, CallError, Client, Error as SdkError, Expression, ScanOptions, Table};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{Read as _, Write as _};
use std::net::IpAddr;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio_postgres::{
    Config as PostgresConfig, NoTls,
    config::{Host, SslMode},
};
use url::Url;
use uuid::Uuid;

const LOGS_PATH: &str = "logs_qualification";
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
        TokenEndpoint::discovered(
            &fixture
                .auth_url
                .parse::<Url>()
                .map_err(|_| "invalid auth endpoint")?,
        ),
    )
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

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut file| file.write_all(bytes))
        .map_err(|_| "private artifact exists or could not be written")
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

const METRICS_SCHEMA: u128 = 0xad721eff_bf34_4ae2_9c0b_1d073219a0e9;
const METRICS_PROCESSOR: u128 = 0x9f20d645_588c_4fd7_81f9_d63a7cba2795;
#[derive(Deserialize, Serialize)]
struct Binding {
    table_id: Uuid,
    branch: String,
    path: String,
    sink_revision: u64,
    schema_revision: Uuid,
    processor_revision: Uuid,
}
#[derive(Deserialize, Serialize)]
struct Proof {
    run_id: String,
    sink_id: Uuid,
    logs_table_id: Uuid,
    metrics: Binding,
    services: [String; 2],
    points_per_export: usize,
}
fn payload(service: &str) -> Result<Metrics, &'static str> {
    let mut request = ExportMetricsServiceRequest::decode(
        include_bytes!("../../../fixtures/otel/metrics.pb").as_slice(),
    )
    .map_err(|_| "independent metrics fixture invalid")?;
    let now = u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "clock unavailable")?
            .as_nanos(),
    )
    .map_err(|_| "clock overflow")?;
    let resource = &mut request.resource_metrics[0];
    resource.resource = Some(Resource {
        attributes: vec![KeyValue {
            key: "service.name".into(),
            value: Some(AnyValue {
                value: Some(Value::StringValue(service.into())),
            }),
            ..Default::default()
        }],
        ..Default::default()
    });
    let scope = &mut resource.scope_metrics[0];
    for metric in &mut scope.metrics {
        metric.name = format!("{service}:{}", metric.name);
        macro_rules! times {
            ($points:expr) => {
                for (index, point) in $points.iter_mut().enumerate() {
                    point.start_time_unix_nano = now - 1000;
                    point.time_unix_nano = now + index as u64;
                }
            };
        }
        match metric
            .data
            .as_mut()
            .ok_or("fixture metric family missing")?
        {
            Data::Gauge(v) => times!(v.data_points),
            Data::Sum(v) => times!(v.data_points),
            Data::Histogram(v) => times!(v.data_points),
            Data::ExponentialHistogram(v) => times!(v.data_points),
            Data::Summary(v) => times!(v.data_points),
        }
    }
    let values = [
        number_data_point::Value::AsInt(i64::MAX),
        number_data_point::Value::AsInt(i64::MIN),
        number_data_point::Value::AsDouble(f64::from_bits(0x7ff8_0000_0000_0042)),
        number_data_point::Value::AsDouble(-0.0),
        number_data_point::Value::AsDouble(f64::INFINITY),
        number_data_point::Value::AsDouble(f64::NEG_INFINITY),
    ];
    let mut points = values
        .into_iter()
        .enumerate()
        .map(|(index, value)| NumberDataPoint {
            start_time_unix_nano: now - 1000,
            time_unix_nano: now + index as u64,
            value: Some(value),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    points.push(NumberDataPoint {
        start_time_unix_nano: now + 999,
        time_unix_nano: now,
        flags: 1,
        ..Default::default()
    });
    scope.metrics.push(Metric {
        name: format!("{service}:exact-values-and-stale"),
        unit: "1".into(),
        data: Some(Data::Gauge(Gauge {
            data_points: points,
        })),
        ..Default::default()
    });
    Metrics::decode(request.encode_to_vec()).map_err(|_| "official metric export encoding failed")
}
fn points(source: &Metrics) -> Result<Vec<(String, Vec<u8>)>, &'static str> {
    let mut result = Vec::new();
    for (_, metric) in source.metrics() {
        macro_rules! collect {
            ($points:expr) => {
                for point in &$points {
                    result.push((metric.name.clone(), point.encode_to_vec()));
                }
            };
        }
        match metric.data.as_ref().ok_or("metric family absent")? {
            Data::Gauge(v) => collect!(v.data_points),
            Data::Sum(v) => collect!(v.data_points),
            Data::Histogram(v) => collect!(v.data_points),
            Data::ExponentialHistogram(v) => collect!(v.data_points),
            Data::Summary(v) => collect!(v.data_points),
        }
    }
    Ok(result)
}
async fn logs_table(client: &Client, fixture: &Fixture) -> Result<Table, &'static str> {
    let project = client
        .project(&fixture.resources.project_id)
        .map_err(|_| "fixture Project invalid")?;
    let head = project
        .branch("main")
        .await
        .map_err(|_| "fixture branch unavailable")?;
    let table = match head.table(LOGS_PATH).await {
        Ok(table) => table,
        Err(SdkError::NotFound(_)) => {
            let table = project
                .write_table(RecordBatch::new_empty(logs_schema()))
                .await
                .map_err(|_| "empty owned logs Table write failed")?;
            println!("owned logs Table={}", table.identity().resource_id);
            let mut commit = head.commit();
            commit
                .create_table(LOGS_PATH, &table)
                .map_err(|_| "owned logs binding staging failed")?;
            let head = commit.publish().await.map_err(
                |_| "owned logs binding publication failed or ambiguous; do not retry blindly",
            )?;
            head.table(LOGS_PATH)
                .await
                .map_err(|_| "owned logs reopen failed")?
        }
        Err(_) => return Err("owned logs lookup failed"),
    };
    let metadata = client
        .tables()
        .get_version(
            TableId(table.identity().resource_id),
            table.identity().version_id,
        )
        .await
        .map_err(|_| "logs metadata denied")?;
    let scan = table
        .scan(ScanOptions {
            limit: Some(1),
            ..Default::default()
        })
        .await
        .map_err(|_| "logs schema unavailable")?;
    if metadata.project_id != fixture.resources.project_id
        || scan.schema().fields() != logs_schema().fields()
    {
        return Err("owned logs metadata/schema mismatch");
    }
    Ok(table)
}
async fn prepare(
    fixture: &Fixture,
    app_key: &str,
    run: &Path,
    binding_path: &Path,
) -> Result<(), &'static str> {
    if run.join("metrics-proof.json").exists() {
        return Err("metrics proof already prepared; refusing mutation");
    }
    let binding: Binding = serde_json::from_slice(
        &fs::read(binding_path).map_err(|_| "released metrics binding unavailable")?,
    )
    .map_err(|_| "invalid released metrics binding")?;
    if binding.branch != "main"
        || binding.path != "metrics_qualification"
        || binding.sink_revision != 1
        || binding.schema_revision != Uuid::from_u128(METRICS_SCHEMA)
        || binding.processor_revision != Uuid::from_u128(METRICS_PROCESSOR)
    {
        return Err("released metrics binding mismatch");
    }
    let client = installation_client(fixture, app_key, "https://scandal.spiraldb.dev")?;
    let installation = client
        .installations()
        .current()
        .get()
        .await
        .map_err(|_| "current installation unavailable")?
        .installation;
    if installation.id != fixture.resources.installation_id
        || installation.application_id != fixture.resources.application_id
        || installation.organization_id != fixture.organization_id
        || installation.status != InstallationStatus::Active
    {
        return Err("fixture installation is not exact active binding");
    }
    let metrics = client
        .project(&fixture.resources.project_id)
        .map_err(|_| "metrics Project invalid")?
        .table(&binding.branch, &binding.path)
        .await
        .map_err(|_| "released metrics Table denied")?;
    let metadata = client
        .tables()
        .get_version(
            TableId(metrics.identity().resource_id),
            metrics.identity().version_id,
        )
        .await
        .map_err(|_| "actual metrics metadata denied")?;
    let scan = metrics
        .scan(ScanOptions {
            limit: Some(1),
            ..Default::default()
        })
        .await
        .map_err(|_| "metrics schema unavailable")?;
    if metrics.identity().resource_id != binding.table_id
        || metadata.project_id != fixture.resources.project_id
        || scan.schema().fields() != metrics_schema().fields()
    {
        return Err("released metrics identity/ownership/schema mismatch");
    }
    let logs = logs_table(&client, fixture).await?;
    let scope = InstallationScope {
        organization_id: OrgId::from(fixture.organization_id.clone()),
        installation_id: ClientId::from(fixture.resources.installation_id.clone()),
    };
    let named = NamedSink {
        log_resource_columns: vec![],
        name: format!("metrics-runtime-{}", fixture.run_id),
        logs_binding: Some(
            LogsBinding::new(fixture.resources.project_id.clone(), "main", LOGS_PATH)
                .map_err(|_| "logs locator invalid")?,
        ),
        traces_binding: None,
        metrics_binding: Some(
            LogsBinding::new(
                fixture.resources.project_id.clone(),
                &binding.branch,
                &binding.path,
            )
            .map_err(|_| "metrics locator invalid")?,
        ),
        sink: CurrentSink {
            lifecycle: SinkLifecycle::Active,
            snapshot: SinkSnapshot {
                version: ContractVersion::V1,
                reference: SinkReference {
                    id: SinkId(fixture.sink_id),
                    revision: SinkRevision(binding.sink_revision.into()),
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
                        signal: Signal::Metrics,
                        table_id: TableId(binding.table_id),
                        processing: ProcessingRevision {
                            schema: binding.schema_revision,
                            processor: binding.processor_revision,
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
            .map_err(|_| "local owned sink create failed; no overwrite attempted")?,
        _ => return Err("local sink exists or lookup failed; refusing overwrite"),
    };
    let services = [
        format!("o11y-runtime-{}-grpc", fixture.run_id),
        format!("o11y-runtime-{}-http", fixture.run_id),
    ];
    let mut count = 0;
    for (index, transport) in ["grpc", "http"].iter().enumerate() {
        let payload = payload(&services[index])?;
        let n = points(&payload)?.len();
        if index == 0 {
            count = n;
        } else if count != n {
            return Err("export point count differs");
        }
        write_private(&run.join(format!("metrics-{transport}.pb")), payload.raw())?;
    }
    if count * 2 > 200 {
        return Err("fixture exceeds bounded point budget");
    }
    let proof = Proof {
        run_id: fixture.run_id.clone(),
        sink_id: fixture.sink_id,
        logs_table_id: logs.identity().resource_id,
        metrics: binding,
        services,
        points_per_export: count,
    };
    write_private(
        &run.join("metrics-proof.json"),
        &serde_json::to_vec_pretty(&proof).map_err(|_| "proof encoding failed")?,
    )?;
    println!(
        "{}",
        serde_json::to_string(&proof).map_err(|_| "proof report unavailable")?
    );
    Ok(())
}
async fn send(fixture: &Fixture, run: &Path, endpoints: &[String]) -> Result<(), &'static str> {
    if endpoints.len() != 3 {
        return Err("send requires both Collector receiver origins and actual runtime origin");
    }
    // Read only the file owned by the running public SDK renewal helper. Never exchange or override it.
    let token = private_key(
        run.join("token/access.token")
            .to_str()
            .ok_or("private token path invalid")?,
    )?;
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(45))
        .build()
        .map_err(|_| "HTTP setup failed")?;
    let runtime = loopback_origin(&endpoints[2])?;
    let response = http
        .post(
            runtime
                .join(&format!("/sinks/{}/v1/metrics", Uuid::new_v4()))
                .map_err(|_| "wrong sink URL invalid")?,
        )
        .bearer_auth(&token)
        .header("content-type", "application/x-protobuf")
        .body(Vec::new())
        .send()
        .await
        .map_err(|_| "wrong sink probe unavailable")?;
    if response.status().as_u16() != 404 {
        return Err("wrong sink was not denied");
    }
    let app = O11yClient::new(runtime.as_str()).map_err(|_| "generated app client setup failed")?;
    let denial = app
        .get_sink(
            AuthHeader::new(format!("Bearer {token}")),
            SinkId(fixture.sink_id),
        )
        .await
        .err()
        .ok_or("producer queried interactive API")?;
    let status = match denial {
        CallError::Service(value) => value.status(),
        CallError::UnknownRemote(value) => value.status(),
        _ => return Err("producer query denial unavailable"),
    };
    if status != 401 {
        return Err("producer query did not return401");
    }
    for (index, transport) in ["grpc", "http"].iter().enumerate() {
        let payload = fs::read(run.join(format!("metrics-{transport}.pb")))
            .map_err(|_| "prepared metrics unavailable")?;
        let response = http
            .post(
                loopback_origin(&endpoints[index])?
                    .join("/v1/metrics")
                    .map_err(|_| "Collector URL invalid")?,
            )
            .header("content-type", "application/x-protobuf")
            .body(payload)
            .send()
            .await
            .map_err(|_| "Collector outcome ambiguous; do not retry blindly")?;
        if response.status().as_u16() != 200 {
            return Err("Collector did not acknowledge metrics");
        }
        let response = ExportMetricsServiceResponse::decode(
            response
                .bytes()
                .await
                .map_err(|_| "Collector response unreadable")?,
        )
        .map_err(|_| "official Collector response invalid")?;
        if response.partial_success.is_some_and(|partial| {
            partial.rejected_data_points != 0 || !partial.error_message.is_empty()
        }) {
            return Err("Collector reported partial metrics success");
        }
    }
    println!(
        "stock Collector gRPC+HTTP acknowledged; wrong_sink=404 producer_interactive_query=401"
    );
    Ok(())
}
async fn verify(fixture: &Fixture, app_key: &str, run: &Path) -> Result<(), &'static str> {
    let proof: Proof = serde_json::from_slice(
        &fs::read(run.join("metrics-proof.json")).map_err(|_| "proof unavailable")?,
    )
    .map_err(|_| "proof invalid")?;
    if proof.run_id != fixture.run_id || proof.sink_id != fixture.sink_id {
        return Err("proof scope mismatch");
    }
    let reader = installation_client(fixture, app_key, "https://scandal.spiraldb.dev")?;
    let table = reader
        .project(&fixture.resources.project_id)
        .map_err(|_| "reader Project invalid")?
        .table(&proof.metrics.branch, &proof.metrics.path)
        .await
        .map_err(|_| "independent metrics Table denied")?;
    if table.identity().resource_id != proof.metrics.table_id {
        return Err("independent stable metrics identity changed");
    }
    for (index, transport) in ["grpc", "http"].iter().enumerate() {
        let source = Metrics::decode(
            fs::read(run.join(format!("metrics-{transport}.pb")))
                .map_err(|_| "expected metrics unavailable")?,
        )
        .map_err(|_| "expected metrics invalid")?;
        let mut expected = points(&source)?;
        let mut stream = table
            .scan(ScanOptions {
                filter: Some(
                    Expression::try_from(eq(
                        col("service_name"),
                        lit(proof.services[index].clone()),
                    ))
                    .map_err(|_| "native exact service predicate invalid")?,
                ),
                limit: Some(41),
                batch_rows: Some(41),
                ..Default::default()
            })
            .await
            .map_err(|_| "independent filtered metric scan failed")?
            .into_stream();
        let mut batches = Vec::new();
        let mut rows = 0;
        while let Some(batch) = stream.next_batch().await {
            let batch = batch.map_err(|_| "independent metrics batch read failed")?;
            rows += batch.num_rows();
            let names = column::<StringArray>(&batch, "metric_name")?;
            let protos = column::<BinaryArray>(&batch, "point_proto")?;
            let revisions = column::<UInt64Array>(&batch, "sink_revision")?;
            for row in 0..batch.num_rows() {
                if names.is_null(row)
                    || protos.is_null(row)
                    || revisions.is_null(row)
                    || revisions.value(row) != proof.metrics.sink_revision
                {
                    return Err("required metric native/provenance projection missing");
                }
                let position = expected
                    .iter()
                    .position(|(name, proto)| {
                        name == names.value(row) && proto.as_slice() == protos.value(row)
                    })
                    .ok_or("unexpected or duplicate known point payload")?;
                expected.swap_remove(position);
            }
            batches.push(batch);
        }
        if rows != proof.points_per_export || !expected.is_empty() {
            return Err("one or more distinct expected points missing");
        }
        verify_official_rows(&batches, &source)?;
    }
    println!(
        "{}",
        serde_json::json!({"proof":"actual configured PG runtime + stock Collector TLS gRPC/HTTP metrics + independent native/protobuf/context/histogram reads","project_id":fixture.resources.project_id,"metrics_table_id":proof.metrics.table_id,"version_id":table.identity().version_id,"points":proof.points_per_export*2,"families":5,"exact_integer_float_bits_stale_and_native_lists":true,"human_oauth_qualified":false})
    );
    Ok(())
}
fn column<'a, T: 'static>(batch: &'a RecordBatch, name: &str) -> Result<&'a T, &'static str> {
    batch
        .column_by_name(name)
        .and_then(|array| array.as_any().downcast_ref())
        .ok_or("required typed native column unavailable")
}
fn verify_official_rows(batches: &[RecordBatch], source: &Metrics) -> Result<(), &'static str> {
    for (context, metric) in source.metrics() {
        let mut descriptor = metric.clone();
        let points: Vec<(Vec<u8>, &[KeyValue])> =
            match descriptor.data.as_mut().ok_or("metric family absent")? {
                Data::Gauge(g) => {
                    g.data_points.clear();
                    let Some(Data::Gauge(original)) = &metric.data else {
                        return Err("gauge family mismatch");
                    };
                    original
                        .data_points
                        .iter()
                        .map(|p| (p.encode_to_vec(), p.attributes.as_slice()))
                        .collect()
                }
                Data::Sum(s) => {
                    s.data_points.clear();
                    let Some(Data::Sum(original)) = &metric.data else {
                        return Err("sum family mismatch");
                    };
                    original
                        .data_points
                        .iter()
                        .map(|p| (p.encode_to_vec(), p.attributes.as_slice()))
                        .collect()
                }
                Data::Histogram(h) => {
                    h.data_points.clear();
                    let Some(Data::Histogram(original)) = &metric.data else {
                        return Err("histogram family mismatch");
                    };
                    original
                        .data_points
                        .iter()
                        .map(|p| (p.encode_to_vec(), p.attributes.as_slice()))
                        .collect()
                }
                Data::ExponentialHistogram(h) => {
                    h.data_points.clear();
                    let Some(Data::ExponentialHistogram(original)) = &metric.data else {
                        return Err("exponential family mismatch");
                    };
                    original
                        .data_points
                        .iter()
                        .map(|p| (p.encode_to_vec(), p.attributes.as_slice()))
                        .collect()
                }
                Data::Summary(s) => {
                    s.data_points.clear();
                    let Some(Data::Summary(original)) = &metric.data else {
                        return Err("summary family mismatch");
                    };
                    original
                        .data_points
                        .iter()
                        .map(|p| (p.encode_to_vec(), p.attributes.as_slice()))
                        .collect()
                }
            };
        for (encoded, attrs) in points {
            let mut found = None;
            for batch in batches {
                let names = column::<StringArray>(batch, "metric_name")?;
                let protos = column::<BinaryArray>(batch, "point_proto")?;
                if let Some(index) = (0..batch.num_rows())
                    .find(|i| names.value(*i) == metric.name && protos.value(*i) == encoded)
                {
                    found = Some((batch, index));
                    break;
                }
            }
            let (batch, index) = found.ok_or("official point missing after independent read")?;
            if column::<BinaryArray>(batch, "metric_descriptor_proto")?.value(index)
                != descriptor.encode_to_vec()
                || column::<BinaryArray>(batch, "series_key")?.value(index)
                    != series_identity(context, metric, attrs)
                        .map_err(|_| "expected series invalid")?
                || column::<BinaryArray>(batch, "descriptor_key")?.value(index)
                    != descriptor_identity(metric).map_err(|_| "expected descriptor invalid")?
                || column::<BinaryArray>(batch, "resource_proto")?.value(index)
                    != context
                        .resource
                        .ok_or("expected Resource missing")?
                        .encode_to_vec()
                || column::<BinaryArray>(batch, "scope_proto")?.value(index)
                    != context
                        .scope
                        .ok_or("expected Scope missing")?
                        .encode_to_vec()
            {
                return Err("known proto/context/canonical identity roundtrip mismatch");
            }
            match column::<Int32Array>(batch, "family")?.value(index) {
                0 | 1 => {
                    let point = NumberDataPoint::decode(encoded.as_slice())
                        .map_err(|_| "stored NumberDataPoint invalid")?;
                    match point.value {
                        Some(number_data_point::Value::AsInt(value)) => {
                            if column::<Int64Array>(batch, "value_int")?.value(index) != value
                                || !column::<Float64Array>(batch, "value_double")?.is_null(index)
                            {
                                return Err("exact integer projection mismatch");
                            }
                        }
                        Some(number_data_point::Value::AsDouble(value)) => {
                            if column::<Float64Array>(batch, "value_double")?
                                .value(index)
                                .to_bits()
                                != value.to_bits()
                                || !column::<Int64Array>(batch, "value_int")?.is_null(index)
                            {
                                return Err("nonfinite or exact float projection mismatch");
                            }
                        }
                        None if point.flags & 1 != 0 => {
                            if !column::<Int64Array>(batch, "value_int")?.is_null(index)
                                || !column::<Float64Array>(batch, "value_double")?.is_null(index)
                            {
                                return Err("missing point should retain null numeric payload");
                            }
                        }
                        None => return Err("recorded number value absent"),
                    }
                    if !column::<ListArray>(batch, "bucket_counts")?.is_null(index) {
                        return Err("non-histogram list parent should be null");
                    }
                }
                2 => {
                    let point = HistogramDataPoint::decode(encoded.as_slice())
                        .map_err(|_| "stored HistogramDataPoint invalid")?;
                    if u64_list(batch, index, "bucket_counts")? != Some(point.bucket_counts)
                        || f64_list(batch, index, "explicit_bounds")?
                            != Some(point.explicit_bounds.iter().map(|v| v.to_bits()).collect())
                    {
                        return Err("native explicit histogram lists mismatch");
                    }
                }
                3 => {
                    let point = ExponentialHistogramDataPoint::decode(encoded.as_slice())
                        .map_err(|_| "stored ExponentialHistogramDataPoint invalid")?;
                    if column::<Int32Array>(batch, "scale")?.value(index) != point.scale
                        || column::<UInt64Array>(batch, "zero_count")?.value(index)
                            != point.zero_count
                        || u64_list(batch, index, "positive_bucket_counts")?
                            != point.positive.map(|b| b.bucket_counts)
                        || u64_list(batch, index, "negative_bucket_counts")?
                            != point.negative.map(|b| b.bucket_counts)
                    {
                        return Err("native exponential histogram or null/empty lists mismatch");
                    }
                }
                4 => {
                    let point = SummaryDataPoint::decode(encoded.as_slice())
                        .map_err(|_| "stored SummaryDataPoint invalid")?;
                    if f64_list(batch, index, "quantiles")?
                        != Some(
                            point
                                .quantile_values
                                .iter()
                                .map(|q| q.quantile.to_bits())
                                .collect(),
                        )
                        || f64_list(batch, index, "quantile_values")?
                            != Some(
                                point
                                    .quantile_values
                                    .iter()
                                    .map(|q| q.value.to_bits())
                                    .collect(),
                            )
                    {
                        return Err("native ordered summary lists mismatch");
                    }
                }
                _ => return Err("unknown stored metric family"),
            }
        }
    }
    Ok(())
}
fn u64_list(
    batch: &RecordBatch,
    index: usize,
    name: &str,
) -> Result<Option<Vec<u64>>, &'static str> {
    let list = column::<ListArray>(batch, name)?;
    if list.is_null(index) {
        return Ok(None);
    }
    let child = list.value(index);
    let child = child
        .as_any()
        .downcast_ref::<UInt64Array>()
        .ok_or("list child not UInt64")?;
    Ok(Some(child.values().to_vec()))
}
fn f64_list(
    batch: &RecordBatch,
    index: usize,
    name: &str,
) -> Result<Option<Vec<u64>>, &'static str> {
    let list = column::<ListArray>(batch, name)?;
    if list.is_null(index) {
        return Ok(None);
    }
    let child = list.value(index);
    let child = child
        .as_any()
        .downcast_ref::<Float64Array>()
        .ok_or("list child not Float64")?;
    Ok(Some(child.values().iter().map(|v| v.to_bits()).collect()))
}
async fn run() -> Result<(), &'static str> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.len() < 4 {
        return Err(
            "usage: qualify_metrics_runtime prepare|send|verify MANIFEST APP_JWK PRIVATE_RUN_DIR [METRICS_BINDING | GRPC_PIPELINE_HTTP_ORIGIN HTTP_PIPELINE_ORIGIN RUNTIME_ORIGIN]",
        );
    }
    let fixture: Fixture = serde_json::from_slice(
        &fs::read(&args[1]).map_err(|_| "owned fixture manifest unavailable")?,
    )
    .map_err(|_| "fixture manifest invalid")?;
    let origin = Url::parse(&fixture.origin).map_err(|_| "fixture origin invalid")?;
    if fixture.version != 1
        || !fixture.provisioned
        || fixture.run_id.len() != 32
        || !fixture.run_id.bytes().all(|byte| byte.is_ascii_hexdigit())
        || !fixture.resources.project_id.starts_with("o11y-fixture-")
        || fixture.api_url != "https://api.spiraldb.dev"
        || fixture.auth_url != "https://auth.spiraldb.com"
        || origin.scheme() != "https"
        || origin.origin().ascii_serialization() != fixture.origin
    {
        return Err("not explicitly owned fixture");
    }
    let app_key = private_key(&args[2])?;
    let run = Path::new(&args[3]);
    let metadata = fs::symlink_metadata(run).map_err(|_| "private run directory unavailable")?;
    if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
        return Err("run directory must be real/private0700");
    }
    match args[0].as_str() {
        "prepare" if args.len() == 5 => prepare(&fixture, &app_key, run, Path::new(&args[4])).await,
        "send" => send(&fixture, run, &args[4..]).await,
        "verify" if args.len() == 4 => verify(&fixture, &app_key, run).await,
        _ => Err("unknown phase or invalid argument count"),
    }
}
#[tokio::main]
async fn main() {
    match tokio::time::timeout(Duration::from_secs(180), run()).await {
        Ok(Ok(())) => {}
        Ok(Err(stage)) => {
            eprintln!("metrics runtime qualification failed: {stage}");
            std::process::exit(1)
        }
        Err(_) => {
            eprintln!("metrics qualification deadline exceeded; publication may be ambiguous");
            std::process::exit(1)
        }
    }
}
