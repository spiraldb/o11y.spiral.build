//! Opt-in native selection/core execution proof; installation mechanics, not human OAuth/API auth.
mod support;
use arrow_array::{Array, Int64Array, StringArray, UInt64Array};
use o11y_model::VersionId;
use o11y_query::{
    ENGINE, MAPPING, MetricQuerySelection, PROTOCOL_VERSION, QueryError, QueryHost, RangeQuery,
};
use o11y_storage::{
    DiscoverMetricsRequest, MetricDiscoveryLimit, MetricFamily, MetricsInputError,
    MetricsInputLimits, MetricsInputRequest, PinnedMetricsSource, SpiralMetricsDiscovery,
    SpiralMetricsWriter,
};
use o11y_telemetry::{
    Metrics,
    otlp::{
        collector::metrics::v1::ExportMetricsServiceRequest,
        common::v1::{AnyValue, KeyValue, any_value::Value as AttributeValue},
        metrics::v1::{
            Gauge, Metric, NumberDataPoint, ResourceMetrics, ScopeMetrics, metric::Data,
            number_data_point::Value,
        },
        resource::v1::Resource,
    },
};
use prost::Message;
use spiral::{ScanOptions, Table};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
};
use support::{Fixture, Result, create_table, deadline, source};

const PATH: &str = "native_selection";
const SERVICE: &str = "checkout_%\\";
const PREFIX: &str = "r%_\\雪";
const T: u64 = 1_700_000_000_001;
const TOTAL: usize = 143;
fn point(offset: i64, value: i64) -> NumberDataPoint {
    NumberDataPoint {
        time_unix_nano: (T.checked_add_signed(offset).unwrap()) * 1_000_000,
        value: Some(Value::AsInt(value)),
        ..Default::default()
    }
}
fn gauge(name: &str, points: Vec<NumberDataPoint>) -> Metric {
    Metric {
        name: name.into(),
        unit: if name == "temperature" { "Cel" } else { "1" }.into(),
        data: Some(Data::Gauge(Gauge {
            data_points: points,
        })),
        ..Default::default()
    }
}
fn resource(service: Option<&str>, metrics: Vec<Metric>) -> ResourceMetrics {
    ResourceMetrics {
        resource: service.map(|s| Resource {
            attributes: vec![KeyValue {
                key: "service.name".into(),
                value: Some(AnyValue {
                    value: Some(AttributeValue::StringValue(s.into())),
                }),
                ..Default::default()
            }],
            ..Default::default()
        }),
        scope_metrics: vec![ScopeMetrics {
            metrics,
            ..Default::default()
        }],
        ..Default::default()
    }
}
fn noise() -> Vec<ResourceMetrics> {
    vec![resource(
        Some("checkout_AA\\"),
        vec![
            gauge(
                "temperature",
                (1..=128).map(|i| point(i * 1000, 999)).collect(),
            ),
            gauge(&format!("{PREFIX}noise"), vec![point(0, 999)]),
        ],
    )]
}
fn targets() -> Vec<ResourceMetrics> {
    vec![
        resource(
            Some(SERVICE),
            vec![
                gauge(
                    "temperature",
                    vec![point(0, 7), point(10_000, 9), point(0, 7)],
                ),
                gauge(
                    &format!("{PREFIX}alpha"),
                    vec![point(1000, 1), point(2000, 1), point(1000, 1)],
                ),
                gauge(&format!("{PREFIX}beta"), vec![point(0, 2)]),
                gauge("rXX_\\雪fake", vec![point(0, 3)]),
                gauge("r%X\\雪fake", vec![point(0, 4)]),
                gauge("r%_雪fake", vec![point(0, 5)]),
                gauge(&format!("{PREFIX}before"), vec![point(-1, 6)]),
                gauge(&format!("{PREFIX}end"), vec![point(20_000, 6)]),
            ],
        ),
        resource(
            None,
            vec![
                gauge("temperature", vec![point(0, 555)]),
                gauge(&format!("{PREFIX}null"), vec![point(0, 555)]),
            ],
        ),
    ]
}
fn export(resources: Vec<ResourceMetrics>) -> Result<Metrics> {
    Metrics::decode(
        ExportMetricsServiceRequest {
            resource_metrics: resources,
        }
        .encode_to_vec(),
    )
    .map_err(|_| "fixture encoding failed")
}
fn discover_request(max_rows: usize) -> DiscoverMetricsRequest {
    DiscoverMetricsRequest {
        start_time_unix_nanos: T * 1_000_000,
        end_time_unix_nanos: (T + 20_000) * 1_000_000,
        service_name: Some(SERVICE.into()),
        name_prefix: Some(PREFIX.into()),
        max_definitions: 200,
        max_rows,
        max_response_bytes: 1024 * 1024,
        deadline: deadline(),
    }
}
fn input_request(service: Option<&str>, empty: bool) -> MetricsInputRequest {
    MetricsInputRequest {
        metric_name: "temperature".into(),
        service_name: service.map(str::to_owned),
        start_time_unix_nanos: if empty { 0 } else { T * 1_000_000 },
        end_time_unix_nanos: if empty { 0 } else { (T + 10_001) * 1_000_000 },
        deadline: deadline(),
    }
}
async fn oracle(table: &Table) -> Result<()> {
    let mut actual = BTreeMap::new();
    let mut stream = table
        .scan(ScanOptions {
            columns: Some(
                ["metric_name", "service_name", "time_unix_nano", "value_int"]
                    .iter()
                    .map(|v| v.to_string())
                    .collect(),
            ),
            limit: Some(501),
            batch_rows: Some(128),
            ..Default::default()
        })
        .await
        .map_err(|_| "oracle scan failed")?
        .into_stream();
    let mut count = 0;
    while let Some(batch) = stream.next_batch().await {
        let batch = batch.map_err(|_| "oracle batch failed")?;
        let name = batch
            .column_by_name("metric_name")
            .and_then(|c| c.as_any().downcast_ref::<StringArray>())
            .ok_or("oracle name type")?;
        let service = batch
            .column_by_name("service_name")
            .and_then(|c| c.as_any().downcast_ref::<StringArray>())
            .ok_or("oracle service type")?;
        let time = batch
            .column_by_name("time_unix_nano")
            .and_then(|c| c.as_any().downcast_ref::<UInt64Array>())
            .ok_or("oracle time type")?;
        let value = batch
            .column_by_name("value_int")
            .and_then(|c| c.as_any().downcast_ref::<Int64Array>())
            .ok_or("oracle value type")?;
        for row in 0..batch.num_rows() {
            if name.is_null(row) || time.is_null(row) || value.is_null(row) {
                return Err("oracle required native null");
            }
            *actual
                .entry((
                    name.value(row).to_owned(),
                    (!service.is_null(row)).then(|| service.value(row).to_owned()),
                    time.value(row),
                    value.value(row),
                ))
                .or_insert(0usize) += 1;
            count += 1;
            if count > 500 {
                return Err("oracle row bound exceeded");
            }
        }
    }
    let mut expected = BTreeMap::new();
    for resource in noise().into_iter().chain(targets()) {
        let service = resource
            .resource
            .and_then(|r| r.attributes.into_iter().find(|a| a.key == "service.name"))
            .and_then(|a| a.value)
            .and_then(|v| match v.value {
                Some(AttributeValue::StringValue(v)) => Some(v),
                _ => None,
            });
        for scope in resource.scope_metrics {
            for metric in scope.metrics {
                if let Some(Data::Gauge(g)) = metric.data {
                    for p in g.data_points {
                        let Some(Value::AsInt(value)) = p.value else {
                            return Err("oracle fixture shape");
                        };
                        *expected
                            .entry((
                                metric.name.clone(),
                                service.clone(),
                                p.time_unix_nano,
                                value,
                            ))
                            .or_insert(0usize) += 1;
                    }
                }
            }
        }
    }
    if actual != expected || count != TOTAL {
        return Err("independent native multiset oracle mismatch");
    }
    Ok(())
}
async fn qualify() -> Result<()> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.len() != 4 {
        return Err(
            "usage: qualify_native_selection OWNED_MANIFEST PRIVATE_APP_JWK ABSOLUTE_WORKER SCANDAL_URL",
        );
    }
    let manifest = Path::new(&args[0]);
    let fixture = Fixture::load(manifest)?;
    let key = fs::read_to_string(&args[1]).map_err(|_| "private app key unavailable")?;
    let writer_client = fixture.client(&key, &args[3])?;
    let project = fixture.owned_project(&writer_client).await?;
    let table_id = create_table(&project, PATH).await?;
    let snapshot = fixture.snapshot(&table_id);
    let writer = SpiralMetricsWriter::new(
        project,
        "main".into(),
        PATH.into(),
        snapshot.installation.clone(),
        table_id.clone(),
    )
    .map_err(|_| "writer setup failed")?;
    writer
        .publish(&snapshot, &export(noise())?)
        .await
        .map_err(|_| "noise publication failed or ambiguous")?;
    writer
        .publish(&snapshot, &export(targets())?)
        .await
        .map_err(|_| "target publication failed or ambiguous")?;
    let reader_client = fixture.client(&key, &args[3])?;
    let project = fixture.owned_project(&reader_client).await?;
    let table = project
        .branch("main")
        .await
        .map_err(|_| "oracle branch failed")?
        .table(PATH)
        .await
        .map_err(|_| "oracle Table failed")?;
    if table.identity().resource_id != table_id.0 {
        return Err("stable Table mismatch");
    }
    let version = VersionId(table.identity().version_id);
    oracle(&table).await?;
    let discovery = SpiralMetricsDiscovery::new(
        project.clone(),
        "main".into(),
        PATH.into(),
        snapshot.installation.clone(),
        table_id.clone(),
    )
    .map_err(|_| "discovery setup failed")?;
    let definitions = discovery
        .discover(&snapshot, discover_request(8))
        .await
        .map_err(|_| "native discovery failed")?;
    let names = definitions
        .definitions
        .iter()
        .map(|d| d.name.clone())
        .collect::<Vec<_>>();
    if definitions.table_id != table_id
        || definitions.version_id != version
        || definitions.inspected_rows != 4
        || definitions.truncation.is_some()
        || names != [format!("{PREFIX}alpha"), format!("{PREFIX}beta")]
        || definitions.definitions.iter().any(|d| {
            d.unit != "1"
                || d.family != MetricFamily::Gauge
                || d.aggregation_temporality.is_some()
                || d.is_monotonic.is_some()
        })
    {
        return Err("literal native discovery result/provenance mismatch");
    }
    let limited = discovery
        .discover(&snapshot, discover_request(1))
        .await
        .map_err(|_| "lower row discovery failed")?;
    if limited.truncation != Some(MetricDiscoveryLimit::Rows)
        || limited.inspected_rows != 1
        || limited.version_id != version
    {
        return Err("explicit row truncation mismatch");
    }
    let pinned = PinnedMetricsSource::open(
        project.clone(),
        "main",
        PATH,
        source(&snapshot, &table_id, PATH).binding,
        &snapshot,
        deadline(),
    )
    .await
    .map_err(|_| "complete source pin failed")?;
    let limits = MetricsInputLimits {
        max_points: 3,
        max_metadata_rows: 3,
        ..Default::default()
    };
    let input = pinned
        .read(input_request(Some(SERVICE), false), limits)
        .await
        .map_err(|_| "service filtered complete input failed")?;
    if input.table_id != table_id || input.version_id != version || input.point_count != 3 {
        return Err("complete target count/provenance mismatch");
    }
    if !matches!(
        pinned.read(input_request(None, false), limits).await,
        Err(MetricsInputError::BudgetExceeded)
    ) {
        return Err("unfiltered complete input did not exceed low budget");
    }
    let empty = pinned
        .read(input_request(Some("does-not-exist"), true), limits)
        .await
        .map_err(|_| "empty service metadata failed")?;
    if empty.point_count != 0
        || empty.metadata_rows != 0
        || !empty.request.resource_metrics.is_empty()
    {
        return Err("empty service leaked descriptor/context");
    }
    let host = QueryHost::new(PathBuf::from(&args[2])).map_err(|_| "invalid explicit worker")?;
    let definition = host
        .describe_selection(
            project.clone(),
            source(&snapshot, &table_id, PATH),
            MetricQuerySelection {
                raw_metric_name: "temperature".into(),
                service_name: Some(SERVICE.into()),
            },
            deadline(),
        )
        .await
        .map_err(|_| "service selected host describe failed")?;
    if definition.table_id != table_id
        || definition.version_id != version
        || definition.engine != ENGINE
        || definition.mapping != MAPPING
        || definition.protocol_version != PROTOCOL_VERSION
        || definition.descriptor.aliases != ["temperature_celsius"]
    {
        return Err("selected description mismatch");
    }
    if !matches!(
        host.describe_selection(
            project.clone(),
            source(&snapshot, &table_id, PATH),
            MetricQuerySelection {
                raw_metric_name: "temperature".into(),
                service_name: Some("does-not-exist".into())
            },
            deadline()
        )
        .await,
        Err(QueryError::Unsupported)
    ) {
        return Err("nonexistent host service leaked definition");
    }
    let result = host
        .execute_range(
            project,
            source(&snapshot, &table_id, PATH),
            RangeQuery {
                raw_metric_name: "temperature".into(),
                service_name: Some(SERVICE.into()),
                query: "sum(temperature_celsius)".into(),
                start_ms: T as i64,
                end_ms: T as i64 + 10_000,
                step_ms: 10_000,
                deadline: deadline(),
            },
        )
        .await
        .map_err(|_| "selected real source range failed")?;
    if result.table_id != table_id
        || result.version_id != version
        || result.engine != ENGINE
        || result.mapping != MAPPING
        || result.protocol_version != PROTOCOL_VERSION
        || !result.warnings.is_empty()
        || !result.infos.is_empty()
        || result.matrix.len() != 1
    {
        return Err("selected range provenance/shape mismatch");
    }
    let values = result.matrix[0]
        .values
        .iter()
        .map(|v| (v.timestamp_ms, v.value.as_str()))
        .collect::<Vec<_>>();
    if values != [(T as i64, "7"), (T as i64 + 10_000, "9")] {
        return Err("selected range included other services or duplicate overcount");
    }
    let evidence = serde_json::json!({"project_id":fixture.resources.project_id,"table_id":table_id.0,"version_id":version.0,"path":PATH,"raw_rows":TOTAL,"discovery_inspected_rows":4,"discovery_names":names,"lower_row_cap_truncation":"Rows","complete_service_points":3,"unfiltered_budget_failure":true,"nonexistent_service_metadata_empty":true,"native_multiset_oracle":true,"host_selected_describe_range":true,"engine":ENGINE,"mapping":MAPPING,"protocol_version":PROTOCOL_VERSION,"authority":"renewable installation SDK mechanics only; no human delegated HTTP/OAuth proof"});
    fs::write(
        manifest
            .parent()
            .ok_or("manifest parent missing")?
            .join("native-selection-qualification.json"),
        serde_json::to_vec_pretty(&evidence).map_err(|_| "evidence encoding failed")?,
    )
    .map_err(|_| "evidence write failed")?;
    println!("{evidence}");
    Ok(())
}
#[tokio::main]
async fn main() {
    if let Err(error) = qualify().await {
        eprintln!("qualification failed: {error}");
        std::process::exit(1);
    }
}
