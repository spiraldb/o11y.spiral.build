//! Shared opt-in runtime qualification mechanics. Explicit installation SDK seeds and reads.
//! No delegated-human API or OAuth success is claimed.
use arrow_array::{
    Array, BinaryArray, Float64Array, Int32Array, Int64Array, RecordBatch, StringArray, UInt64Array,
};
use o11y_api::{O11yApi as _, O11yClient};
use o11y_model::{
    ClientId, ContractVersion, CurrentSink, DomainError, InstallationScope, OrgId,
    ProcessingRevision, Signal, SignalDestination, SinkId, SinkLifecycle, SinkReference,
    SinkRevision, SinkSnapshot, TableId, WorkloadId,
};
use o11y_state::{NamedSink, PostgresSinkDatabase, TableBinding};
use o11y_storage::VortexExpressionExt;
use o11y_storage::{logs_schema, metrics_schema, traces_schema};
use o11y_telemetry::otlp::{
    collector::{
        logs::v1::{ExportLogsServiceRequest, ExportLogsServiceResponse},
        metrics::v1::{ExportMetricsServiceRequest, ExportMetricsServiceResponse},
        trace::v1::{ExportTraceServiceRequest, ExportTraceServiceResponse},
    },
    common::v1::{AnyValue, InstrumentationScope, KeyValue, any_value::Value},
    logs::v1::{LogRecord, ResourceLogs, ScopeLogs},
    metrics::v1::{metric::Data, number_data_point::Value as NumberValue},
    resource::v1::Resource,
};
use prost::Message;
use serde::{Deserialize, Serialize};
use spiral::{
    AuthHeader, CallError, Client, Error as SdkError, Expression, ScanOptions,
    api::apps::objects::InstallationStatus,
    auth::{CredentialChain, PrivateKeyCredentials, PrivateKeyJwtProvider, TokenSource},
    http::default_http_client,
};
use std::{
    collections::BTreeMap,
    env, fs,
    io::Write,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio_postgres::{Config, NoTls, config::Host};
use url::Url;
use uuid::Uuid;
use vortex_array::expr::{col, eq, lit};
type Result<T> = std::result::Result<T, &'static str>;
const PATHS: [&str; 3] = ["linux_logs", "linux_spans", "linux_points"];
const SIGNALS: [&str; 3] = ["logs", "traces", "metrics"];
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Kind {
    #[default]
    Linux,
    Mixed,
}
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
    #[serde(skip)]
    kind: Kind,
}
#[derive(Deserialize)]
struct Resources {
    project_id: String,
    application_id: String,
    installation_id: String,
    workload_id: String,
}
#[derive(Serialize, Deserialize)]
struct Proof {
    run_id: String,
    sink_id: Uuid,
    tables: [Uuid; 3],
}
fn private(path: &Path) -> Result<String> {
    use std::os::unix::fs::PermissionsExt;
    let meta = fs::symlink_metadata(path).map_err(|_| "private file unavailable")?;
    if !meta.is_file() || meta.permissions().mode() & 0o077 != 0 || meta.len() > 65536 {
        return Err("private file permissions/size invalid");
    }
    fs::read_to_string(path).map_err(|_| "private file unreadable")
}
fn client(f: &Fixture, key: &str) -> Result<Client> {
    let auth: Url = f.auth_url.parse().map_err(|_| "auth endpoint invalid")?;
    let provider = PrivateKeyJwtProvider::new(
        default_http_client().map_err(|_| "HTTP setup failed")?,
        &auth,
    )
    .map_err(|_| "provider setup failed")?
    .with_credentials(
        PrivateKeyCredentials::from_jwk(f.resources.application_id.clone(), key)
            .map_err(|_| "invalid app key")?,
    );
    let source: TokenSource = CredentialChain::new(vec![provider.into()]).into();
    Client::builder()
        .api_url(&f.api_url)
        .auth_url(&f.auth_url)
        .scandal_url("https://scandal.spiraldb.dev")
        .trusted_issuer(&f.resources.installation_id, source)
        .build()
        .map_err(|_| "installation client setup failed")
}
fn scope(f: &Fixture) -> InstallationScope {
    InstallationScope {
        organization_id: OrgId::from(f.organization_id.clone()),
        installation_id: ClientId::from(f.resources.installation_id.clone()),
    }
}
fn snapshot(f: &Fixture, p: &Proof) -> SinkSnapshot {
    let ids = [
        (
            Signal::Logs,
            0x914b1e43_7696_4dbb_9b65_6137b10f753c,
            0xb9e49b41_3579_4f4c_a272_d580a9562e03,
        ),
        (
            Signal::Traces,
            0x5033820e_b9a8_41f6_a061_4ee5183b1782,
            0x72b875f0_0d89_4340_8f86_8675d8ebc39b,
        ),
        (
            Signal::Metrics,
            0xad721eff_bf34_4ae2_9c0b_1d073219a0e9,
            0x9f20d645_588c_4fd7_81f9_d63a7cba2795,
        ),
    ];
    SinkSnapshot {
        version: ContractVersion::V1,
        reference: SinkReference {
            id: SinkId(f.sink_id),
            revision: SinkRevision(1.into()),
        },
        installation: scope(f),
        allowed_producer_ids: vec![WorkloadId::from(f.resources.workload_id.clone())],
        destinations: ids
            .into_iter()
            .enumerate()
            .map(|(i, (signal, schema, processor))| SignalDestination {
                signal,
                table_id: TableId(p.tables[i]),
                processing: ProcessingRevision {
                    schema: Uuid::from_u128(schema),
                    processor: Uuid::from_u128(processor),
                },
            })
            .collect(),
    }
}
async fn seed(f: &Fixture, key: &str, run: &Path) -> Result<()> {
    if run.join("proof.json").exists() {
        return Err("proof already seeded");
    }
    let c = client(f, key)?;
    let active = c
        .installations()
        .current()
        .get()
        .await
        .map_err(|_| "live installation unavailable")?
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
    let metadata = project.get().await.map_err(|_| "Project unavailable")?;
    if metadata.organization_id != f.organization_id
        || metadata.description.as_deref() != Some(format!("o11y-fixture-{}", f.run_id).as_str())
    {
        return Err("Project ownership mismatch");
    }
    let head = project
        .branch("main")
        .await
        .map_err(|_| "branch unavailable")?;
    let mut commit = head.commit();
    let mut tables = Vec::new();
    for (path, schema) in PATHS
        .into_iter()
        .zip([logs_schema(), traces_schema(), metrics_schema()])
    {
        match head.table(path).await {
            Err(SdkError::NotFound(_)) => {}
            _ => return Err("refusing existing/unverified binding"),
        }
        let table = project
            .write_table(RecordBatch::new_empty(schema))
            .await
            .map_err(|_| "empty Table write failed")?;
        tables.push(table.identity().resource_id);
        commit
            .create_table(path, &table)
            .map_err(|_| "binding staging failed")?;
    }
    commit
        .publish()
        .await
        .map_err(|_| "bindings publication failed or ambiguous")?;
    let p = Proof {
        run_id: f.run_id.clone(),
        sink_id: f.sink_id,
        tables: tables.try_into().map_err(|_| "three targets required")?,
    };
    let mut pg: Config = env::var("O11Y_DATABASE_URL")
        .map_err(|_| "explicit DB required")?
        .parse()
        .map_err(|_| "DB config invalid")?;
    if pg.get_hosts().is_empty()||pg.get_hosts().iter().any(|h|!matches!(h,Host::Tcp(s) if s.parse::<std::net::IpAddr>().is_ok_and(|ip|ip.is_loopback())))||pg.get_hostaddrs().iter().any(|a|!a.is_loopback()){return Err("only explicit loopback DB allowed");}
    pg.connect_timeout(Duration::from_secs(5));
    let (connection, driver) = pg
        .connect(NoTls)
        .await
        .map_err(|_| "local PG unavailable")?;
    tokio::spawn(async move {
        let _ = driver.await;
    });
    let db = PostgresSinkDatabase::open(connection)
        .await
        .map_err(|_| "committed migrations failed")?;
    let store = db.installation(scope(f));
    let binding = |i: usize| {
        TableBinding::new(f.resources.project_id.clone(), "main", PATHS[i])
            .map_err(|_| "locator invalid")
    };
    match store.named(SinkId(f.sink_id)).await {
        Err(DomainError::NotFound) => {}
        _ => return Err("refusing existing/unverified sink"),
    }
    store
        .create(NamedSink {
            log_resource_columns: vec![],
            name: format!("linux-{}", f.run_id),
            logs_binding: Some(binding(0)?),
            traces_binding: Some(binding(1)?),
            metrics_binding: Some(binding(2)?),
            sink: CurrentSink {
                lifecycle: SinkLifecycle::Active,
                snapshot: snapshot(f, &p),
            },
        })
        .await
        .map_err(|_| "sink seed failed")?;
    fs::write(
        run.join("proof.json"),
        serde_json::to_vec_pretty(&p).map_err(|_| "proof encoding failed")?,
    )
    .map_err(|_| "proof write failed")?;
    println!("seeded committed PostgreSQL state and three empty owned Tables");
    Ok(())
}
fn marker(f: &Fixture, phase: &str, transport: &str) -> String {
    match f.kind {
        Kind::Linux => format!("linux-{}-{phase}-{transport}", f.run_id),
        Kind::Mixed => format!("mixed-{}-{}-{phase}-{transport}", f.run_id, f.sink_id),
    }
}
fn resource(service: &str) -> Resource {
    Resource {
        attributes: vec![KeyValue {
            key: "service.name".into(),
            value: Some(AnyValue {
                value: Some(Value::StringValue(service.into())),
            }),
            ..Default::default()
        }],
        ..Default::default()
    }
}
fn payloads(f: &Fixture, run: &Path, phase: &str) -> Result<()> {
    if !["initial", "restarted"].contains(&phase)
        && !(f.kind == Kind::Mixed
            && ["queued", "ambiguous", "publication", "catalog-loss"].contains(&phase))
    {
        return Err("unknown bounded phase");
    }
    for transport in ["http", "grpc"] {
        let service = marker(f, phase, transport);
        let now = u64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| "clock invalid")?
                .as_nanos(),
        )
        .map_err(|_| "clock overflow")?;
        let trace = Uuid::new_v4();
        let span = Uuid::new_v4();
        let logs = ExportLogsServiceRequest {
            resource_logs: vec![ResourceLogs {
                resource: Some(resource(&service)),
                scope_logs: vec![ScopeLogs {
                    scope: Some(InstrumentationScope {
                        name: "linux-qualification".into(),
                        version: "v1".into(),
                        ..Default::default()
                    }),
                    log_records: vec![LogRecord {
                        time_unix_nano: now,
                        observed_time_unix_nano: now,
                        severity_number: 9,
                        severity_text: "INFO".into(),
                        body: Some(AnyValue {
                            value: Some(Value::StringValue(service.clone())),
                        }),
                        trace_id: trace.as_bytes().to_vec(),
                        span_id: span.as_bytes()[..8].to_vec(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            }],
        };
        let mut traces = ExportTraceServiceRequest::decode(
            include_bytes!("../../../../fixtures/otel/traces.pb").as_slice(),
        )
        .map_err(|_| "trace fixture invalid")?;
        for r in &mut traces.resource_spans {
            r.resource = Some(resource(&service));
            for s in &mut r.scope_spans {
                for p in &mut s.spans {
                    p.trace_id = trace.as_bytes().to_vec();
                    p.span_id = span.as_bytes()[..8].to_vec();
                    p.name = service.clone();
                    p.start_time_unix_nano = now;
                    p.end_time_unix_nano = now + 100;
                }
            }
        }
        let mut metrics = ExportMetricsServiceRequest::decode(
            include_bytes!("../../../../fixtures/otel/metrics.pb").as_slice(),
        )
        .map_err(|_| "metrics fixture invalid")?;
        for r in &mut metrics.resource_metrics {
            r.resource = Some(resource(&service));
        }
        for (signal, bytes) in SIGNALS.into_iter().zip([
            logs.encode_to_vec(),
            traces.encode_to_vec(),
            metrics.encode_to_vec(),
        ]) {
            let file = run.join(format!("{phase}-{transport}-{signal}.pb"));
            if file.exists() {
                return Err("refusing payload regeneration");
            }
            fs::write(file, bytes).map_err(|_| "payload write failed")?;
        }
    }
    Ok(())
}
fn loopback(value: &str) -> Result<Url> {
    let url = Url::parse(value).map_err(|_| "endpoint invalid")?;
    if url.scheme() != "http"
        || url.host_str() != Some("127.0.0.1")
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("explicit loopback HTTP origin required");
    }
    Ok(url)
}
#[derive(Clone, Copy)]
enum SendTarget {
    Collector,
    Runtime,
    RuntimeHttp,
}
async fn send(
    f: &Fixture,
    run: &Path,
    phase: &str,
    endpoints: &[String],
    probe_auth: bool,
    target: SendTarget,
) -> Result<()> {
    if endpoints.len() != 3 {
        return Err("send requires HTTP pipeline, gRPC pipeline and runtime origins");
    }
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(45))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "HTTP setup failed")?;
    for (transport, origin) in ["http", "grpc"].into_iter().zip(&endpoints[..2]) {
        if matches!(target, SendTarget::RuntimeHttp) && transport == "grpc" {
            continue;
        }
        for signal in SIGNALS {
            let bytes = fs::read(run.join(format!("{phase}-{transport}-{signal}.pb")))
                .map_err(|_| "payload unavailable")?;
            let suffix = match target {
                SendTarget::Collector => format!("/v1/{signal}"),
                SendTarget::Runtime | SendTarget::RuntimeHttp => {
                    format!("/sinks/{}/v1/{signal}", f.sink_id)
                }
            };
            let mut request = http
                .post(
                    loopback(origin)?
                        .join(&suffix)
                        .map_err(|_| "OTLP path invalid")?,
                )
                .header("content-type", "application/x-protobuf")
                .body(bytes);
            if matches!(target, SendTarget::Runtime | SendTarget::RuntimeHttp) {
                request = request.bearer_auth(private(&run.join("access.token"))?);
            }
            let response = request
                .send()
                .await
                .map_err(|_| "Collector outcome ambiguous; no automatic resend")?;
            if response.status().as_u16() != 200 {
                return Err("Collector export not acknowledged");
            }
            let bytes = response
                .bytes()
                .await
                .map_err(|_| "Collector response unreadable")?;
            let rejected = match signal {
                "logs" => ExportLogsServiceResponse::decode(bytes)
                    .map_err(|_| "official logs response invalid")?
                    .partial_success
                    .is_some_and(|v| v.rejected_log_records != 0 || !v.error_message.is_empty()),
                "traces" => ExportTraceServiceResponse::decode(bytes)
                    .map_err(|_| "official traces response invalid")?
                    .partial_success
                    .is_some_and(|v| v.rejected_spans != 0 || !v.error_message.is_empty()),
                _ => ExportMetricsServiceResponse::decode(bytes)
                    .map_err(|_| "official metrics response invalid")?
                    .partial_success
                    .is_some_and(|v| v.rejected_data_points != 0 || !v.error_message.is_empty()),
            };
            if rejected {
                return Err("Collector returned partial success");
            }
        }
    }
    if !probe_auth {
        return Ok(());
    }
    let token = private(&run.join("access.token"))?;
    let runtime = loopback(&endpoints[2])?;
    let wrong = http
        .post(
            runtime
                .join(&format!("/sinks/{}/v1/logs", Uuid::new_v4()))
                .map_err(|_| "negative path invalid")?,
        )
        .bearer_auth(&token)
        .header("content-type", "application/x-protobuf")
        .body(Vec::new())
        .send()
        .await
        .map_err(|_| "wrong sink probe failed")?;
    if wrong.status().as_u16() != 404 {
        return Err("wrong sink not denied");
    }
    let api = O11yClient::new(runtime.as_str()).map_err(|_| "generated client setup failed")?;
    let error = api
        .get_sink(
            AuthHeader::new(format!("Bearer {token}")),
            SinkId(f.sink_id),
        )
        .await
        .err()
        .ok_or("producer accessed interactive API")?;
    let status = match error {
        CallError::Service(v) => v.status(),
        CallError::UnknownRemote(v) => v.status(),
        _ => return Err("interactive negative unavailable"),
    };
    if status != 401 {
        return Err("producer interactive API not401");
    }
    println!(
        "all3 HTTP/gRPC Collector exports fully acknowledged; wrong_sink=404 producer_interactive=401"
    );
    Ok(())
}
fn number_payload(value: Option<NumberValue>) -> (Option<i64>, Option<u64>) {
    match value {
        Some(NumberValue::AsInt(v)) => (Some(v), None),
        Some(NumberValue::AsDouble(v)) => (None, Some(v.to_bits())),
        None => (None, None),
    }
}
#[derive(Clone)]
struct Expected {
    proto: Vec<u8>,
    resource: Vec<u8>,
    scope: Vec<u8>,
    time: u64,
    name: Option<String>,
    int: Option<i64>,
    double: Option<u64>,
}
fn expected(run: &Path, phase: &str, transport: &str, index: usize) -> Result<Vec<Expected>> {
    let bytes = fs::read(run.join(format!("{phase}-{transport}-{}.pb", SIGNALS[index])))
        .map_err(|_| "expected payload missing")?;
    let mut out = Vec::new();
    match index {
        0 => {
            let msg = ExportLogsServiceRequest::decode(bytes.as_slice())
                .map_err(|_| "expected log invalid")?;
            for r in msg.resource_logs {
                for s in r.scope_logs {
                    for p in s.log_records {
                        out.push(Expected {
                            proto: p.encode_to_vec(),
                            resource: r
                                .resource
                                .as_ref()
                                .ok_or("expected resource missing")?
                                .encode_to_vec(),
                            scope: s
                                .scope
                                .as_ref()
                                .ok_or("expected scope missing")?
                                .encode_to_vec(),
                            time: p.time_unix_nano,
                            name: None,
                            int: None,
                            double: None,
                        });
                    }
                }
            }
        }
        1 => {
            let msg = ExportTraceServiceRequest::decode(bytes.as_slice())
                .map_err(|_| "expected trace invalid")?;
            for r in msg.resource_spans {
                for s in r.scope_spans {
                    for p in s.spans {
                        out.push(Expected {
                            proto: p.encode_to_vec(),
                            resource: r
                                .resource
                                .as_ref()
                                .ok_or("expected resource missing")?
                                .encode_to_vec(),
                            scope: s
                                .scope
                                .as_ref()
                                .ok_or("expected scope missing")?
                                .encode_to_vec(),
                            time: p.start_time_unix_nano,
                            name: Some(p.name),
                            int: None,
                            double: None,
                        });
                    }
                }
            }
        }
        _ => {
            let msg = ExportMetricsServiceRequest::decode(bytes.as_slice())
                .map_err(|_| "expected metrics invalid")?;
            for r in msg.resource_metrics {
                for s in r.scope_metrics {
                    for m in s.metrics {
                        let base = Expected {
                            proto: vec![],
                            resource: r
                                .resource
                                .as_ref()
                                .ok_or("expected resource missing")?
                                .encode_to_vec(),
                            scope: s
                                .scope
                                .as_ref()
                                .ok_or("expected scope missing")?
                                .encode_to_vec(),
                            time: 0,
                            name: Some(m.name),
                            int: None,
                            double: None,
                        };
                        macro_rules! add {
                            ($points:expr) => {
                                for p in $points {
                                    out.push(Expected {
                                        proto: p.encode_to_vec(),
                                        time: p.time_unix_nano,
                                        ..base.clone()
                                    });
                                }
                            };
                        }
                        match m.data.ok_or("expected metric family missing")? {
                            Data::Gauge(v) => {
                                for p in v.data_points {
                                    let (int, double) = number_payload(p.value);
                                    out.push(Expected {
                                        proto: p.encode_to_vec(),
                                        time: p.time_unix_nano,
                                        int,
                                        double,
                                        ..base.clone()
                                    });
                                }
                            }
                            Data::Sum(v) => {
                                for p in v.data_points {
                                    let (int, double) = number_payload(p.value);
                                    out.push(Expected {
                                        proto: p.encode_to_vec(),
                                        time: p.time_unix_nano,
                                        int,
                                        double,
                                        ..base.clone()
                                    });
                                }
                            }
                            Data::Histogram(v) => add!(v.data_points),
                            Data::ExponentialHistogram(v) => add!(v.data_points),
                            Data::Summary(v) => add!(v.data_points),
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}
fn column<'a, T: 'static>(b: &'a RecordBatch, name: &str) -> Result<&'a T> {
    b.column_by_name(name)
        .and_then(|a| a.as_any().downcast_ref())
        .ok_or("native oracle column missing/type invalid")
}
async fn verify(
    f: &Fixture,
    key: &str,
    run: &Path,
    phases: &[String],
    allow_duplicates: bool,
    catalog_copies: Option<usize>,
) -> Result<()> {
    let proof: Proof =
        serde_json::from_slice(&fs::read(run.join("proof.json")).map_err(|_| "proof missing")?)
            .map_err(|_| "proof invalid")?;
    if proof.run_id != f.run_id || proof.sink_id != f.sink_id {
        return Err("proof scope mismatch");
    }
    let c = client(f, key)?;
    let project = c
        .project(&f.resources.project_id)
        .map_err(|_| "reader Project invalid")?;
    let head = project
        .branch("main")
        .await
        .map_err(|_| "reader branch unavailable")?;
    let mut counts = [0usize; 3];
    let mut versions = Vec::new();
    for i in 0..3 {
        let table = head
            .table(PATHS[i])
            .await
            .map_err(|_| "reader target unavailable")?;
        if table.identity().resource_id != proof.tables[i] {
            return Err("retained stable target changed");
        }
        versions.push(table.identity().version_id);
        for phase in phases {
            for transport in ["http", "grpc"] {
                if phase == "catalog-loss" && transport == "grpc" {
                    continue;
                }
                let expected = expected(run, phase, transport, i)?;
                let mut wanted = BTreeMap::new();
                for p in &expected {
                    *wanted.entry(p.proto.clone()).or_insert(0usize) += 1;
                }
                let mut stream = table
                    .scan(ScanOptions {
                        filter: Some(
                            Expression::new(eq(
                                col("service_name"),
                                lit(marker(f, phase, transport)),
                            ))
                            .map_err(|_| "native predicate invalid")?,
                        ),
                        limit: Some(if f.kind == Kind::Mixed { 501 } else { 20 }),
                        batch_rows: Some(20),
                        ..Default::default()
                    })
                    .await
                    .map_err(|_| "native oracle scan unavailable")?
                    .into_stream();
                let mut seen = BTreeMap::new();
                while let Some(batch) = stream.next_batch().await {
                    let b = batch.map_err(|_| "native oracle batch unavailable")?;
                    let proto = column::<BinaryArray>(
                        &b,
                        ["log_record_proto", "span_proto", "point_proto"][i],
                    )?;
                    let resources = column::<BinaryArray>(&b, "resource_proto")?;
                    let scopes = column::<BinaryArray>(&b, "scope_proto")?;
                    let times = column::<UInt64Array>(
                        &b,
                        if i == 1 {
                            "start_time_unix_nano"
                        } else {
                            "time_unix_nano"
                        },
                    )?;
                    let revision = column::<UInt64Array>(&b, "sink_revision")?;
                    for row in 0..b.num_rows() {
                        if proto.is_null(row)
                            || resources.is_null(row)
                            || scopes.is_null(row)
                            || times.is_null(row)
                            || revision.is_null(row)
                        {
                            return Err("required native oracle cell null");
                        }
                        let p = expected
                            .iter()
                            .find(|p| p.proto == proto.value(row))
                            .ok_or("unexpected known protobuf payload")?;
                        if times.value(row) != p.time
                            || revision.value(row) != 1
                            || resources.value(row) != p.resource
                            || scopes.value(row) != p.scope
                        {
                            return Err("native time/revision/context mismatch");
                        }
                        if let Some(name) = &p.name
                            && column::<StringArray>(
                                &b,
                                if i == 1 { "name" } else { "metric_name" },
                            )?
                            .value(row)
                                != name
                        {
                            return Err("native name mismatch");
                        }
                        if i == 2 {
                            let ints = column::<Int64Array>(&b, "value_int")?;
                            let doubles = column::<Float64Array>(&b, "value_double")?;
                            if (!ints.is_null(row)).then(|| ints.value(row)) != p.int
                                || (!doubles.is_null(row)).then(|| doubles.value(row).to_bits())
                                    != p.double
                            {
                                return Err("native numeric bits/null mismatch");
                            }
                            let family = column::<Int32Array>(&b, "family")?;
                            if family.is_null(row) || !(0..=4).contains(&family.value(row)) {
                                return Err("native family invalid");
                            }
                        }
                        *seen.entry(proto.value(row).to_vec()).or_insert(0usize) += 1;
                        counts[i] += 1;
                    }
                }
                if phase == "catalog-loss" {
                    for count in wanted.values_mut() {
                        *count *= catalog_copies.ok_or("catalog oracle mode required")?;
                    }
                }
                let duplicates_allowed = allow_duplicates && phase == "ambiguous";
                if duplicates_allowed && transport == "http" {
                    for count in wanted.values_mut() {
                        *count *= 2;
                    }
                }
                if f.kind == Kind::Mixed
                    && wanted
                        .iter()
                        .any(|(key, count)| seen.get(key).copied().unwrap_or(0) < *count)
                {
                    return Err("publication pending");
                }
                if !payloads_match(&seen, &wanted, duplicates_allowed) {
                    return Err("missing/duplicate protobuf payload multiset mismatch");
                }
            }
        }
    }
    if counts.iter().sum::<usize>() >= 500 {
        return Err("fixture exceeded bounded total");
    }
    let evidence = serde_json::json!({"tables":proof.tables,"versions":versions,"phases":phases,"matched_rows":counts,"native_proto_context_equal":true,"installation_sdk_oracle_only":true,"human_oauth_qualified":false});
    fs::write(
        run.join("verification.json"),
        serde_json::to_vec_pretty(&evidence).map_err(|_| "evidence encoding failed")?,
    )
    .map_err(|_| "evidence write failed")?;
    println!("{evidence}");
    Ok(())
}
pub(super) async fn command(args: Vec<String>, kind: Kind) -> Result<()> {
    if args.len() < 4 {
        return Err(
            "usage: qualify_linux_runtime seed|payloads|send|verify|expired MANIFEST APP_JWK PRIVATE_RUN [phase/endpoints]",
        );
    }
    let mut f: Fixture =
        serde_json::from_slice(&fs::read(&args[1]).map_err(|_| "manifest unavailable")?)
            .map_err(|_| "manifest invalid")?;
    if f.version != 1
        || !f.provisioned
        || f.run_id.len() != 32
        || !f.resources.project_id.starts_with("o11y-fixture-")
    {
        return Err("explicit owned fixture required");
    }
    f.kind = kind;
    let origin = Url::parse(&f.origin).map_err(|_| "fixture origin invalid")?;
    if origin.scheme() != "https"
        || origin.origin().ascii_serialization() != f.origin
        || f.api_url != "https://api.spiraldb.dev"
        || f.auth_url != "https://auth.spiraldb.com"
    {
        return Err("fixture endpoints not canonical authorized stack");
    }
    let run = Path::new(&args[3]);
    let key = private(Path::new(&args[2]))?;
    match args[0].as_str() {
        "seed" if args.len() == 4 => seed(&f, &key, run).await,
        "payloads" if args.len() == 5 => payloads(&f, run, &args[4]),
        "send" if args.len() == 8 => {
            send(&f, run, &args[4], &args[5..], true, SendTarget::Collector).await
        }
        "enqueue" if kind == Kind::Mixed && args.len() == 8 => {
            send(&f, run, &args[4], &args[5..], false, SendTarget::Collector).await
        }
        "direct" if kind == Kind::Mixed && args.len() == 8 => {
            send(&f, run, &args[4], &args[5..], true, SendTarget::Runtime).await
        }
        "direct-http" if kind == Kind::Mixed && args.len() == 8 => {
            send(&f, run, &args[4], &args[5..], true, SendTarget::RuntimeHttp).await
        }
        "verify-catalog-once" | "verify-catalog-twice"
            if kind == Kind::Mixed && args.len() == 4 =>
        {
            let copies = if args[0] == "verify-catalog-once" {
                1
            } else {
                2
            };
            verify(
                &f,
                &key,
                run,
                &["initial".into(), "catalog-loss".into()],
                false,
                Some(copies),
            )
            .await
        }
        "verify" if (5..=6).contains(&args.len()) => {
            verify(&f, &key, run, &args[4..], false, None).await
        }
        "verify-mixed" if kind == Kind::Mixed && (5..=9).contains(&args.len()) => {
            verify(&f, &key, run, &args[4..], true, None).await
        }
        "monitor" if kind == Kind::Mixed && args.len() == 4 => monitor(&f, &key, run).await,
        "original" | "expired" if args.len() == 5 => {
            let token = private(&run.join("original.token"))?;
            let url = loopback(&args[4])?
                .join(&format!("/sinks/{}/v1/logs", f.sink_id))
                .map_err(|_| "expired path invalid")?;
            let r = reqwest::Client::new()
                .post(url)
                .bearer_auth(token)
                .header("content-type", "application/x-protobuf")
                .body(Vec::new())
                .send()
                .await
                .map_err(|_| "expired probe unavailable")?;
            let expected = if args[0] == "original" { 200 } else { 401 };
            if r.status().as_u16() != expected {
                return Err("original credential admission/expiry mismatch");
            }
            println!("original producer credential probe matched expected status={expected}");
            Ok(())
        }
        _ => Err("invalid qualification phase/arguments"),
    }
}
fn payloads_match(
    seen: &BTreeMap<Vec<u8>, usize>,
    wanted: &BTreeMap<Vec<u8>, usize>,
    allow_duplicates: bool,
) -> bool {
    if allow_duplicates {
        seen.len() == wanted.len()
            && wanted
                .iter()
                .all(|(key, count)| seen.get(key).is_some_and(|actual| actual >= count))
    } else {
        seen == wanted
    }
}
async fn monitor(f: &Fixture, key: &str, run: &Path) -> Result<()> {
    let proof: Proof =
        serde_json::from_slice(&fs::read(run.join("proof.json")).map_err(|_| "proof missing")?)
            .map_err(|_| "proof invalid")?;
    if proof.sink_id != f.sink_id || proof.run_id != f.run_id {
        return Err("monitor scope mismatch");
    }
    let client = client(f, key)?;
    let project = client
        .project(&f.resources.project_id)
        .map_err(|_| "monitor Project invalid")?;
    let prefix = format!("mixed-{}-{}-", f.run_id, f.sink_id);
    let until = std::time::Instant::now() + Duration::from_secs(240);
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(run.join("read-observations.jsonl"))
        .map_err(|_| "monitor file exists")?;
    while !run.join("monitor.stop").exists() && std::time::Instant::now() < until {
        let started = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "monitor clock invalid")?
            .as_nanos();
        let head = project
            .branch("main")
            .await
            .map_err(|_| "monitor branch unavailable")?;
        let mut counts = Vec::new();
        let mut versions = Vec::new();
        for (i, path) in PATHS.iter().enumerate() {
            let table = head
                .table(path)
                .await
                .map_err(|_| "monitor target unavailable")?;
            if table.identity().resource_id != proof.tables[i] {
                return Err("monitor stable target changed");
            }
            versions.push(table.identity().version_id);
            let mut stream = table
                .scan(ScanOptions {
                    columns: Some(vec!["sink_id".into(), "service_name".into()]),
                    limit: Some(501),
                    batch_rows: Some(128),
                    ..Default::default()
                })
                .await
                .map_err(|_| "monitor scan unavailable")?
                .into_stream();
            let mut rows = 0;
            while let Some(batch) = stream.next_batch().await {
                let b = batch.map_err(|_| "monitor batch unavailable")?;
                let sinks = column::<StringArray>(&b, "sink_id")?;
                let services = column::<StringArray>(&b, "service_name")?;
                for row in 0..b.num_rows() {
                    if sinks.is_null(row)
                        || services.is_null(row)
                        || sinks.value(row) != f.sink_id.to_string()
                        || !services.value(row).starts_with(&prefix)
                    {
                        return Err("monitor foreign sink/service observation");
                    }
                }
                rows += b.num_rows();
                if rows > 500 {
                    return Err("monitor fixture budget exceeded");
                }
            }
            counts.push(rows);
        }
        let completed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "monitor clock invalid")?
            .as_nanos();
        writeln!(file,"{}",serde_json::json!({"started_unix_nanos":started.to_string(),"completed_unix_nanos":completed.to_string(),"tables":proof.tables,"versions":versions,"rows":counts})).map_err(|_|"monitor evidence write failed")?;
        file.flush().map_err(|_| "monitor evidence flush failed")?;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicates_never_mask_missing_payloads() {
        let wanted = BTreeMap::from([(vec![1], 1), (vec![2], 1)]);
        assert!(!payloads_match(
            &BTreeMap::from([(vec![1], 2)]),
            &wanted,
            true
        ));
        assert!(payloads_match(
            &BTreeMap::from([(vec![1], 2), (vec![2], 1)]),
            &wanted,
            true
        ));
        assert!(!payloads_match(
            &BTreeMap::from([(vec![1], 2), (vec![2], 1)]),
            &wanted,
            false
        ));
    }
    #[test]
    fn official_stale_fixture_keeps_present_raw_numeric_bits() {
        let directory = env::temp_dir().join(format!("o11y-linux-oracle-{}", Uuid::new_v4()));
        fs::create_dir(&directory).unwrap();
        fs::write(
            directory.join("initial-http-metrics.pb"),
            include_bytes!("../../../../fixtures/otel/metrics.pb"),
        )
        .unwrap();
        let rows = expected(&directory, "initial", "http", 2).unwrap();
        fs::remove_dir_all(directory).unwrap();
        assert_eq!(rows.len(), 8);
        assert_eq!(rows[0].double, Some(f64::NEG_INFINITY.to_bits()));
        assert_eq!(rows[1].int, Some(9_007_199_254_740_993));
        assert_eq!(number_payload(None), (None, None));
    }
}
