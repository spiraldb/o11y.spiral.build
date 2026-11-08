use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use o11y_admission::AdmissionPermit;
use o11y_model::{
    ClientId, ContractVersion, InstallationScope, OrgId, ProcessingRevision, Signal,
    SignalDestination, SinkId, SinkReference, SinkRevision, SinkSnapshot, TableId,
};
use o11y_storage::{MetricsInputBinding, MetricsInputRequest};
use o11y_telemetry::otlp::{
    collector::metrics::v1::ExportMetricsServiceRequest,
    common::v1::{AnyValue, KeyValue, any_value::Value as AttributeValue},
    metrics::v1::{
        AggregationTemporality, Gauge, Metric, NumberDataPoint, ResourceMetrics, ScopeMetrics, Sum,
        metric::Data, number_data_point::Value,
    },
};
use prost::Message;
use serde_json::{Value as Json, json};
use spiral::{Client, auth::TokenSource};
use uuid::Uuid;

use super::InstantQuery;
use crate::{
    AdmissionKey, MAX_OUTPUT, QueryError, QueryHost, QuerySource, RangeQuery, process, protocol,
};

fn request() -> InstantQuery {
    InstantQuery {
        raw_metric_name: "temperature".into(),
        service_name: None,
        query: "temperature".into(),
        time_ms: 1700000000001,
        deadline: Instant::now() + Duration::from_secs(10),
    }
}
fn response(result: Json) -> Vec<u8> {
    serde_json::to_vec(
        &json!({"status":"success", "data":{"resultType":"vector", "result":result}}),
    )
    .unwrap()
}
fn sample(labels: Json, value: &str) -> Json {
    json!({"metric":labels,"value":[1700000000.001,value]})
}
#[test]
fn vector_presence_exact_values_timestamps_and_complete_labels_are_preserved() {
    let values = ["0", "-0", "NaN", "+Inf", "-Inf", "9007199254740992"];
    let result = protocol::vector(
        &response(Json::Array(
            values
                .iter()
                .enumerate()
                .map(|(i, value)| {
                    sample(
                        json!({"instance":i.to_string(),"empty":"","literal":"雪_%"}),
                        value,
                    )
                })
                .collect(),
        )),
        &request(),
    )
    .unwrap();
    assert_eq!(result.vector.len(), values.len());
    for (sample, expected) in result.vector.iter().zip(values) {
        assert_eq!(sample.timestamp_ms, request().time_ms);
        assert_eq!(sample.value, expected);
        assert_eq!(sample.metric["empty"], "");
        assert_eq!(sample.metric["literal"], "雪_%");
    }
    assert!(
        protocol::vector(&response(json!([])), &request())
            .unwrap()
            .vector
            .is_empty()
    );
    let mut at_zero = request();
    at_zero.time_ms = 0;
    let parsed = protocol::vector(br#"{"status":"success","data":{"resultType":"vector","result":[{"metric":{},"value":[0,"0"]}]}}"#, &at_zero).unwrap();
    assert_eq!(parsed.vector[0].timestamp_ms, 0);
}
#[test]
fn vector_rejects_duplicate_labels_samples_wrong_times_and_invalid_values() {
    for samples in [
        json!([
            sample(json!({"instance":"a"}), "1"),
            sample(json!({"instance":"a"}), "2")
        ]),
        json!([{"metric":{},"value":[1700000000.002,"1"]}]),
        json!([{"metric":{},"value":[1700000000.0011,"1"]}]),
        json!([sample(json!({}), "infinity")]),
        json!([sample(json!({}), "1e999")]),
        json!([{"metric":{},"value":[1700000000.001,"1"],"histogram":{}}]),
    ] {
        assert!(matches!(
            protocol::vector(&response(samples), &request()),
            Err(QueryError::Corrupt)
        ));
    }
    assert!(matches!(protocol::vector(br#"{"status":"success","data":{"resultType":"vector","result":[{"metric":{"x":"a","x":"b"},"value":[1700000000.001,"1"]}]}}"#, &request()), Err(QueryError::Corrupt)));
    for (kind, result) in [
        ("scalar", json!([1700000000.001, "0"])),
        ("string", json!([1700000000.001, "text"])),
        ("matrix", json!([])),
    ] {
        let output = serde_json::to_vec(
            &json!({"status":"success","data":{"resultType":kind,"result":result}}),
        )
        .unwrap();
        assert!(matches!(
            protocol::vector(&output, &request()),
            Err(QueryError::Unsupported)
        ));
    }
    for kind in ["scalar", "string", "matrix"] {
        let output = serde_json::to_vec(
            &json!({"status":"success","data":{"resultType":kind,"result":null}}),
        )
        .unwrap();
        assert!(matches!(
            protocol::vector(&output, &request()),
            Err(QueryError::Corrupt)
        ));
    }
    assert!(matches!(
        protocol::vector(
            br#"{"status":"success","data":{"resultType":"other","result":[]}}"#,
            &request()
        ),
        Err(QueryError::Corrupt)
    ));
}
#[test]
fn vector_annotations_and_sample_bounds_fail_without_partial_success() {
    let mut output = json!({"status":"success","data":{"resultType":"vector","result":[]},"warnings":["notice"],"infos":["detail"]});
    let parsed = protocol::vector(&serde_json::to_vec(&output).unwrap(), &request()).unwrap();
    assert_eq!(parsed.warnings, ["notice"]);
    assert_eq!(parsed.infos, ["detail"]);
    for warnings in [
        vec!["a".to_owned(); 129],
        vec!["a".repeat(4097)],
        vec!["a".repeat(4096); 17],
    ] {
        output["warnings"] = json!(warnings);
        assert!(matches!(
            protocol::vector(&serde_json::to_vec(&output).unwrap(), &request()),
            Err(QueryError::BudgetExceeded)
        ));
    }
    let samples = (0..1001)
        .map(|i| sample(json!({"instance":i.to_string()}), "0"))
        .collect();
    assert!(matches!(
        protocol::vector(&response(Json::Array(samples)), &request()),
        Err(QueryError::BudgetExceeded)
    ));
}
#[test]
fn instant_bounds_and_service_scope_do_not_rewrite_official_arguments() {
    let mut req = request();
    let arguments = req.args("eval");
    req.service_name = Some(" native.resource/雪_* ".into());
    req.validate().unwrap();
    assert_eq!(arguments, req.args("eval"));
    for time in [-1, 9_223_372_036_854, i64::MAX] {
        req.time_ms = time;
        assert_eq!(req.validate(), Err(QueryError::Invalid));
    }
    for time in [0, 9_223_372_036_853] {
        req.time_ms = time;
        req.validate().unwrap();
    }
    for (name, query) in [
        ("temperature\0", "temperature"),
        ("temperature", "temperature\0"),
        ("", "temperature"),
        ("temperature", ""),
    ] {
        let mut req = request();
        req.raw_metric_name = name.into();
        req.query = query.into();
        assert_eq!(req.validate(), Err(QueryError::Invalid));
    }
    for service in [String::new(), "é".repeat(513)] {
        let mut req = request();
        req.service_name = Some(service);
        assert_eq!(req.validate(), Err(QueryError::Invalid));
    }
    req = request();
    req.deadline = Instant::now();
    assert_eq!(req.validate(), Err(QueryError::DeadlineExceeded));
}
fn worker() -> QueryHost {
    QueryHost::new(PathBuf::from(
        std::env::var("O11Y_TEST_PROMETHEUS_WORKER").expect("explicit worker path"),
    ))
    .unwrap()
}
fn permit(host: &QueryHost) -> Arc<AdmissionPermit> {
    Arc::new(
        host.admission
            .try_acquire(AdmissionKey::new(ClientId::from("inst_instant_fixture"), None).unwrap())
            .unwrap(),
    )
}
fn export(metric: Metric) -> Vec<u8> {
    ExportMetricsServiceRequest {
        resource_metrics: vec![ResourceMetrics {
            scope_metrics: vec![ScopeMetrics {
                metrics: vec![metric],
                ..Default::default()
            }],
            ..Default::default()
        }],
    }
    .encode_to_vec()
}
fn gauge(points: Vec<NumberDataPoint>) -> Vec<u8> {
    export(Metric {
        name: "temperature".into(),
        data: Some(Data::Gauge(Gauge {
            data_points: points,
        })),
        ..Default::default()
    })
}
fn point(time_ms: i64, value: f64) -> NumberDataPoint {
    NumberDataPoint {
        time_unix_nano: time_ms as u64 * 1_000_000,
        value: Some(Value::AsDouble(value)),
        ..Default::default()
    }
}
#[tokio::test]
#[ignore = "requires O11Y_TEST_PROMETHEUS_WORKER built from the pinned Go module"]
async fn real_worker_instant_vector_plan_values_and_filtered_empty_results() {
    let host = worker();
    let permit = permit(&host);
    let mut req = request();
    let bytes = process::run(
        host.executable.clone(),
        req.args("plan"),
        vec![],
        req.deadline,
        MAX_OUTPUT,
        permit.clone(),
    )
    .await
    .unwrap();
    let plan = protocol::check_instant_plan(&bytes, &req).unwrap();
    assert_eq!(plan.source_min_ms, req.time_ms - 300_000 + 1);
    assert_eq!(plan.source_max_ms, req.time_ms);
    let window = MetricsInputRequest::from_milliseconds(
        req.raw_metric_name.clone(),
        plan.source_min_ms,
        plan.source_max_ms,
        req.deadline,
    )
    .unwrap();
    assert_eq!(
        window.start_time_unix_nanos,
        (plan.source_min_ms as u64) * 1_000_000
    );
    assert_eq!(
        window.end_time_unix_nanos,
        (plan.source_max_ms as u64 + 1) * 1_000_000
    );
    let mut tampered: Json = serde_json::from_slice(&bytes).unwrap();
    for (field, value) in [
        ("kind", json!("range")),
        ("time_ms", json!(0)),
        ("start_ms", json!(1)),
        ("query_sha256", json!("wrong")),
        ("engine", json!("wrong")),
        ("translation", json!("wrong")),
        ("version", json!(2)),
    ] {
        let old = tampered[field].clone();
        tampered[field] = value;
        assert!(matches!(
            protocol::check_instant_plan(&serde_json::to_vec(&tampered).unwrap(), &req),
            Err(QueryError::Corrupt)
        ));
        tampered[field] = old;
    }
    for query in [
        "temperature offset 1m",
        "temperature @ 1700000000.001 offset 1m",
    ] {
        let mut modified = request();
        modified.query = query.into();
        let bytes = process::run(
            host.executable.clone(),
            modified.args("plan"),
            vec![],
            modified.deadline,
            MAX_OUTPUT,
            permit.clone(),
        )
        .await
        .unwrap();
        let bounds = protocol::check_instant_plan(&bytes, &modified).unwrap();
        assert_eq!(bounds.source_max_ms, modified.time_ms - 60_000);
        assert_eq!(
            bounds.source_min_ms,
            modified.time_ms - 60_000 - 300_000 + 1
        );
    }
    let points = [0.0, -0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY]
        .into_iter()
        .enumerate()
        .map(|(i, value)| {
            let mut point = point(req.time_ms, value);
            point.attributes = vec![KeyValue {
                key: "instance".into(),
                value: Some(AnyValue {
                    value: Some(AttributeValue::StringValue(i.to_string())),
                }),
                ..Default::default()
            }];
            point
        })
        .collect();
    let input = gauge(points);
    let result = host
        .evaluate_instant(&req, input.clone(), permit.clone())
        .await
        .unwrap();
    let actual: BTreeMap<_, _> = result
        .vector
        .iter()
        .map(|s| (s.metric["instance"].clone(), s.value.clone()))
        .collect();
    assert_eq!(
        actual,
        BTreeMap::from([
            ("0".into(), "0".into()),
            ("1".into(), "-0".into()),
            ("2".into(), "NaN".into()),
            ("3".into(), "+Inf".into()),
            ("4".into(), "-Inf".into())
        ])
    );
    assert!(result.vector.iter().all(|s| s.timestamp_ms == req.time_ms));
    // A filter comparison returns matched zero-valued samples, rather than truthiness.
    req.query = "temperature == 0".into();
    let filtered = host
        .evaluate_instant(&req, input.clone(), permit.clone())
        .await
        .unwrap();
    assert_eq!(filtered.vector.len(), 2);
    // Official instant vectors do not promise order. Compare complete series identities
    // and samples, preserving the association between instance, zero sign and timestamp.
    let expected: BTreeMap<_, _> = result
        .vector
        .iter()
        .filter(|sample| matches!(sample.metric["instance"].as_str(), "0" | "1"))
        .map(|sample| {
            (
                sample.metric.clone(),
                (sample.timestamp_ms, sample.value.clone()),
            )
        })
        .collect();
    let actual: BTreeMap<_, _> = filtered
        .vector
        .iter()
        .map(|sample| {
            (
                sample.metric.clone(),
                (sample.timestamp_ms, sample.value.clone()),
            )
        })
        .collect();
    assert_eq!(actual, expected);
    req.query = "temperature < -1".into();
    let narrowed = host
        .evaluate_instant(&req, input, permit.clone())
        .await
        .unwrap();
    assert_eq!(narrowed.vector.len(), 1);
    assert_eq!(narrowed.vector[0].value, "-Inf");
    req.query = "temperature > 100".into();
    assert!(
        host.evaluate_instant(&req, gauge(vec![point(req.time_ms, 1.0)]), permit.clone())
            .await
            .unwrap()
            .vector
            .is_empty()
    );
    assert!(
        host.evaluate_instant(&req, gauge(vec![]), permit.clone())
            .await
            .unwrap()
            .vector
            .is_empty()
    );
    assert_eq!(
        host.evaluate_instant(&req, vec![], permit)
            .await
            .unwrap_err(),
        QueryError::Unsupported
    );
}
#[tokio::test]
#[ignore = "requires O11Y_TEST_PROMETHEUS_WORKER built from the pinned Go module"]
async fn real_worker_instant_reset_rate_staleness_and_nonvector_rejection() {
    let host = worker();
    let permit = permit(&host);
    let mut req = request();
    req.raw_metric_name = "requests".into();
    req.query = "rate(requests_total[2m])".into();
    let points = [
        (60_000, 100.0),
        (90_000, 120.0),
        (120_000, 5.0),
        (150_000, 25.0),
    ]
    .into_iter()
    .map(|(time, value)| point(time, value))
    .collect();
    let input = export(Metric {
        name: "requests".into(),
        data: Some(Data::Sum(Sum {
            data_points: points,
            aggregation_temporality: AggregationTemporality::Cumulative.into(),
            is_monotonic: true,
        })),
        ..Default::default()
    });
    req.time_ms = 150_000;
    let result = host
        .evaluate_instant(&req, input, permit.clone())
        .await
        .unwrap();
    assert_eq!(result.vector.len(), 1);
    // Reference official engine extrapolation including one counter reset.
    assert_eq!(result.vector[0].value, "0.49999999999999994");
    let mut req = request();
    req.time_ms = 180_000;
    let mut stale = point(151_000, 999.0);
    stale.flags = 1;
    assert!(
        host.evaluate_instant(
            &req,
            gauge(vec![point(120_000, 3.0), stale]),
            permit.clone()
        )
        .await
        .unwrap()
        .vector
        .is_empty()
    );
    for query in ["scalar(temperature)", "\"literal\"", "temperature[1m]"] {
        req.query = query.into();
        assert_eq!(
            host.evaluate_instant(&req, gauge(vec![point(req.time_ms, 1.0)]), permit.clone())
                .await
                .unwrap_err(),
            QueryError::Unsupported
        );
    }
    let mut range = RangeQuery {
        raw_metric_name: "temperature".into(),
        service_name: None,
        query: "temperature".into(),
        start_ms: 120_000,
        end_ms: 150_000,
        step_ms: 30_000,
        deadline: req.deadline,
    };
    let matrix = host
        .evaluate(&range, gauge(vec![point(120_000, 3.0)]), permit.clone())
        .await
        .unwrap();
    assert_eq!(matrix.matrix[0].values.len(), 2);
    assert_eq!(matrix.matrix[0].values[1].value, "3");
    range.query = "scalar(temperature)".into();
    assert_eq!(
        host.evaluate(&range, gauge(vec![point(120_000, 3.0)]), permit)
            .await
            .unwrap()
            .matrix
            .len(),
        1
    );
}
fn source() -> QuerySource {
    let installation = InstallationScope {
        organization_id: OrgId::from("org_fixture"),
        installation_id: ClientId::from("inst_instant_fixture"),
    };
    let sink_id = SinkId(Uuid::from_u128(1));
    let table_id = TableId(Uuid::from_u128(2));
    QuerySource {
        branch: "main".into(),
        path: "points".into(),
        binding: MetricsInputBinding {
            installation: installation.clone(),
            sink_id: sink_id.clone(),
            table_id: table_id.clone(),
        },
        snapshot: SinkSnapshot {
            version: ContractVersion::V1,
            reference: SinkReference {
                id: sink_id,
                revision: SinkRevision(1.into()),
            },
            installation,
            destinations: vec![SignalDestination {
                signal: Signal::Metrics,
                table_id,
                processing: ProcessingRevision {
                    schema: Uuid::from_u128(3),
                    processor: Uuid::from_u128(4),
                },
            }],
            allowed_producer_ids: vec![],
        },
    }
}
#[tokio::test]
#[ignore = "requires O11Y_TEST_PROMETHEUS_WORKER built from the pinned Go module"]
async fn real_worker_constant_vector_still_requires_checked_source_and_does_not_bypass_admission() {
    let host = worker();
    let project = Client::builder()
        .api_url("http://127.0.0.1:1")
        .token_source(TokenSource::fixed("fixture-only".into()))
        .build()
        .unwrap()
        .project("o11y-fixture-000001")
        .unwrap();
    for binding in [0, 1, 2] {
        let mut source = source();
        match binding {
            0 => source.binding.table_id = TableId(Uuid::from_u128(9)),
            1 => source.binding.sink_id = SinkId(Uuid::from_u128(9)),
            _ => source.binding.installation.organization_id = OrgId::from("org_other"),
        }
        let mut req = request();
        req.query = "vector(0)".into();
        assert!(matches!(
            host.execute_instant(project.clone(), source, req).await,
            Err(QueryError::NotFound)
        ));
    }
    let held = host
        .acquire(&source(), Instant::now() + Duration::from_secs(10))
        .unwrap();
    assert!(matches!(
        host.execute_instant(project.clone(), source(), request())
            .await,
        Err(QueryError::Unavailable)
    ));
    drop(held);
    let mut req = request();
    req.deadline = Instant::now();
    assert!(matches!(
        host.execute_instant(project, source(), req).await,
        Err(QueryError::DeadlineExceeded)
    ));
}
