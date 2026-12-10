//! Opt-in public SDK metrics mechanics proof in a fresh, explicitly owned fixture Project.
//! The fixture helper provisions authority; this example creates one stable points Table.
//! Independent renewable installation reads qualify storage mechanics, not delegated-user auth.
use std::{
    env, fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    process::exit,
    time::{Duration, Instant},
};

use arrow_array::{
    Array, BinaryArray, Float64Array, Int32Array, Int64Array, ListArray, RecordBatch, StringArray,
    UInt64Array,
};
use o11y_model::{
    ClientId, ContractVersion, InstallationScope, OrgId, ProcessingRevision, Signal,
    SignalDestination, SinkId, SinkReference, SinkRevision, SinkSnapshot, TableId,
};
use o11y_storage::{
    MetricSearchLimit, MetricSelection, SearchMetricsRequest, SpiralMetricsSearcher,
    SpiralMetricsWriter, metrics_schema,
};
use o11y_telemetry::{
    Metrics, descriptor_identity,
    otlp::{
        collector::metrics::v1::ExportMetricsServiceRequest,
        common::v1::{AnyValue, InstrumentationScope, KeyValue, any_value::Value},
        metrics::v1::{
            ExponentialHistogram, ExponentialHistogramDataPoint, Gauge, Histogram,
            HistogramDataPoint, Metric, NumberDataPoint, ResourceMetrics, ScopeMetrics,
            SummaryDataPoint, metric::Data, number_data_point,
        },
        resource::v1::Resource,
    },
    series_identity,
};
use prost::Message;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use spiral::auth::{
    CredentialChain, PrivateKeyCredentials, PrivateKeyJwtProvider, TokenEndpoint, TokenSource,
};
use spiral::http::default_http_client;
use spiral::{Client, Error as SdkError, ScanOptions};
use tokio::time::timeout;
use uuid::Uuid;

const TABLE_PATH: &str = "metrics_qualification";
const NOISE_POINTS: usize = 128;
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
        TokenEndpoint::discovered(&auth),
    )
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

#[derive(Serialize)]
struct Binding {
    table_id: Uuid,
    branch: String,
    path: String,
    sink_revision: u64,
    schema_revision: Uuid,
    processor_revision: Uuid,
}
fn export(metrics: Vec<Metric>) -> Result<Metrics, &'static str> {
    Metrics::decode(
        ExportMetricsServiceRequest {
            resource_metrics: vec![ResourceMetrics {
                resource: Some(Resource {
                    attributes: vec![KeyValue {
                        key: "service.name".into(),
                        value: Some(AnyValue {
                            value: Some(Value::StringValue("o11y-metrics-qualification".into())),
                        }),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                scope_metrics: vec![ScopeMetrics {
                    scope: Some(InstrumentationScope {
                        name: "qualification".into(),
                        version: "v1".into(),
                        ..Default::default()
                    }),
                    metrics,
                    schema_url: "scope-schema".into(),
                }],
                schema_url: "resource-schema".into(),
            }],
        }
        .encode_to_vec(),
    )
    .map_err(|_| "official export encoding failed")
}
fn number(name: String, values: Vec<number_data_point::Value>) -> Metric {
    Metric {
        name,
        unit: "1".into(),
        data: Some(Data::Gauge(Gauge {
            data_points: values
                .into_iter()
                .map(|value| NumberDataPoint {
                    time_unix_nano: 200,
                    value: Some(value),
                    ..Default::default()
                })
                .collect(),
        })),
        ..Default::default()
    }
}
fn query(selection: MetricSelection, max_points: usize) -> SearchMetricsRequest {
    SearchMetricsRequest {
        selection,
        start_time_unix_nanos: 1,
        end_time_unix_nanos: 1000,
        service_name: None,
        max_points,
        max_response_bytes: 4 * 1024 * 1024,
        deadline: Instant::now() + Duration::from_secs(20),
    }
}
fn column<'a, T: 'static>(batch: &'a RecordBatch, name: &str) -> Result<&'a T, &'static str> {
    batch
        .column_by_name(name)
        .and_then(|c| c.as_any().downcast_ref())
        .ok_or("stored column missing or wrong type")
}
async fn qualify() -> Result<(), &'static str> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.len() != 5 {
        return Err(
            "usage: qualify_metrics OWNED_FIXTURE_MANIFEST PRIVATE_APP_JWK REMOTE_SCANDAL_URL SCHEMA_UUID PROCESSOR_UUID",
        );
    }
    let fixture: Fixture =
        serde_json::from_slice(&fs::read(&args[0]).map_err(|_| "fixture unavailable")?)
            .map_err(|_| "invalid fixture manifest")?;
    if fixture.version != 1
        || !fixture.provisioned
        || !fixture.resources.project_id.starts_with("o11y-fixture-")
        || fixture.run_id.len() != 32
    {
        return Err("not an explicitly provisioned fixture");
    }
    let schema = Uuid::parse_str(&args[3]).map_err(|_| "invalid schema UUID")?;
    let processor = Uuid::parse_str(&args[4]).map_err(|_| "invalid processor UUID")?;
    let key = fs::read_to_string(&args[1]).map_err(|_| "app key unavailable")?;
    let writer_client = client(&fixture, &key, &args[2])?;
    let project = writer_client
        .project(&fixture.resources.project_id)
        .map_err(|_| "invalid Project ID")?;
    let head = project
        .branch("main")
        .await
        .map_err(|_| "fixture branch unavailable")?;
    let table = match head.table(TABLE_PATH).await {
        Ok(table) => table,
        Err(SdkError::NotFound(_)) => {
            let table = project
                .write_table(RecordBatch::new_empty(metrics_schema()))
                .await
                .map_err(|_| "empty points Table write failed")?;
            let mut commit = head.commit();
            commit
                .create_table(TABLE_PATH, &table)
                .map_err(|_| "points binding staging failed")?;
            let published = commit
                .publish()
                .await
                .map_err(|_| "points binding publication failed or ambiguous")?;
            published
                .table(TABLE_PATH)
                .await
                .map_err(|_| "published points Table reopen failed")?
        }
        Err(_) => return Err("points binding lookup failed"),
    };
    let empty = table
        .scan(ScanOptions {
            limit: Some(1),
            ..Default::default()
        })
        .await
        .map_err(|_| "points schema lookup failed")?;
    if empty.schema().fields() != metrics_schema().fields() {
        return Err("points schema mismatch");
    }
    let mut empty = empty.into_stream();
    if let Some(batch) = empty.next_batch().await
        && batch
            .map_err(|_| "points emptiness lookup failed")?
            .num_rows()
            != 0
    {
        return Err("refusing repeated writes to a nonempty qualification Table");
    }
    let table_id = TableId(table.identity().resource_id);
    let binding = Binding {
        table_id: table_id.0,
        branch: "main".into(),
        path: TABLE_PATH.into(),
        sink_revision: 1,
        schema_revision: schema,
        processor_revision: processor,
    };
    let binding_path = Path::new(&args[0])
        .parent()
        .ok_or("fixture parent missing")?
        .join("metrics-binding.json");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&binding_path)
        .map_err(|_| "binding file creation failed")?;
    file.write_all(&serde_json::to_vec(&binding).map_err(|_| "binding encoding failed")?)
        .map_err(|_| "binding file write failed")?;
    println!(
        "owned Project={} branch=main pointsTable={} path={TABLE_PATH}",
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
            signal: Signal::Metrics,
            table_id: table_id.clone(),
            processing: ProcessingRevision { schema, processor },
        }],
        allowed_producer_ids: vec![],
    };
    let writer = SpiralMetricsWriter::new(
        project,
        "main".into(),
        TABLE_PATH.into(),
        installation.clone(),
        table_id.clone(),
    )
    .map_err(|_| "resolved points target invalid")?;
    let marker = format!("sparse-{}", fixture.run_id);
    let mut first = vec![number(
        "noise".into(),
        vec![number_data_point::Value::AsInt(1); NOISE_POINTS],
    )];
    first.push(number(
        marker.clone(),
        vec![number_data_point::Value::AsInt(9_007_199_254_740_993)],
    ));
    writer
        .publish(&snapshot, &export(first)?)
        .await
        .map_err(|_| "noise and sparse point publication failed or ambiguous")?;
    let reader = client(&fixture, &key, &args[2])?;
    let reader_project = reader
        .project(&fixture.resources.project_id)
        .map_err(|_| "reader Project invalid")?;
    let searcher = SpiralMetricsSearcher::new(
        reader_project.clone(),
        "main".into(),
        TABLE_PATH.into(),
        installation,
        table_id.clone(),
    )
    .map_err(|_| "reader target invalid")?;
    let before = searcher
        .search(&snapshot, query(MetricSelection::Name(marker.clone()), 1))
        .await
        .map_err(|_| "sparse native name filter failed")?;
    if before.table_id != table_id
        || before.points.len() != 1
        || before.truncation.is_some()
        || before.points[0].value_int != Some(9_007_199_254_740_993)
    {
        return Err("name filter before limit mismatch");
    }
    let series = before.points[0].series_key.clone();
    let binary = searcher
        .search(
            &snapshot,
            query(MetricSelection::SeriesKey(series.clone()), 1),
        )
        .await
        .map_err(|_| "native binary series filter failed")?;
    if binary.points.len() != 1
        || binary.points[0].series_key != series
        || binary.truncation.is_some()
    {
        return Err("series filter before limit mismatch");
    }
    println!(
        "stage=sparse-native-name-series-before-limit version={}",
        before.version_id.0
    );
    let official = Metrics::decode(include_bytes!("../../../fixtures/otel/metrics.pb").to_vec())
        .map_err(|_| "official fixture invalid")?;
    let mut second = official.message().resource_metrics[0].scope_metrics[0]
        .metrics
        .clone();
    second.push(number(
        "special".into(),
        vec![
            number_data_point::Value::AsInt(i64::MIN),
            number_data_point::Value::AsDouble(f64::from_bits(0x7ff8_0000_0000_0042)),
            number_data_point::Value::AsDouble(-0.0),
            number_data_point::Value::AsDouble(f64::INFINITY),
        ],
    ));
    second.push(Metric {
        name: "empty-hist".into(),
        data: Some(Data::Histogram(Histogram {
            aggregation_temporality: 1,
            data_points: vec![HistogramDataPoint {
                time_unix_nano: 200,
                ..Default::default()
            }],
        })),
        ..Default::default()
    });
    second.push(Metric {
        name: "empty-exp".into(),
        data: Some(Data::ExponentialHistogram(ExponentialHistogram {
            aggregation_temporality: 2,
            data_points: vec![ExponentialHistogramDataPoint {
                time_unix_nano: 200,
                positive: Some(Default::default()),
                ..Default::default()
            }],
        })),
        ..Default::default()
    });
    second.push(Metric {
        name: "missing".into(),
        data: Some(Data::Gauge(Gauge {
            data_points: vec![NumberDataPoint {
                start_time_unix_nano: 999,
                time_unix_nano: 200,
                flags: 1,
                ..Default::default()
            }],
        })),
        ..Default::default()
    });
    let second = export(second)?;
    writer
        .publish(&snapshot, &second)
        .await
        .map_err(|_| "all-family publication failed or ambiguous")?;
    let table = reader_project
        .table("main", TABLE_PATH)
        .await
        .map_err(|_| "independent points reopen failed")?;
    if table.identity().resource_id != table_id.0
        || table.identity().version_id == before.version_id.0
    {
        return Err("stable points Table version did not advance");
    }
    let mut stream = table
        .scan(ScanOptions {
            limit: Some(200),
            ..Default::default()
        })
        .await
        .map_err(|_| "independent all-column scan failed")?
        .into_stream();
    let mut batches = Vec::new();
    let mut count = 0;
    while let Some(batch) = stream.next_batch().await {
        let batch = batch.map_err(|_| "independent all-column batch failed")?;
        count += batch.num_rows();
        batches.push(batch);
    }
    if count != NOISE_POINTS + 1 + 15 {
        return Err("raw point row count mismatch");
    }
    verify_official_rows(&batches, &second)?;
    let after = searcher
        .search(
            &snapshot,
            query(MetricSelection::Name("requests".into()), 10),
        )
        .await
        .map_err(|_| "duplicate interval lookup failed")?;
    if after.points.len() != 3
        || after.points[0].series_key != after.points[1].series_key
        || after.points[0].value_int != after.points[1].value_int
    {
        return Err("duplicate interval or canonical identity mismatch");
    }
    let limited = searcher
        .search(
            &snapshot,
            query(MetricSelection::Name("requests".into()), 1),
        )
        .await
        .map_err(|_| "bounded raw point lookup failed")?;
    if limited.truncation != Some(MetricSearchLimit::Points) || limited.points.len() != 1 {
        return Err("point lookahead truncation mismatch");
    }
    println!(
        "qualified pointsTable={} version={} rows={} official-families=5 exact-numerics native-lists immutable-bounded-reads",
        table_id,
        table.identity().version_id,
        count
    );
    Ok(())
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
#[tokio::main]
async fn main() {
    match timeout(Duration::from_secs(180), qualify()).await {
        Ok(Ok(())) => {}
        Ok(Err(stage)) => {
            eprintln!("qualification failed: {stage}");
            exit(1)
        }
        Err(_) => {
            eprintln!("qualification deadline exceeded; publication may be ambiguous");
            exit(1)
        }
    }
}
