use super::*;
use crate::metrics_projection::tests::{export, fixture, snapshot};
use crate::project_metrics;
use o11y_telemetry::Metrics;
use o11y_telemetry::otlp::metrics::v1::Gauge;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;
use vortex_array::{
    IntoArray, VortexSessionExecute,
    arrays::bool::BoolArrayExt,
    arrays::{BoolArray, PrimitiveArray, StructArray, VarBinArray},
};
use vortex_session::VortexSession;

fn request(name: &str) -> MetricsInputRequest {
    MetricsInputRequest {
        metric_name: name.into(),
        start_time_unix_nanos: 1,
        end_time_unix_nanos: 1000,
        deadline: Instant::now() + Duration::from_secs(10),
    }
}
fn binding(snapshot: &SinkSnapshot) -> MetricsInputBinding {
    MetricsInputBinding {
        installation: snapshot.installation.clone(),
        sink_id: snapshot.reference.id.clone(),
        table_id: snapshot
            .destinations
            .iter()
            .find(|d| d.signal == Signal::Metrics)
            .unwrap()
            .table_id
            .clone(),
    }
}
fn points(data: &Data) -> Vec<Vec<u8>> {
    match data {
        Data::Gauge(v) => v.data_points.iter().map(Message::encode_to_vec).collect(),
        Data::Sum(v) => v.data_points.iter().map(Message::encode_to_vec).collect(),
        Data::Histogram(v) => v.data_points.iter().map(Message::encode_to_vec).collect(),
        Data::ExponentialHistogram(v) => v.data_points.iter().map(Message::encode_to_vec).collect(),
        Data::Summary(v) => v.data_points.iter().map(Message::encode_to_vec).collect(),
    }
}
#[test]
fn all_five_families_reconstruct_known_point_context_descriptor_bytes_without_deduplication() {
    let snapshot = snapshot();
    let metrics = fixture();
    let batch = project_metrics(&metrics, &snapshot, 42).unwrap();
    let mut offset = 0;
    for (context, metric) in metrics.metrics() {
        let original = points(metric.data.as_ref().unwrap());
        let request = request(&metric.name);
        let mut builder = InputBuilder::new(
            &request,
            &snapshot.reference.id,
            MetricsInputLimits::default(),
        );
        builder
            .consume(&batch.slice(offset, original.len()), false)
            .unwrap();
        offset += original.len();
        assert_eq!(builder.point_count, original.len());
        let reconstructed = Metrics::decode(builder.export.encode_to_vec()).unwrap();
        let actual = reconstructed.metrics().collect::<Vec<_>>();
        assert_eq!(actual.len(), original.len());
        for ((actual_context, actual_metric), bytes) in actual.into_iter().zip(original) {
            assert_eq!(
                actual_context.resource.map(Message::encode_to_vec),
                context.resource.map(Message::encode_to_vec)
            );
            assert_eq!(
                actual_context.scope.map(Message::encode_to_vec),
                context.scope.map(Message::encode_to_vec)
            );
            assert_eq!(
                actual_context.resource_schema_url,
                context.resource_schema_url
            );
            assert_eq!(actual_context.scope_schema_url, context.scope_schema_url);
            assert_eq!(actual_metric.metadata, metric.metadata);
            assert_eq!(actual_metric.description, metric.description);
            assert_eq!(
                descriptor_identity(actual_metric).unwrap(),
                descriptor_identity(metric).unwrap()
            );
            assert_eq!(points(actual_metric.data.as_ref().unwrap()), vec![bytes]);
        }
    }
    assert_eq!(offset, 8);
}
#[test]
fn point_and_encoded_context_decoded_and_cell_budgets_fail_instead_of_truncating() {
    let snapshot = snapshot();
    let batch = project_metrics(&fixture(), &snapshot, 42)
        .unwrap()
        .slice(1, 3);
    let request = request("requests");
    for limits in [
        MetricsInputLimits {
            max_points: 2,
            ..Default::default()
        },
        MetricsInputLimits {
            max_input_bytes: 1,
            ..Default::default()
        },
        MetricsInputLimits {
            max_context_bytes: 1,
            ..Default::default()
        },
        MetricsInputLimits {
            max_decoded_bytes: 1,
            ..Default::default()
        },
        MetricsInputLimits {
            max_message_bytes: 1,
            ..Default::default()
        },
    ] {
        let mut builder = InputBuilder::new(&request, &snapshot.reference.id, limits);
        assert_eq!(
            builder.consume(&batch, false),
            Err(MetricsInputError::BudgetExceeded)
        );
    }
    let mut builder = InputBuilder::new(
        &request,
        &snapshot.reference.id,
        MetricsInputLimits {
            max_points: 3,
            ..Default::default()
        },
    );
    builder.consume(&batch, false).unwrap();
    assert_eq!(builder.point_count, 3);
    assert_eq!(
        builder.consume(&batch.slice(0, 1), false),
        Err(MetricsInputError::BudgetExceeded)
    );
}
#[test]
fn empty_window_metadata_keeps_all_distinct_annotations_and_contexts_and_enforces_full_row_budget()
{
    let snapshot = snapshot();
    let metrics = fixture();
    let batch = project_metrics(&metrics, &snapshot, 42)
        .unwrap()
        .slice(1, 3);
    let request = request("requests");
    let mut builder = InputBuilder::new(
        &request,
        &snapshot.reference.id,
        MetricsInputLimits::default(),
    );
    builder.consume(&batch, true).unwrap();
    assert_eq!(builder.metadata_rows, 3);
    assert_eq!(builder.export.resource_metrics.len(), 1);
    assert_eq!(builder.point_count, 0);
    let mut changed = metrics.message().clone();
    changed.resource_metrics[0].scope_metrics[0].metrics[1].description =
        "changed annotations".into();
    let changed = Metrics::decode(changed.encode_to_vec()).unwrap();
    let other = project_metrics(&changed, &snapshot, 43)
        .unwrap()
        .slice(1, 3);
    builder.consume(&other, true).unwrap();
    assert_eq!(builder.metadata_rows, 6);
    assert_eq!(builder.export.resource_metrics.len(), 2);
    assert!(builder.export.resource_metrics.iter().all(|resource| {
        resource.scope_metrics.iter().all(|scope| {
            scope
                .metrics
                .iter()
                .all(|metric| points(metric.data.as_ref().unwrap()).is_empty())
        })
    }));
    for limits in [
        MetricsInputLimits {
            max_metadata_rows: 2,
            ..Default::default()
        },
        MetricsInputLimits {
            max_metadata_bytes: 1,
            ..Default::default()
        },
    ] {
        assert_eq!(
            InputBuilder::new(&request, &snapshot.reference.id, limits).consume(&batch, true),
            Err(MetricsInputError::BudgetExceeded)
        );
    }
}
#[test]
fn absence_and_empty_context_messages_are_preserved() {
    let snapshot = snapshot();
    let request = request("empty-context");
    let metric = Metric {
        name: request.metric_name.clone(),
        data: Some(Data::Gauge(Gauge {
            data_points: vec![NumberDataPoint {
                time_unix_nano: 5,
                value: Some(Value::AsInt(1)),
                ..Default::default()
            }],
        })),
        ..Default::default()
    };
    let empty = export(vec![metric]);
    let mut present = empty.message().clone();
    present.resource_metrics[0].resource = Some(Resource::default());
    present.resource_metrics[0].scope_metrics[0].scope = Some(InstrumentationScope::default());
    let present = Metrics::decode(present.encode_to_vec()).unwrap();
    let mut builder = InputBuilder::new(
        &request,
        &snapshot.reference.id,
        MetricsInputLimits::default(),
    );
    builder
        .consume(&project_metrics(&empty, &snapshot, 1).unwrap(), false)
        .unwrap();
    builder
        .consume(&project_metrics(&present, &snapshot, 1).unwrap(), false)
        .unwrap();
    assert!(builder.export.resource_metrics[0].resource.is_none());
    assert!(builder.export.resource_metrics[1].resource.is_some());
    assert!(
        builder.export.resource_metrics[0].scope_metrics[0]
            .scope
            .is_none()
    );
    assert!(
        builder.export.resource_metrics[1].scope_metrics[0]
            .scope
            .is_some()
    );
}
fn replace(batch: &RecordBatch, name: &str, value: Arc<dyn Array>) -> RecordBatch {
    let mut columns = batch.columns().to_vec();
    columns[batch.schema().index_of(name).unwrap()] = value;
    RecordBatch::try_new(batch.schema(), columns).unwrap()
}
#[test]
fn corrupt_native_fields_nulls_and_malformed_or_populated_descriptor_proto_fail_closed() {
    let snapshot = snapshot();
    let batch = project_metrics(&fixture(), &snapshot, 42)
        .unwrap()
        .slice(1, 1);
    let request = request("requests");
    let corrupt = [
        replace(&batch, "family", Arc::new(Int32Array::from(vec![0]))),
        replace(&batch, "flags", Arc::new(UInt32Array::from(vec![99]))),
        replace(
            &batch,
            "value_int",
            Arc::new(Int64Array::from(vec![Some(4)])),
        ),
        replace(
            &batch,
            "point_proto",
            Arc::new(BinaryArray::from(vec![None::<&[u8]>])),
        ),
        replace(
            &batch,
            "resource_proto",
            Arc::new(BinaryArray::from(vec![Some(&[0xff][..])])),
        ),
        replace(&batch, "unit", Arc::new(StringArray::from(vec!["wrong"]))),
        replace(
            &batch,
            "metric_descriptor_proto",
            Arc::new(BinaryArray::from(vec![Some(
                fixture().message().resource_metrics[0].scope_metrics[0].metrics[1]
                    .encode_to_vec()
                    .as_slice(),
            )])),
        ),
    ];
    for batch in corrupt {
        assert_eq!(
            InputBuilder::new(&request, &snapshot.reference.id, Default::default())
                .consume(&batch, false),
            Err(MetricsInputError::Corrupt)
        );
    }
}
#[test]
fn expired_deadlines_and_mismatched_snapshot_bindings_fail_closed() {
    let snapshot = snapshot();
    let mut request = request("requests");
    request.deadline = Instant::now() - Duration::from_secs(1);
    let batch = project_metrics(&fixture(), &snapshot, 42)
        .unwrap()
        .slice(1, 1);
    assert_eq!(request.validate(), Err(MetricsInputError::DeadlineExceeded));
    assert_eq!(
        InputBuilder::new(&request, &snapshot.reference.id, Default::default())
            .consume(&batch, false),
        Err(MetricsInputError::DeadlineExceeded)
    );
    let expected = binding(&snapshot);
    expected.validate(&snapshot).unwrap();
    let mut wrong = expected.clone();
    wrong.sink_id = SinkId(Uuid::new_v4());
    assert_eq!(wrong.validate(&snapshot), Err(MetricsInputError::NotFound));
    wrong = expected.clone();
    wrong.table_id = TableId(Uuid::new_v4());
    assert_eq!(wrong.validate(&snapshot), Err(MetricsInputError::NotFound));
    wrong = expected;
    wrong.installation.installation_id = "inst_other".into();
    assert_eq!(wrong.validate(&snapshot), Err(MetricsInputError::NotFound));
}
#[test]
fn millisecond_windows_are_inclusive_without_overflow_or_silent_unsigned_loss() {
    let deadline = Instant::now() + Duration::from_secs(10);
    let request = MetricsInputRequest::from_milliseconds("x".into(), -1, 2, deadline).unwrap();
    assert_eq!(
        (request.start_time_unix_nanos, request.end_time_unix_nanos),
        (0, 3_000_000)
    );
    let empty = MetricsInputRequest::from_milliseconds("x".into(), -10, -1, deadline).unwrap();
    assert_eq!(
        (empty.start_time_unix_nanos, empty.end_time_unix_nanos),
        (0, 0)
    );
    assert!(
        MetricsInputRequest::from_milliseconds(
            "x".into(),
            0,
            (u64::MAX / 1_000_000) as i64,
            deadline
        )
        .is_err()
    );
    assert!(MetricsInputRequest::from_milliseconds("x".into(), 1, 0, deadline).is_err());
}
#[test]
fn native_name_sink_and_end_time_kernels_precede_n_plus_one_limits() {
    let sink = SinkId(Uuid::new_v4());
    let sink_text = sink.to_string();
    let mut request = request("requests");
    request.start_time_unix_nanos = 100;
    request.end_time_unix_nanos = 300;
    let rows = StructArray::from_fields(&[
        (
            "sink_id",
            VarBinArray::from(vec![
                sink_text.as_str(),
                sink_text.as_str(),
                sink_text.as_str(),
                "other",
                sink_text.as_str(),
            ])
            .into_array(),
        ),
        (
            "metric_name",
            VarBinArray::from(vec![
                "requests", "requests", "requests", "requests", "other",
            ])
            .into_array(),
        ),
        (
            "time_unix_nano",
            PrimitiveArray::from_iter([99_u64, 100, 300, 150, 150]).into_array(),
        ),
    ])
    .unwrap()
    .into_array();
    let session = VortexSession::empty();
    let mut context = session.create_execution_ctx();
    for (metadata, expected) in [
        (false, vec![false, true, false, false, false]),
        (true, vec![true, true, true, false, false]),
    ] {
        let options = scan_options(
            &request,
            &sink,
            MetricsInputLimits {
                max_points: 2,
                max_metadata_rows: 7,
                ..Default::default()
            },
            metadata,
        )
        .unwrap();
        assert_eq!(options.limit, Some(if metadata { 8 } else { 3 }));
        assert_eq!(options.batch_rows, Some(128));
        let filter = options.filter.unwrap().to_vortex(&session).unwrap();
        let actual = rows
            .clone()
            .apply(&filter)
            .unwrap()
            .execute::<BoolArray>(&mut context)
            .unwrap();
        assert_eq!(
            actual.to_bit_buffer(),
            BoolArray::from_iter(expected).to_bit_buffer()
        );
        assert_eq!(
            options.columns.unwrap().contains(&"point_proto".into()),
            !metadata
        );
    }
}

#[test]
fn numeric_ieee_bits_and_stale_empty_values_survive_complete_input() {
    let snapshot = snapshot();
    let metric = Metric {
        name: "float".into(),
        data: Some(Data::Gauge(Gauge {
            data_points: vec![
                NumberDataPoint {
                    time_unix_nano: 1,
                    value: Some(Value::AsDouble(-0.0)),
                    ..Default::default()
                },
                NumberDataPoint {
                    time_unix_nano: 2,
                    value: Some(Value::AsDouble(f64::from_bits(0x7ff8_0000_0000_0001))),
                    ..Default::default()
                },
                NumberDataPoint {
                    time_unix_nano: 3,
                    value: Some(Value::AsDouble(f64::INFINITY)),
                    ..Default::default()
                },
                NumberDataPoint {
                    time_unix_nano: 4,
                    flags: DataPointFlags::NoRecordedValueMask as u32,
                    ..Default::default()
                },
            ],
        })),
        ..Default::default()
    };
    let original = points(metric.data.as_ref().unwrap());
    let batch = project_metrics(&export(vec![metric]), &snapshot, 42).unwrap();
    let request = request("float");
    let mut builder = InputBuilder::new(&request, &snapshot.reference.id, Default::default());
    builder.consume(&batch, false).unwrap();
    let actual = builder
        .export
        .resource_metrics
        .iter()
        .flat_map(|resource| resource.scope_metrics.iter())
        .flat_map(|scope| scope.metrics.iter())
        .flat_map(|metric| points(metric.data.as_ref().unwrap()))
        .collect::<Vec<_>>();
    assert_eq!(actual, original);
}

#[test]
fn worker_lower_limits_and_columnar_batch_override_are_validated() {
    let mut limits = MetricsInputLimits {
        max_points: 20_000,
        max_input_bytes: 8 * MIB,
        max_metadata_rows: 20_000,
        max_metadata_bytes: 8 * MIB,
        batch_rows: 64,
        ..Default::default()
    };
    limits.validate().unwrap();
    limits.batch_rows = 0;
    assert_eq!(limits.validate(), Err(MetricsInputError::Invalid));
    limits.batch_rows = 257;
    assert_eq!(limits.validate(), Err(MetricsInputError::Invalid));
}
