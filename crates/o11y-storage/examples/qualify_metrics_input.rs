//! Opt-in READ-ONLY proof on an explicitly owned, quiescent fixture. No writes or cleanup.
//! Installation fixture authority tests SDK mechanics, not delegated-user OAuth admission.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::time::{Duration, Instant};

use arrow_array::{Array, BinaryArray, RecordBatch, StringArray};
use o11y_model::{
    ClientId, ContractVersion, InstallationScope, OrgId, ProcessingRevision, Signal,
    SignalDestination, SinkId, SinkReference, SinkRevision, SinkSnapshot, TableId,
};
use o11y_storage::{
    MetricsInputBinding, MetricsInputError, MetricsInputLimits, MetricsInputRequest,
    PinnedMetricsSource,
};
use o11y_telemetry::otlp::{
    collector::metrics::v1::ExportMetricsServiceRequest,
    metrics::v1::{Metric, metric::Data},
};
use prost::Message;
use reqwest::Url;
use serde::Deserialize;
use spiral::auth::{
    CredentialChain, PrivateKeyCredentials, PrivateKeyJwtProvider, TokenEndpoint, TokenSource,
};
use spiral::http::default_http_client;
use spiral::{Client, ScanOptions};
use tokio::time::timeout;
use uuid::Uuid;

#[derive(Deserialize)]
struct Fixture {
    version: u32,
    provisioned: bool,
    organization_id: String,
    api_url: String,
    auth_url: String,
    sink_id: Uuid,
    resources: Resources,
}
#[derive(Deserialize)]
struct Resources {
    project_id: String,
    application_id: String,
    installation_id: String,
}
#[derive(Deserialize)]
struct Binding {
    table_id: Uuid,
    branch: String,
    path: String,
    sink_revision: u64,
    schema_revision: Uuid,
    processor_revision: Uuid,
}
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct StoredPoint {
    descriptor: Vec<u8>,
    point: Vec<u8>,
    resource: Option<Vec<u8>>,
    scope: Option<Vec<u8>>,
    resource_url: String,
    scope_url: String,
}
fn array<'a, T: 'static>(batch: &'a RecordBatch, name: &str) -> Result<&'a T, &'static str> {
    batch
        .column_by_name(name)
        .and_then(|v| v.as_any().downcast_ref())
        .ok_or("oracle column type mismatch")
}
fn bytes(batch: &RecordBatch, name: &str, row: usize) -> Result<Option<Vec<u8>>, &'static str> {
    let a: &BinaryArray = array(batch, name)?;
    Ok((!a.is_null(row)).then(|| a.value(row).to_vec()))
}
fn text<'a>(batch: &'a RecordBatch, name: &str, row: usize) -> Result<&'a str, &'static str> {
    let a: &StringArray = array(batch, name)?;
    if a.is_null(row) {
        return Err("oracle required text missing");
    }
    Ok(a.value(row))
}
fn unpack(export: ExportMetricsServiceRequest) -> Vec<StoredPoint> {
    let mut rows = Vec::new();
    for resource in export.resource_metrics {
        for scope in resource.scope_metrics {
            for mut metric in scope.metrics {
                let points = match metric.data.as_mut().expect("reader guarantees family") {
                    Data::Gauge(v) => v
                        .data_points
                        .drain(..)
                        .map(|p| p.encode_to_vec())
                        .collect::<Vec<_>>(),
                    Data::Sum(v) => v.data_points.drain(..).map(|p| p.encode_to_vec()).collect(),
                    Data::Histogram(v) => {
                        v.data_points.drain(..).map(|p| p.encode_to_vec()).collect()
                    }
                    Data::ExponentialHistogram(v) => {
                        v.data_points.drain(..).map(|p| p.encode_to_vec()).collect()
                    }
                    Data::Summary(v) => {
                        v.data_points.drain(..).map(|p| p.encode_to_vec()).collect()
                    }
                };
                for point in points {
                    rows.push(StoredPoint {
                        descriptor: metric.encode_to_vec(),
                        point,
                        resource: resource.resource.as_ref().map(Message::encode_to_vec),
                        scope: scope.scope.as_ref().map(Message::encode_to_vec),
                        resource_url: resource.schema_url.clone(),
                        scope_url: scope.schema_url.clone(),
                    });
                }
            }
        }
    }
    rows
}
fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(20)
}
fn request(name: &str, start: u64, end: u64) -> MetricsInputRequest {
    MetricsInputRequest {
        metric_name: name.into(),
        service_name: None,
        start_time_unix_nanos: start,
        end_time_unix_nanos: end,
        deadline: deadline(),
    }
}
fn limits() -> MetricsInputLimits {
    MetricsInputLimits {
        max_points: 20_000,
        max_input_bytes: 8 * 1024 * 1024,
        max_metadata_rows: 20_000,
        max_metadata_bytes: 8 * 1024 * 1024,
        ..Default::default()
    }
}
async fn qualify() -> Result<(), String> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let [manifest, key_path, binding_path, scandal, expected_version] = args.as_slice() else {
        return Err("usage: qualify_metrics_input MANIFEST APP_JWK METRICS_BINDING SCANDAL_URL EXPECTED_VERSION".into());
    };
    let fixture: Fixture =
        serde_json::from_slice(&fs::read(manifest).map_err(|_| "fixture unavailable")?)
            .map_err(|_| "invalid fixture")?;
    let binding: Binding =
        serde_json::from_slice(&fs::read(binding_path).map_err(|_| "binding unavailable")?)
            .map_err(|_| "invalid binding")?;
    if fixture.version != 1 || !fixture.provisioned {
        return Err("fixture is not provisioned".into());
    }
    let expected_version =
        Uuid::parse_str(expected_version).map_err(|_| "invalid expected version")?;
    let key = fs::read_to_string(key_path).map_err(|_| "private fixture credential unavailable")?;
    let provider = PrivateKeyJwtProvider::new(
        default_http_client().map_err(|_| "HTTP setup failed")?,
        TokenEndpoint::discovered(
            &fixture
                .auth_url
                .parse::<Url>()
                .map_err(|_| "invalid auth endpoint")?,
        ),
    )
    .with_credentials(
        PrivateKeyCredentials::from_jwk(fixture.resources.application_id.clone(), &key)
            .map_err(|_| "invalid app credential")?,
    );
    let source: TokenSource = CredentialChain::new(vec![provider.into()]).into();
    let client = Client::builder()
        .api_url(&fixture.api_url)
        .auth_url(&fixture.auth_url)
        .scandal_url(scandal)
        .trusted_issuer(&fixture.resources.installation_id, source)
        .build()
        .map_err(|_| "installation client setup failed")?;
    let project = client
        .project(&fixture.resources.project_id)
        .map_err(|_| "Project unavailable")?;
    let table = timeout(
        Duration::from_secs(20),
        project.table(&binding.branch, &binding.path),
    )
    .await
    .map_err(|_| "oracle resolution deadline")?
    .map_err(|_| "oracle Table unavailable")?;
    if table.identity().resource_id != binding.table_id
        || table.identity().version_id != expected_version
    {
        return Err("owned fixture identity/version changed".into());
    }
    let names = [
        "metric_name",
        "sink_id",
        "metric_descriptor_proto",
        "point_proto",
        "resource_proto",
        "scope_proto",
        "resource_schema_url",
        "scope_schema_url",
    ];
    let oracle = timeout(Duration::from_secs(20), async {
        let mut stream = table
            .scan(ScanOptions {
                columns: Some(names.iter().map(|v| v.to_string()).collect()),
                limit: Some(175),
                batch_rows: Some(128),
                ..Default::default()
            })
            .await
            .map_err(|_| "oracle scan unavailable")?
            .into_stream();
        let mut rows: BTreeMap<String, Vec<StoredPoint>> = BTreeMap::new();
        let mut count = 0;
        let mut total = 0;
        while let Some(batch) = stream.next_batch().await {
            let batch = batch.map_err(|_| "oracle batch unavailable")?;
            total += batch.get_array_memory_size();
            if total > 16 * 1024 * 1024 {
                return Err("oracle byte bound exceeded");
            }
            for row in 0..batch.num_rows() {
                count += 1;
                if count > 174 || text(&batch, "sink_id", row)? != fixture.sink_id.to_string() {
                    return Err("fixture row/sink changed");
                }
                rows.entry(text(&batch, "metric_name", row)?.to_owned())
                    .or_default()
                    .push(StoredPoint {
                        descriptor: bytes(&batch, "metric_descriptor_proto", row)?
                            .ok_or("missing descriptor")?,
                        point: bytes(&batch, "point_proto", row)?.ok_or("missing point")?,
                        resource: bytes(&batch, "resource_proto", row)?,
                        scope: bytes(&batch, "scope_proto", row)?,
                        resource_url: text(&batch, "resource_schema_url", row)?.into(),
                        scope_url: text(&batch, "scope_schema_url", row)?.into(),
                    });
            }
        }
        if count != 174 || rows.len() > 32 {
            return Err("fixture cardinality changed");
        }
        Ok::<_, &'static str>(rows)
    })
    .await
    .map_err(|_| "oracle deadline")??;
    let snapshot = SinkSnapshot {
        version: ContractVersion::V1,
        reference: SinkReference {
            id: SinkId(fixture.sink_id),
            revision: SinkRevision(binding.sink_revision.into()),
        },
        installation: InstallationScope {
            organization_id: OrgId::from(fixture.organization_id),
            installation_id: ClientId::from(fixture.resources.installation_id),
        },
        destinations: vec![SignalDestination {
            signal: Signal::Metrics,
            table_id: TableId(binding.table_id),
            processing: ProcessingRevision {
                schema: binding.schema_revision,
                processor: binding.processor_revision,
            },
        }],
        allowed_producer_ids: vec![],
    };
    let expected = MetricsInputBinding {
        installation: snapshot.installation.clone(),
        sink_id: snapshot.reference.id.clone(),
        table_id: TableId(binding.table_id),
    };
    let pinned = PinnedMetricsSource::open(
        project,
        &binding.branch,
        &binding.path,
        expected,
        &snapshot,
        deadline(),
    )
    .await
    .map_err(|e| format!("pin: {e}"))?;
    if pinned.version_id().0 != expected_version {
        return Err("reader did not pin expected version".into());
    }
    let mut count = 0;
    let mut families = BTreeSet::new();
    for (name, expected) in &oracle {
        let input = pinned
            .read(request(name, 1, u64::MAX), limits())
            .await
            .map_err(|e| format!("complete read: {e}"))?;
        if input.table_id.0 != binding.table_id
            || input.version_id.0 != expected_version
            || input.point_count != expected.len()
            || unpack(input.request) != *expected
        {
            return Err(
                "complete point/context/descriptor bytes or duplicates differ from oracle".into(),
            );
        }
        count += expected.len();
        for point in expected {
            let metric = Metric::decode(point.descriptor.as_slice())
                .map_err(|_| "oracle descriptor invalid")?;
            families.insert(match metric.data.ok_or("oracle family missing")? {
                Data::Gauge(_) => 0,
                Data::Sum(_) => 1,
                Data::Histogram(_) => 2,
                Data::ExponentialHistogram(_) => 3,
                Data::Summary(_) => 4,
            });
        }
    }
    let (name, expected) = oracle
        .iter()
        .find(|(_, points)| points.len() > 1)
        .ok_or("fixture has no repeated name")?;
    let empty = pinned
        .read(request(name, 0, 1), limits())
        .await
        .map_err(|e| format!("metadata fallback: {e}"))?;
    if empty.point_count != 0
        || empty.metadata_rows != expected.len()
        || empty.request.resource_metrics.is_empty()
        || !unpack(empty.request).is_empty()
        || empty.version_id.0 != expected_version
    {
        return Err("empty-window descriptor fallback incomplete".into());
    }
    if !matches!(
        pinned
            .read(
                request(name, 1, u64::MAX),
                MetricsInputLimits {
                    max_points: 1,
                    ..limits()
                }
            )
            .await,
        Err(MetricsInputError::BudgetExceeded)
    ) {
        return Err("point exhaustion did not fail".into());
    }
    if !matches!(
        pinned
            .read(
                request(name, 0, 1),
                MetricsInputLimits {
                    max_metadata_rows: 1,
                    ..limits()
                }
            )
            .await,
        Err(MetricsInputError::BudgetExceeded)
    ) {
        return Err("metadata exhaustion did not fail".into());
    }
    if count != 174 || families.len() != 5 {
        return Err("fixture family completeness mismatch".into());
    }
    println!(
        "READ_ONLY_PASS rows={count} names={} families={} table={} version={} empty_descriptor=true point_budget=true metadata_budget=true authority=installation_fixture_not_user_oauth",
        oracle.len(),
        families.len(),
        binding.table_id,
        expected_version
    );
    Ok(())
}
#[tokio::main]
async fn main() {
    match timeout(Duration::from_secs(180), qualify()).await {
        Ok(Ok(())) => {}
        Ok(Err(message)) => {
            eprintln!("qualification failed: {message}");
            std::process::exit(1);
        }
        Err(_) => {
            eprintln!("qualification deadline exceeded");
            std::process::exit(1);
        }
    }
}
