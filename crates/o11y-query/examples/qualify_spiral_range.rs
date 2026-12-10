//! Opt-in execution mechanics proof with renewable installation credentials in an OWNED fixture.
//! This deliberately does not qualify delegated-human HTTP authorization or browser OAuth.
use arrow_array::RecordBatch;
use o11y_model::{
    ClientId, ContractVersion, InstallationScope, OrgId, ProcessingRevision, Signal,
    SignalDestination, SinkId, SinkReference, SinkRevision, SinkSnapshot, TableId, VersionId,
};
use o11y_query::{
    ENGINE, MAPPING, MetricFamily, PROTOCOL_VERSION, QueryError, QueryHost, QuerySource,
    RangeQuery, RangeResult,
};
use o11y_storage::{
    MetricsInputBinding, MetricsInputError, MetricsInputLimits, MetricsInputRequest,
    PinnedMetricsSource, SpiralMetricsWriter, metrics_schema,
};
use o11y_telemetry::{
    Metrics,
    otlp::{
        collector::metrics::v1::ExportMetricsServiceRequest,
        metrics::v1::{
            Gauge, Histogram, HistogramDataPoint, Metric, NumberDataPoint, ResourceMetrics,
            ScopeMetrics, Sum, Summary, SummaryDataPoint, metric::Data, number_data_point::Value,
        },
    },
};
use prost::Message;
use reqwest::Url;
use serde::Deserialize;
use spiral::auth::TokenEndpoint;
use spiral::{
    Client, Error as SdkError, Project,
    api::apps::objects::InstallationStatus,
    auth::{CredentialChain, PrivateKeyCredentials, PrivateKeyJwtProvider, TokenSource},
    http::default_http_client,
};
use std::{
    env, fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use uuid::Uuid;

const PATH: &str = "range_qualification";
const T: i64 = 1_700_000_000_001;
const SCHEMA: u128 = 0xad721eff_bf34_4ae2_9c0b_1d073219a0e9;
const PROCESSOR: u128 = 0x9f20d645_588c_4fd7_81f9_d63a7cba2795;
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
fn client(f: &Fixture, key: &str, scandal: &str) -> Result<Client, &'static str> {
    let auth: Url = f.auth_url.parse().map_err(|_| "invalid auth endpoint")?;
    let provider = PrivateKeyJwtProvider::new(
        default_http_client().map_err(|_| "HTTP setup failed")?,
        TokenEndpoint::discovered(&auth),
    )
    .with_credentials(
        PrivateKeyCredentials::from_jwk(f.resources.application_id.clone(), key)
            .map_err(|_| "invalid app key")?,
    );
    let source: TokenSource = CredentialChain::new(vec![provider.into()]).into();
    Client::builder()
        .api_url(&f.api_url)
        .auth_url(&f.auth_url)
        .scandal_url(scandal)
        .trusted_issuer(&f.resources.installation_id, source)
        .build()
        .map_err(|_| "installation client failed")
}
fn nanos(ms: i64) -> u64 {
    u64::try_from(ms).expect("fixed nonnegative fixture time") * 1_000_000
}
fn point(offset: i64, value: f64) -> NumberDataPoint {
    NumberDataPoint {
        time_unix_nano: nanos(T + offset),
        value: Some(Value::AsDouble(value)),
        ..Default::default()
    }
}
fn payload() -> Result<Metrics, &'static str> {
    let mut stale = point(30_000, 0.0);
    stale.flags = 1;
    stale.value = None;
    let gauge = Metric {
        name: "temperature".into(),
        unit: "Cel".into(),
        data: Some(Data::Gauge(Gauge {
            data_points: vec![
                point(0, 2.0),
                point(10_000, 4.0),
                point(20_000, 8.0),
                stale,
                point(10_000, 4.0),
            ],
        })),
        ..Default::default()
    };
    let counter = Metric {
        name: "requests".into(),
        unit: "1".into(),
        data: Some(Data::Sum(Sum {
            aggregation_temporality: 2,
            is_monotonic: true,
            data_points: [(0, 10.0), (10_000, 20.0), (20_000, 5.0), (30_000, 15.0)]
                .into_iter()
                .map(|(time, value)| NumberDataPoint {
                    start_time_unix_nano: nanos(if time >= 20_000 {
                        T + 15_000
                    } else {
                        T - 10_000
                    }),
                    ..point(time, value)
                })
                .collect(),
        })),
        ..Default::default()
    };
    let histogram = Metric {
        name: "latency".into(),
        unit: "s".into(),
        data: Some(Data::Histogram(Histogram {
            aggregation_temporality: 2,
            data_points: (1..=3)
                .map(|n| HistogramDataPoint {
                    start_time_unix_nano: nanos(T - 10_000),
                    time_unix_nano: nanos(T + (n - 1) * 10_000),
                    count: (n * 2) as u64,
                    sum: Some(n as f64 * 1.5),
                    bucket_counts: vec![n as u64, n as u64],
                    explicit_bounds: vec![1.0],
                    ..Default::default()
                })
                .collect(),
        })),
        ..Default::default()
    };
    let unsupported = Metric {
        name: "legacy".into(),
        data: Some(Data::Summary(Summary {
            data_points: vec![SummaryDataPoint {
                time_unix_nano: nanos(T),
                count: 1,
                sum: 1.0,
                ..Default::default()
            }],
        })),
        ..Default::default()
    };
    let conflict = Metric {
        name: "conflict".into(),
        data: Some(Data::Gauge(Gauge {
            data_points: vec![point(0, 1.0), point(0, 2.0)],
        })),
        ..Default::default()
    };
    Metrics::decode(
        ExportMetricsServiceRequest {
            resource_metrics: vec![ResourceMetrics {
                scope_metrics: vec![ScopeMetrics {
                    metrics: vec![gauge, counter, histogram, unsupported, conflict],
                    ..Default::default()
                }],
                ..Default::default()
            }],
        }
        .encode_to_vec(),
    )
    .map_err(|_| "fixture protobuf invalid")
}
fn source(snapshot: &SinkSnapshot, table: &TableId) -> QuerySource {
    QuerySource {
        branch: "main".into(),
        path: PATH.into(),
        binding: MetricsInputBinding {
            installation: snapshot.installation.clone(),
            sink_id: snapshot.reference.id.clone(),
            table_id: table.clone(),
        },
        snapshot: snapshot.clone(),
    }
}
fn range(name: &str, query: &str, start: i64, end: i64) -> RangeQuery {
    RangeQuery {
        raw_metric_name: name.into(),
        service_name: None,
        query: query.into(),
        start_ms: start,
        end_ms: end,
        step_ms: 10_000,
        deadline: Instant::now() + Duration::from_secs(20),
    }
}
fn provenance(
    result: &RangeResult,
    table: &TableId,
    version: &VersionId,
) -> Result<(), &'static str> {
    if &result.table_id != table
        || &result.version_id != version
        || result.engine != ENGINE
        || result.mapping != MAPPING
        || result.protocol_version != PROTOCOL_VERSION
        || !result.warnings.is_empty()
        || !result.infos.is_empty()
    {
        return Err("range provenance/annotations mismatch");
    }
    Ok(())
}
fn values(result: &RangeResult, expected: &[(i64, f64)]) -> Result<(), &'static str> {
    if result.matrix.len() != 1 || result.matrix[0].values.len() != expected.len() {
        return Err("matrix shape mismatch");
    }
    for (actual, (time, value)) in result.matrix[0].values.iter().zip(expected) {
        if actual.timestamp_ms != *time
            || actual
                .value
                .parse::<f64>()
                .map_err(|_| "nonfinite unexpected result")?
                .to_bits()
                != value.to_bits()
        {
            return Err("independent fixture value/time mismatch");
        }
    }
    Ok(())
}
async fn evaluate(
    host: &QueryHost,
    project: &Project,
    snapshot: &SinkSnapshot,
    table: &TableId,
    version: &VersionId,
    request: RangeQuery,
    expected: &[(i64, f64)],
) -> Result<(), &'static str> {
    let result = host
        .execute_range(project.clone(), source(snapshot, table), request)
        .await
        .map_err(|_| "real source range evaluation failed")?;
    provenance(&result, table, version)?;
    values(&result, expected)
}
async fn qualify() -> Result<(), &'static str> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let verify_only = args.len() == 5 && args[4] == "--verify-only";
    if args.len() != 4 && !verify_only {
        return Err(
            "usage: qualify_spiral_range OWNED_MANIFEST PRIVATE_APP_JWK ABSOLUTE_WORKER REMOTE_SCANDAL_URL [--verify-only]",
        );
    }
    let fixture: Fixture =
        serde_json::from_slice(&fs::read(&args[0]).map_err(|_| "manifest unavailable")?)
            .map_err(|_| "invalid manifest")?;
    if fixture.version != 1
        || !fixture.provisioned
        || !fixture.resources.project_id.starts_with("o11y-fixture-")
        || fixture.run_id.len() != 32
    {
        return Err("not an explicit owned fixture");
    }
    let key = fs::read_to_string(&args[1]).map_err(|_| "private key unavailable")?;
    let writer_client = client(&fixture, &key, &args[3])?;
    let installation = writer_client
        .installations()
        .current()
        .get()
        .await
        .map_err(|_| "live installation unavailable")?
        .installation;
    if installation.id != fixture.resources.installation_id
        || installation.application_id != fixture.resources.application_id
        || installation.organization_id != fixture.organization_id
        || installation.status != InstallationStatus::Active
    {
        return Err("installation scope mismatch");
    }
    let project = writer_client
        .project(&fixture.resources.project_id)
        .map_err(|_| "invalid Project")?;
    let metadata = project
        .get()
        .await
        .map_err(|_| "fixture Project metadata unavailable")?;
    let expected_description = format!("o11y-fixture-{}", fixture.run_id);
    if metadata.organization_id != fixture.organization_id
        || metadata.id != fixture.resources.project_id
        || metadata.description.as_deref() != Some(expected_description.as_str())
    {
        return Err("fixture Project ownership mismatch");
    }
    let head = project
        .branch("main")
        .await
        .map_err(|_| "branch unavailable")?;
    let table = if verify_only {
        let evidence: serde_json::Value = serde_json::from_slice(
            &fs::read(
                Path::new(&args[0])
                    .parent()
                    .ok_or("manifest parent missing")?
                    .join("range-qualification.json"),
            )
            .map_err(|_| "previous proof unavailable")?,
        )
        .map_err(|_| "invalid previous proof")?;
        let table = head
            .table(PATH)
            .await
            .map_err(|_| "recorded Table unavailable")?;
        if evidence["project_id"] != fixture.resources.project_id
            || evidence["table_id"] != table.identity().resource_id.to_string()
            || evidence["version_id"] != table.identity().version_id.to_string()
        {
            return Err("recorded source identity/version changed");
        }
        table
    } else {
        match head.table(PATH).await {
            Err(SdkError::NotFound(_)) => {}
            _ => return Err("refusing existing or unverified binding"),
        }
        let table = project
            .write_table(RecordBatch::new_empty(metrics_schema()))
            .await
            .map_err(|_| "empty Table write failed")?;
        let mut commit = head.commit();
        commit
            .create_table(PATH, &table)
            .map_err(|_| "binding staging failed")?;
        commit
            .publish()
            .await
            .map_err(|_| "binding publication failed or ambiguous")?;
        table
    };
    let table_id = TableId(table.identity().resource_id);
    let snapshot = SinkSnapshot {
        version: ContractVersion::V1,
        reference: SinkReference {
            id: SinkId(fixture.sink_id),
            revision: SinkRevision(1.into()),
        },
        installation: InstallationScope {
            organization_id: OrgId::from(fixture.organization_id.clone()),
            installation_id: ClientId::from(fixture.resources.installation_id.clone()),
        },
        destinations: vec![SignalDestination {
            signal: Signal::Metrics,
            table_id: table_id.clone(),
            processing: ProcessingRevision {
                schema: Uuid::from_u128(SCHEMA),
                processor: Uuid::from_u128(PROCESSOR),
            },
        }],
        allowed_producer_ids: vec![],
    };
    if !verify_only {
        SpiralMetricsWriter::new(
            project,
            "main".into(),
            PATH.into(),
            snapshot.installation.clone(),
            table_id.clone(),
        )
        .map_err(|_| "invalid writer")?
        .publish(&snapshot, &payload()?)
        .await
        .map_err(|_| "bounded fixture publication failed or ambiguous")?;
    }
    let reader = client(&fixture, &key, &args[3])?;
    let project = reader
        .project(&fixture.resources.project_id)
        .map_err(|_| "reader Project invalid")?;
    let table = project
        .branch("main")
        .await
        .map_err(|_| "reader branch failed")?
        .table(PATH)
        .await
        .map_err(|_| "reader Table failed")?;
    if table.identity().resource_id != table_id.0 {
        return Err("independent Table identity mismatch");
    }
    let version = VersionId(table.identity().version_id);
    let host = QueryHost::new(PathBuf::from(&args[2])).map_err(|_| "invalid explicit worker")?;
    let description = host
        .describe(
            project.clone(),
            source(&snapshot, &table_id),
            "temperature".into(),
            Instant::now() + Duration::from_secs(20),
        )
        .await
        .map_err(|_| "real source describe failed")?;
    if description.table_id != table_id
        || description.version_id != version
        || description.protocol_version != PROTOCOL_VERSION
        || description.engine != ENGINE
        || description.mapping != MAPPING
        || description.descriptor.family != MetricFamily::Gauge
        || description.descriptor.aliases != ["temperature_celsius"]
    {
        return Err("official gauge definition mismatch");
    }
    evaluate(
        &host,
        &project,
        &snapshot,
        &table_id,
        &version,
        range("temperature", "temperature_celsius * 2", T, T + 30_000),
        &[(T, 4.0), (T + 10_000, 8.0), (T + 20_000, 16.0)],
    )
    .await?;
    evaluate(
        &host,
        &project,
        &snapshot,
        &table_id,
        &version,
        range("requests", "requests_total", T, T + 30_000),
        &[
            (T, 10.0),
            (T + 10_000, 20.0),
            (T + 20_000, 5.0),
            (T + 30_000, 15.0),
        ],
    )
    .await?;
    evaluate(
        &host,
        &project,
        &snapshot,
        &table_id,
        &version,
        range(
            "requests",
            "resets(requests_total[31s])",
            T + 30_000,
            T + 30_000,
        ),
        &[(T + 30_000, 1.0)],
    )
    .await?;
    evaluate(
        &host,
        &project,
        &snapshot,
        &table_id,
        &version,
        range("latency", "latency_seconds_count", T, T + 20_000),
        &[(T, 2.0), (T + 10_000, 4.0), (T + 20_000, 6.0)],
    )
    .await?;
    evaluate(
        &host,
        &project,
        &snapshot,
        &table_id,
        &version,
        range(
            "latency",
            "histogram_quantile(0.5, latency_seconds_bucket)",
            T,
            T + 20_000,
        ),
        &[(T, 1.0), (T + 10_000, 1.0), (T + 20_000, 1.0)],
    )
    .await?;
    let empty = host
        .execute_range(
            project.clone(),
            source(&snapshot, &table_id),
            range(
                "temperature",
                "temperature_celsius",
                T + 86_400_000,
                T + 86_400_000,
            ),
        )
        .await
        .map_err(|_| "empty known descriptor failed")?;
    provenance(&empty, &table_id, &version)?;
    if !empty.matrix.is_empty() {
        return Err("empty range invented samples");
    }
    for (name, query) in [("legacy", "legacy"), ("conflict", "conflict")] {
        let failure = host
            .execute_range(
                project.clone(),
                source(&snapshot, &table_id),
                range(name, query, T, T),
            )
            .await
            .err();
        // The historical core classified conflicting raw observations as Corrupt; the
        // reviewed policy classifies them as Unsupported. Both must refuse evaluation.
        let refused = if name == "conflict" {
            matches!(failure, Some(QueryError::Corrupt | QueryError::Unsupported))
        } else {
            failure == Some(QueryError::Unsupported)
        };
        if !refused {
            return Err("unsupported/conflict refusal mismatch");
        }
    }
    let pinned = PinnedMetricsSource::open(
        project,
        "main",
        PATH,
        source(&snapshot, &table_id).binding,
        &snapshot,
        Instant::now() + Duration::from_secs(20),
    )
    .await
    .map_err(|_| "budget source failed")?;
    if !matches!(
        pinned
            .read(
                MetricsInputRequest::from_milliseconds(
                    "temperature".into(),
                    T,
                    T + 30_000,
                    Instant::now() + Duration::from_secs(20)
                )
                .map_err(|_| "budget request invalid")?,
                MetricsInputLimits {
                    max_points: 1,
                    ..Default::default()
                }
            )
            .await,
        Err(MetricsInputError::BudgetExceeded)
    ) {
        return Err("complete reader budget did not fail closed");
    }
    let evidence = serde_json::json!({"project_id":fixture.resources.project_id,"table_id":table_id.0,"version_id":version.0,"path":PATH,"point_count":15,"protocol_version":PROTOCOL_VERSION,"engine":ENGINE,"mapping":MAPPING,"describe":true,"gauge_stale_duplicates":true,"counter_reset":true,"histogram_quantile":true,"empty_known_descriptor":true,"unsupported_and_conflict":true,"reader_budget":true,"authority":"renewable installation mechanics only; no delegated-human HTTP/OAuth proof"});
    fs::write(
        Path::new(&args[0])
            .parent()
            .ok_or("manifest parent missing")?
            .join("range-qualification.json"),
        serde_json::to_vec_pretty(&evidence).map_err(|_| "evidence encoding failed")?,
    )
    .map_err(|_| "evidence write failed")?;
    println!("{}", evidence);
    Ok(())
}
#[tokio::main]
async fn main() {
    if let Err(error) = qualify().await {
        eprintln!("qualification failed: {error}");
        std::process::exit(1);
    }
}
