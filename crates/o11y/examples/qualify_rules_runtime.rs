//! Opt-in real rules-worker fixture mechanics. Seeded PG is not delegated-human API proof.
#[path = "support/configured_fixture.rs"]
mod configured_fixture;

use arrow_array::{
    Array, BinaryArray, Int32Array, Int64Array, RecordBatch, StringArray, UInt64Array,
};
use configured_fixture::{
    Fixture, database, installation_client, loopback_origin, private_key, scope, validate_fixture,
};
use o11y_api::{O11yApi as _, O11yClient};
use o11y_model::{
    ContractVersion, CurrentSink, DomainError, ProcessingRevision, Signal, SignalDestination,
    SinkId, SinkLifecycle, SinkReference, SinkRevision, SinkSnapshot, TableId, WorkloadId,
};
use o11y_query::{MetricFamily, MetricQuerySelection, QueryHost, QuerySource};
use o11y_rules::{EvaluationState, RuleDefinition, RuleSpec};
use o11y_state::{NamedSink, TableBinding};
use o11y_storage::{MetricsInputBinding, metrics_schema};
use o11y_telemetry::{
    Context,
    otlp::{
        collector::metrics::v1::{ExportMetricsServiceRequest, ExportMetricsServiceResponse},
        common::v1::{AnyValue, InstrumentationScope, KeyValue, any_value::Value},
        metrics::v1::{
            Gauge, Metric, NumberDataPoint, ResourceMetrics, ScopeMetrics, metric::Data,
            number_data_point,
        },
        resource::v1::Resource,
    },
    series_identity,
};
use prost::Message;
use serde::{Deserialize, Serialize};
use spiral::api::apps::objects::InstallationStatus;
use spiral::{AuthHeader, CallError, Error as SdkError, ScanOptions};
use std::{
    collections::BTreeMap,
    env, fs,
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

type Result<T> = std::result::Result<T, &'static str>;
const PATH: &str = "rules_points";
const METRIC: &str = "o11y_rules_probe";
const SERVICE: &str = "o11y-rules-proof";
const SCHEMA: Uuid = Uuid::from_u128(0xad721eff_bf34_4ae2_9c0b_1d073219a0e9);
const PROCESSOR: Uuid = Uuid::from_u128(0x9f20d645_588c_4fd7_81f9_d63a7cba2795);
#[derive(Serialize, Deserialize)]
struct Proof {
    table_id: Uuid,
    rule_id: Uuid,
    points: Vec<Point>,
    definition: Option<RuleDefinition>,
    versions: Vec<Uuid>,
    alias: Option<String>,
    expected_labels: BTreeMap<String, String>,
    protocol: Option<u32>,
    engine: Option<String>,
    mapping: Option<String>,
}
#[derive(Serialize, Deserialize)]
struct Point {
    time: u64,
    value: i64,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Observation {
    definition: RuleDefinition,
    rule_revision: u64,
    next_evaluation_at_ms: i64,
    is_evaluating: bool,
    evaluation: EvaluationState,
}
fn save(run: &Path, proof: &Proof) -> Result<()> {
    fs::write(
        run.join("rules-proof.json"),
        serde_json::to_vec_pretty(proof).map_err(|_| "proof encode")?,
    )
    .map_err(|_| "proof write")
}
fn load(run: &Path) -> Result<Proof> {
    serde_json::from_slice(&fs::read(run.join("rules-proof.json")).map_err(|_| "proof missing")?)
        .map_err(|_| "proof invalid")
}
fn timestamp() -> Result<u64> {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "clock unavailable")?
            .as_nanos(),
    )
    .map_err(|_| "clock overflow")
}
fn snapshot(f: &Fixture, p: &Proof) -> SinkSnapshot {
    SinkSnapshot {
        version: ContractVersion::V1,
        reference: SinkReference {
            id: SinkId(f.sink_id),
            revision: SinkRevision(1.into()),
        },
        installation: scope(f),
        allowed_producer_ids: vec![WorkloadId::from(f.resources.workload_id.clone())],
        destinations: vec![SignalDestination {
            signal: Signal::Metrics,
            table_id: TableId(p.table_id),
            processing: ProcessingRevision {
                schema: SCHEMA,
                processor: PROCESSOR,
            },
        }],
    }
}
fn source(f: &Fixture, p: &Proof) -> QuerySource {
    QuerySource {
        branch: "main".into(),
        path: PATH.into(),
        binding: MetricsInputBinding {
            installation: scope(f),
            sink_id: SinkId(f.sink_id),
            table_id: TableId(p.table_id),
        },
        snapshot: snapshot(f, p),
    }
}
fn request(f: &Fixture, p: &Point) -> ExportMetricsServiceRequest {
    let attribute = |key: &str, value: &str| KeyValue {
        key: key.into(),
        value: Some(AnyValue {
            value: Some(Value::StringValue(value.into())),
        }),
        ..Default::default()
    };
    ExportMetricsServiceRequest {
        resource_metrics: vec![ResourceMetrics {
            resource: Some(Resource {
                attributes: vec![attribute("service.name", SERVICE)],
                ..Default::default()
            }),
            schema_url: "rules-resource-schema".into(),
            scope_metrics: vec![ScopeMetrics {
                scope: Some(InstrumentationScope {
                    name: "rules-proof".into(),
                    version: "1".into(),
                    ..Default::default()
                }),
                schema_url: "rules-scope-schema".into(),
                metrics: vec![Metric {
                    name: METRIC.into(),
                    description: "owned rules qualification".into(),
                    data: Some(Data::Gauge(Gauge {
                        data_points: vec![NumberDataPoint {
                            attributes: vec![attribute("fixture", &f.run_id)],
                            time_unix_nano: p.time,
                            value: Some(number_data_point::Value::AsInt(p.value)),
                            ..Default::default()
                        }],
                    })),
                    ..Default::default()
                }],
            }],
        }],
    }
}
async fn seed(f: &Fixture, key: &str, run: &Path) -> Result<()> {
    if run.join("rules-proof.json").exists() {
        return Err("refuse existing proof");
    }
    let c = installation_client(f, key, "https://scandal.spiraldb.dev")?;
    let active = c
        .installations()
        .current()
        .get()
        .await
        .map_err(|_| "installation unavailable")?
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
    let meta = project.get().await.map_err(|_| "Project unavailable")?;
    if meta.organization_id != f.organization_id
        || meta.description.as_deref() != Some(format!("o11y-fixture-{}", f.run_id).as_str())
    {
        return Err("Project ownership mismatch");
    }
    let head = project
        .branch("main")
        .await
        .map_err(|_| "branch unavailable")?;
    if !matches!(head.table(PATH).await, Err(SdkError::NotFound(_))) {
        return Err("refuse existing binding");
    }
    let table = project
        .write_table(RecordBatch::new_empty(metrics_schema()))
        .await
        .map_err(|_| "empty Table write")?;
    let mut commit = head.commit();
    commit
        .create_table(PATH, &table)
        .map_err(|_| "binding staging")?;
    commit
        .publish()
        .await
        .map_err(|_| "binding publication ambiguous")?;
    let p = Proof {
        table_id: table.identity().resource_id,
        rule_id: Uuid::new_v4(),
        points: vec![],
        definition: None,
        versions: vec![],
        alias: None,
        expected_labels: BTreeMap::new(),
        protocol: None,
        engine: None,
        mapping: None,
    };
    let db = database().await?;
    let store = db.installation(scope(f));
    if !matches!(
        store.named(SinkId(f.sink_id)).await,
        Err(DomainError::NotFound)
    ) {
        return Err("refuse existing sink");
    }
    store
        .create(NamedSink {
            http_column_ids: None,
            name: format!("rules-{}", f.run_id),
            logs_binding: None,
            traces_binding: None,
            metrics_binding: Some(
                TableBinding::new(f.resources.project_id.clone(), "main", PATH)
                    .map_err(|_| "binding invalid")?,
            ),
            log_resource_columns: vec![],
            sink: CurrentSink {
                lifecycle: SinkLifecycle::Active,
                snapshot: snapshot(f, &p),
            },
        })
        .await
        .map_err(|_| "PG seed")?;
    save(run, &p)
}
async fn emit(f: &Fixture, run: &Path, value: &str, collector: &str, runtime: &str) -> Result<()> {
    loopback_origin(collector)?;
    loopback_origin(runtime)?;
    let mut p = load(run)?;
    let value = match (p.points.len(), value) {
        (0, "1") => 1,
        (1, "0") => 0,
        _ => return Err("only one1 then one0 allowed"),
    };
    let point = Point {
        time: timestamp()?,
        value,
    };
    let bytes = request(f, &point).encode_to_vec();
    p.points.push(point);
    save(run, &p)?;
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(40))
        .build()
        .map_err(|_| "HTTP setup")?;
    let response = http
        .post(format!("{collector}/v1/metrics"))
        .header("content-type", "application/x-protobuf")
        .body(bytes)
        .send()
        .await
        .map_err(|_| "Collector outcome ambiguous; no resend")?;
    if response.status().as_u16() != 200 {
        return Err("Collector export not200");
    }
    let reply = ExportMetricsServiceResponse::decode(
        response
            .bytes()
            .await
            .map_err(|_| "Collector reply unreadable")?,
    )
    .map_err(|_| "official reply invalid")?;
    if reply
        .partial_success
        .is_some_and(|v| v.rejected_data_points != 0 || !v.error_message.is_empty())
    {
        return Err("Collector partial success");
    }
    let token = private_key(
        run.join("tokens/access.token")
            .to_str()
            .ok_or("token path")?,
    )?;
    let api = O11yClient::new(runtime).map_err(|_| "generated client setup")?;
    let e = api
        .get_sink(
            AuthHeader::new(format!("Bearer {token}")),
            SinkId(f.sink_id),
        )
        .await
        .err()
        .ok_or("producer interactive access")?;
    let status = match e {
        CallError::Service(e) => e.status(),
        CallError::UnknownRemote(e) => e.status(),
        _ => return Err("interactive negative unavailable"),
    };
    if status != 401 {
        return Err("interactive negative not401");
    }
    let response = http
        .post(format!("{runtime}/sinks/{}/v1/metrics", Uuid::new_v4()))
        .header("content-type", "application/x-protobuf")
        .bearer_auth(token)
        .body(vec![])
        .send()
        .await
        .map_err(|_| "wrong-sink negative unavailable")?;
    if response.status().as_u16() != 404 {
        return Err("wrong-sink negative not404");
    }
    Ok(())
}
fn column<'a, T: 'static>(b: &'a RecordBatch, name: &str) -> Result<&'a T> {
    b.column_by_name(name)
        .and_then(|v| v.as_any().downcast_ref())
        .ok_or("native column invalid")
}
async fn verify_points(f: &Fixture, key: &str, run: &Path) -> Result<()> {
    let mut p = load(run)?;
    let c = installation_client(f, key, "https://scandal.spiraldb.dev")?;
    let table = c
        .project(&f.resources.project_id)
        .map_err(|_| "Project invalid")?
        .branch("main")
        .await
        .map_err(|_| "branch unavailable")?
        .table(PATH)
        .await
        .map_err(|_| "Table unavailable")?;
    if table.identity().resource_id != p.table_id {
        return Err("stable Table changed");
    }
    let mut stream = table
        .scan(ScanOptions {
            limit: Some(9),
            batch_rows: Some(8),
            ..Default::default()
        })
        .await
        .map_err(|_| "oracle scan unavailable")?
        .into_stream();
    let mut seen = BTreeMap::new();
    let mut identity = None;
    while let Some(batch) = stream.next_batch().await {
        let b = batch.map_err(|_| "oracle batch unavailable")?;
        for row in 0..b.num_rows() {
            let time = column::<UInt64Array>(&b, "time_unix_nano")?;
            if time.is_null(row) {
                return Err("native time null");
            }
            let point = p
                .points
                .iter()
                .find(|p| p.time == time.value(row))
                .ok_or("unexpected point timestamp")?;
            let expected = request(f, point);
            let resource = &expected.resource_metrics[0];
            let scope = &resource.scope_metrics[0];
            let metric = &scope.metrics[0];
            let Some(Data::Gauge(g)) = &metric.data else {
                return Err("fixture gauge invalid");
            };
            let expected_point = &g.data_points[0];
            let value = column::<Int64Array>(&b, "value_int")?;
            let family = column::<Int32Array>(&b, "family")?;
            let name = column::<StringArray>(&b, "metric_name")?;
            let revision = column::<UInt64Array>(&b, "sink_revision")?;
            if value.is_null(row)
                || value.value(row) != point.value
                || family.is_null(row)
                || family.value(row) != 0
                || name.is_null(row)
                || name.value(row) != METRIC
                || revision.is_null(row)
                || revision.value(row) != 1
            {
                return Err("native point mismatch");
            }
            for (field, expected) in [
                ("point_proto", expected_point.encode_to_vec()),
                (
                    "resource_proto",
                    resource.resource.as_ref().unwrap().encode_to_vec(),
                ),
                ("scope_proto", scope.scope.as_ref().unwrap().encode_to_vec()),
            ] {
                let values = column::<BinaryArray>(&b, field)?;
                if values.is_null(row) || values.value(row) != expected {
                    return Err("known proto/context mismatch");
                }
            }
            for (field, expected) in [
                ("sink_id", f.sink_id.to_string()),
                ("schema_revision", SCHEMA.to_string()),
                ("processor_revision", PROCESSOR.to_string()),
                ("service_name", SERVICE.into()),
            ] {
                let values = column::<StringArray>(&b, field)?;
                if values.is_null(row) || values.value(row) != expected {
                    return Err("native provenance mismatch");
                }
            }
            let id = series_identity(
                Context {
                    resource: resource.resource.as_ref(),
                    resource_schema_url: &resource.schema_url,
                    scope: scope.scope.as_ref(),
                    scope_schema_url: &scope.schema_url,
                },
                metric,
                &expected_point.attributes,
            )
            .map_err(|_| "series identity invalid")?;
            let stored_identity = column::<BinaryArray>(&b, "series_key")?;
            if stored_identity.is_null(row) || stored_identity.value(row) != id {
                return Err("native series identity mismatch");
            }
            if identity.as_ref().is_some_and(|old| old != &id) {
                return Err("changed series identity");
            }
            identity = Some(id);
            if seen.insert(point.time, point.value).is_some() {
                return Err("duplicate point");
            }
        }
    }
    if seen.len() != p.points.len() {
        return Err("publication pending");
    }
    if !p.versions.contains(&table.identity().version_id) {
        p.versions.push(table.identity().version_id);
    }
    save(run, &p)?;
    println!(
        "{}",
        serde_json::json!({"tableId":p.table_id,"versionId":table.identity().version_id,"pointCount":seen.len(),"nativeProtoContextEqual":true,"oneSeriesIdentity":true})
    );
    Ok(())
}
fn expected_labels(f: &Fixture, alias: &str) -> BTreeMap<String, String> {
    // Exact independent oracle for this deliberately simple fixture under the pinned official
    // promotion policy. The alias comes from describe; no generic name translator is duplicated.
    BTreeMap::from([
        ("__name__".into(), alias.into()),
        ("fixture".into(), f.run_id.clone()),
        ("job".into(), SERVICE.into()),
        ("service_name".into(), SERVICE.into()),
        ("otel_scope_name".into(), "rules-proof".into()),
        ("otel_scope_version".into(), "1".into()),
        ("otel_scope_schema_url".into(), "rules-scope-schema".into()),
    ])
}

async fn create_rule(f: &Fixture, key: &str, run: &Path, worker: &str) -> Result<()> {
    let mut p = load(run)?;
    if p.definition.is_some() || p.points.len() != 1 || p.versions.is_empty() {
        return Err("rule requires verified firstpoint once");
    }
    let c = installation_client(f, key, "https://scandal.spiraldb.dev")?;
    let project = c
        .project(&f.resources.project_id)
        .map_err(|_| "Project invalid")?;
    let definition = QueryHost::new(Path::new(worker).to_path_buf())
        .map_err(|_| "host setup")?
        .describe_selection(
            project,
            source(f, &p),
            MetricQuerySelection {
                raw_metric_name: METRIC.into(),
                service_name: Some(SERVICE.into()),
            },
            Instant::now() + Duration::from_secs(20),
        )
        .await
        .map_err(|_| "official descriptor unavailable")?;
    if definition.table_id.0 != p.table_id
        || definition.descriptor.raw_metric_name != METRIC
        || definition.descriptor.aliases.len() != 1
        || definition.descriptor.family != MetricFamily::Gauge
        || !definition.descriptor.unit.is_empty()
        || !p.versions.contains(&definition.version_id.0)
    {
        return Err("official descriptor mismatch");
    }
    p.expected_labels = expected_labels(f, &definition.descriptor.aliases[0]);
    p.alias = Some(definition.descriptor.aliases[0].clone());
    p.protocol = Some(definition.protocol_version);
    p.engine = Some(definition.engine.into());
    p.mapping = Some(definition.mapping.into());
    let spec = RuleSpec {
        name: format!("rules-{}", f.run_id),
        metric_name: METRIC.into(),
        service_name: Some(SERVICE.into()),
        query: format!("{} > 0", definition.descriptor.aliases[0]),
        interval_seconds: 15,
        for_seconds: 15,
        is_enabled: true,
    };
    p.definition = Some(
        database()
            .await?
            .installation(scope(f))
            .rules()
            .create(p.rule_id, f.sink_id, spec)
            .await
            .map_err(|_| "rule create failed")?,
    );
    save(run, &p)
}
async fn observe(f: &Fixture, run: &Path) -> Result<()> {
    let p = load(run)?;
    let rules = database().await?.installation(scope(f)).rules();
    let definition = rules
        .get(p.rule_id)
        .await
        .map_err(|_| "rule definition unavailable")?;
    let status = rules
        .status(p.rule_id)
        .await
        .map_err(|_| "rule status unavailable")?;
    if definition.revision != status.rule_revision || p.definition.as_ref() != Some(&definition) {
        return Err("mixed rule revisions");
    }
    if status
        .evaluation
        .instances
        .iter()
        .any(|instance| instance.labels != p.expected_labels)
    {
        return Err("official complete label map mismatch");
    }
    if let Some(source) = &status.evaluation.source
        && (source.table_id != p.table_id
            || source.sink_revision != 1
            || !p.versions.contains(&source.version_id)
            || Some(source.protocol_version) != p.protocol
            || Some(source.engine.as_str()) != p.engine.as_deref()
            || Some(source.mapping.as_str()) != p.mapping.as_deref())
    {
        return Err("evaluation source mismatch");
    }
    println!(
        "{}",
        serde_json::to_string(&Observation {
            definition,
            rule_revision: status.rule_revision,
            next_evaluation_at_ms: status.next_evaluation_at_ms,
            is_evaluating: status.is_evaluating,
            evaluation: status.evaluation
        })
        .map_err(|_| "observation encode")?
    );
    Ok(())
}
async fn set_enabled(f: &Fixture, run: &Path, enabled: &str) -> Result<()> {
    let mut p = load(run)?;
    let rules = database().await?.installation(scope(f)).rules();
    let old = rules.get(p.rule_id).await.map_err(|_| "rule get")?;
    let mut spec = old.spec;
    spec.is_enabled = match enabled {
        "true" => true,
        "false" => false,
        _ => return Err("enabled boolean invalid"),
    };
    p.definition = Some(
        rules
            .replace(p.rule_id, old.revision, spec)
            .await
            .map_err(|_| "rule update")?,
    );
    save(run, &p)
}
fn denied<E>(e: &CallError<E>) -> bool {
    match e {
        CallError::Service(e) => matches!(e.status(), 401 | 403 | 404),
        CallError::UnknownRemote(e) => matches!(e.status(), 401 | 403 | 404),
        _ => false,
    }
}
async fn check_denial(f: &Fixture, key: &str, run: &Path) -> Result<()> {
    let p = load(run)?;
    let version = *p.versions.last().ok_or("source version missing")?;
    let c = installation_client(f, key, "https://scandal.spiraldb.dev")?;
    match c.tables().get_version(TableId(p.table_id), version).await {
        Ok(_) => Err("grant denial pending"),
        Err(e) => {
            if match &e {
                SdkError::NotFound(_) => true,
                SdkError::Rejected { status, .. } => matches!(status.as_u16(), 401 | 403 | 404),
                SdkError::Arbor(e) => denied(e),
                _ => false,
            } {
                Ok(())
            } else {
                Err("grant denial not an authorization error")
            }
        }
    }
}
#[tokio::main]
async fn main() {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let work = async {
        if args.len() < 4 {
            return Err("usage mode manifest appJWK private_run [tail]");
        }
        let f: Fixture =
            serde_json::from_slice(&fs::read(&args[1]).map_err(|_| "manifest unavailable")?)
                .map_err(|_| "manifest invalid")?;
        validate_fixture(&f)?;
        if args[0] == "emit" {
            if args.len() != 7 {
                return Err("emit arguments invalid");
            }
            loopback_origin(&args[5])?;
            loopback_origin(&args[6])?;
        }
        let key = private_key(&args[2])?;
        let run = Path::new(&args[3]);
        match args[0].as_str() {
            "seed" => seed(&f, &key, run).await,
            "emit" => emit(&f, run, &args[4], &args[5], &args[6]).await,
            "verify-points" => verify_points(&f, &key, run).await,
            "create-rule" if args.len() == 5 => create_rule(&f, &key, run, &args[4]).await,
            "observe" => observe(&f, run).await,
            "enabled" if args.len() == 5 => set_enabled(&f, run, &args[4]).await,
            "check-denial" => check_denial(&f, &key, run).await,
            _ => Err("unknown mode"),
        }
    };
    match tokio::time::timeout(Duration::from_secs(80), work).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            eprintln!("Rules qualification failed: {e}");
            std::process::exit(
                if matches!(e, "publication pending" | "grant denial pending") {
                    2
                } else {
                    1
                },
            )
        }
        Err(_) => {
            eprintln!("Rules qualification failed: deadline");
            std::process::exit(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use configured_fixture::Resources;
    use o11y_storage::project_metrics;
    use o11y_telemetry::Metrics;
    fn fixture() -> Fixture {
        Fixture {
            version: 1,
            run_id: "a".repeat(32),
            organization_id: "org_test".into(),
            api_url: "https://api.spiraldb.dev".into(),
            auth_url: "https://auth.spiraldb.com".into(),
            origin: "https://proof.invalid".into(),
            sink_id: Uuid::new_v4(),
            resources: Resources {
                project_id: "o11y-fixture-test".into(),
                application_id: "client_test".into(),
                installation_id: "inst_test".into(),
                workload_id: "work_test".into(),
            },
            provisioned: true,
        }
    }
    fn proof() -> Proof {
        Proof {
            table_id: Uuid::new_v4(),
            rule_id: Uuid::new_v4(),
            points: vec![],
            definition: None,
            versions: vec![],
            alias: None,
            expected_labels: BTreeMap::new(),
            protocol: None,
            engine: None,
            mapping: None,
        }
    }
    #[test]
    fn changing_value_does_not_change_full_series_identity() {
        let f = fixture();
        let mut keys = vec![];
        for point in [
            Point {
                time: 100,
                value: 1,
            },
            Point {
                time: 200,
                value: 0,
            },
        ] {
            let r = request(&f, &point);
            let resource = &r.resource_metrics[0];
            let scope = &resource.scope_metrics[0];
            let metric = &scope.metrics[0];
            let Some(Data::Gauge(gauge)) = &metric.data else {
                panic!("gauge fixture")
            };
            keys.push(
                series_identity(
                    Context {
                        resource: resource.resource.as_ref(),
                        resource_schema_url: &resource.schema_url,
                        scope: scope.scope.as_ref(),
                        scope_schema_url: &scope.schema_url,
                    },
                    metric,
                    &gauge.data_points[0].attributes,
                )
                .unwrap(),
            );
            assert_eq!(gauge.data_points[0].time_unix_nano, point.time);
            assert_eq!(
                gauge.data_points[0].value,
                Some(number_data_point::Value::AsInt(point.value))
            );
        }
        assert_eq!(keys[0], keys[1]);
    }
    #[test]
    fn complete_expected_label_map_includes_fixture_resource_and_scope() {
        let f = fixture();
        let labels = expected_labels(&f, "official_alias");
        assert_eq!(labels.len(), 7);
        assert_eq!(labels.get("fixture"), Some(&f.run_id));
        assert_eq!(
            labels.get("__name__").map(String::as_str),
            Some("official_alias")
        );
        assert_eq!(
            labels.get("service_name").map(String::as_str),
            Some(SERVICE)
        );
        assert_eq!(
            labels.get("otel_scope_schema_url").map(String::as_str),
            Some("rules-scope-schema")
        );
    }
    #[test]
    fn native_and_official_proto_oracle_checks_both_fixture_values() {
        let f = fixture();
        let p = proof();
        for point in [
            Point {
                time: 100,
                value: 1,
            },
            Point {
                time: 200,
                value: 0,
            },
        ] {
            let r = request(&f, &point);
            let metrics = Metrics::decode(r.encode_to_vec()).unwrap();
            let b = project_metrics(&metrics, &snapshot(&f, &p), 300).unwrap();
            assert_eq!(
                column::<Int64Array>(&b, "value_int").unwrap().value(0),
                point.value
            );
            assert_eq!(
                column::<UInt64Array>(&b, "time_unix_nano")
                    .unwrap()
                    .value(0),
                point.time
            );
            let Some(Data::Gauge(gauge)) = &r.resource_metrics[0].scope_metrics[0].metrics[0].data
            else {
                panic!("gauge fixture")
            };
            assert_eq!(
                column::<BinaryArray>(&b, "point_proto").unwrap().value(0),
                gauge.data_points[0].encode_to_vec()
            );
        }
    }
}
