use crate::expression::test_session;
use arrow_array::{
    Array, BinaryArray, Float64Array, Int64Array, ListArray, StructArray, TimestampNanosecondArray,
    UInt64Array,
};
use o11y_model::{ProcessingRevision, SignalDestination, TableId};
use o11y_telemetry::otlp::{
    collector::metrics::v1::ExportMetricsServiceRequest,
    common::v1::{AnyValue, KeyValue, any_value},
    metrics::v1::{
        ResourceMetrics, ScopeMetrics, exponential_histogram_data_point::Buckets,
        summary_data_point::ValueAtQuantile,
    },
};
use o11y_telemetry::otlp::{common::v1::InstrumentationScope, resource::v1::Resource};
use spiral::{Client, IntoArrowStream};
use uuid::Uuid;
use vortex_array::VortexSessionExecute;
use vortex_arrow::ArrowSessionExt;
use vortex_arrow::ExecuteArrowExt as _;

use super::*;
use crate::{SpiralMetricsWriter, traces::tests::snapshot as traces_snapshot};

pub(crate) fn snapshot() -> SinkSnapshot {
    let mut sink = traces_snapshot();
    sink.destinations.push(SignalDestination {
        signal: Signal::Metrics,
        table_id: TableId(Uuid::new_v4()),
        processing: ProcessingRevision {
            schema: Uuid::new_v4(),
            processor: Uuid::new_v4(),
        },
    });
    sink
}
pub(crate) fn fixture() -> Metrics {
    Metrics::decode(include_bytes!("../../../../fixtures/otel/metrics.pb").to_vec()).unwrap()
}
pub(crate) fn export(metrics: Vec<Metric>) -> Metrics {
    Metrics::decode(
        ExportMetricsServiceRequest {
            resource_metrics: vec![ResourceMetrics {
                scope_metrics: vec![ScopeMetrics {
                    metrics,
                    ..Default::default()
                }],
                ..Default::default()
            }],
        }
        .encode_to_vec(),
    )
    .unwrap()
}
fn array<'a, T: 'static>(batch: &'a RecordBatch, name: &str) -> &'a T {
    batch
        .column_by_name(name)
        .unwrap()
        .as_any()
        .downcast_ref()
        .unwrap()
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
fn official_all_family_fixture_roundtrips_every_point_and_context_with_native_lists() {
    let metrics = fixture();
    let batch = project_metrics(&metrics, &snapshot(), 42).unwrap();
    assert_eq!(batch.num_rows(), 8);
    let clock = array::<UInt64Array>(&batch, "time_unix_nano");
    let native = array::<TimestampNanosecondArray>(&batch, "timestamp");
    assert_eq!(native.value(0), i64::try_from(clock.value(0)).unwrap());
    let mut index = 0;
    for (ctx, metric) in metrics.metrics() {
        for original in points(metric.data.as_ref().unwrap()) {
            assert_eq!(
                array::<BinaryArray>(&batch, "point_proto").value(index),
                original
            );
            let descriptor = Metric::decode(
                array::<BinaryArray>(&batch, "metric_descriptor_proto").value(index),
            )
            .unwrap();
            assert_eq!(descriptor.name, metric.name);
            assert_eq!(descriptor.metadata, metric.metadata);
            assert_eq!(
                descriptor_identity(&descriptor).unwrap(),
                descriptor_identity(metric).unwrap()
            );
            assert!(points(descriptor.data.as_ref().unwrap()).is_empty());
            assert_eq!(
                array::<BinaryArray>(&batch, "resource_proto").value(index),
                ctx.resource.unwrap().encode_to_vec()
            );
            assert_eq!(
                array::<BinaryArray>(&batch, "scope_proto").value(index),
                ctx.scope.unwrap().encode_to_vec()
            );
            index += 1;
        }
    }
    assert_eq!(
        array::<Int64Array>(&batch, "value_int").value(1),
        9_007_199_254_740_993
    );
    assert!(
        array::<Float64Array>(&batch, "value_double")
            .value(0)
            .is_infinite()
    );
    assert_eq!(
        array::<BinaryArray>(&batch, "series_key").value(1),
        array::<BinaryArray>(&batch, "series_key").value(2)
    );
    let buckets = array::<ListArray>(&batch, "bucket_counts");
    assert!(buckets.is_null(0));
    assert_eq!(
        buckets
            .value(4)
            .as_any()
            .downcast_ref::<UInt64Array>()
            .unwrap()
            .values()
            .as_ref(),
        &[1, 2, 3]
    );
    assert_eq!(
        array::<ListArray>(&batch, "positive_bucket_counts")
            .value(6)
            .as_any()
            .downcast_ref::<UInt64Array>()
            .unwrap()
            .values()
            .as_ref(),
        &[2, 3]
    );
    assert_eq!(
        array::<ListArray>(&batch, "quantiles")
            .value(7)
            .as_any()
            .downcast_ref::<Float64Array>()
            .unwrap()
            .values()
            .as_ref(),
        &[0.5, 0.99]
    );
    assert_eq!(vortex_roundtrip(&batch), batch);
    // The public SDK preserves Arrow nullable lists unchanged in its owned write-input stream.
    let input = batch.clone().into_write_input().unwrap();
    assert_eq!(input.schema(), metrics_schema());
    assert_eq!(
        input.into_arrow_stream().unwrap().next().unwrap().unwrap(),
        batch
    );
}
#[test]
fn exact_float_bits_numeric_types_duplicates_and_nullable_empty_distributions() {
    let values = [
        Value::AsInt(i64::MIN),
        Value::AsDouble(f64::from_bits(0x7ff8_0000_0000_0042)),
        Value::AsDouble(-0.0),
    ];
    let mut metrics = vec![Metric {
        name: "value".into(),
        data: Some(Data::Gauge(Gauge {
            data_points: values
                .iter()
                .chain(values.iter())
                .map(|v| NumberDataPoint {
                    time_unix_nano: 1,
                    value: Some(*v),
                    ..Default::default()
                })
                .collect(),
        })),
        ..Default::default()
    }];
    metrics.push(Metric {
        name: "hist".into(),
        data: Some(Data::Histogram(Histogram {
            aggregation_temporality: 1,
            data_points: vec![HistogramDataPoint {
                time_unix_nano: 1,
                ..Default::default()
            }],
        })),
        ..Default::default()
    });
    metrics.push(Metric {
        name: "exp".into(),
        data: Some(Data::ExponentialHistogram(ExponentialHistogram {
            aggregation_temporality: 2,
            data_points: vec![ExponentialHistogramDataPoint {
                time_unix_nano: 1,
                scale: i32::MIN,
                positive: Some(Buckets::default()),
                ..Default::default()
            }],
        })),
        ..Default::default()
    });
    let batch = project_metrics(&export(metrics), &snapshot(), 3).unwrap();
    let batch = vortex_roundtrip(&batch);
    assert_eq!(batch.num_rows(), 8);
    assert_eq!(array::<Int64Array>(&batch, "value_int").value(0), i64::MIN);
    assert!(array::<Float64Array>(&batch, "value_double").is_null(0));
    assert_eq!(
        array::<Float64Array>(&batch, "value_double")
            .value(1)
            .to_bits(),
        0x7ff8_0000_0000_0042
    );
    assert_eq!(
        array::<Float64Array>(&batch, "value_double")
            .value(2)
            .to_bits(),
        (-0.0_f64).to_bits()
    );
    let keys = array::<BinaryArray>(&batch, "series_key");
    for i in 1..6 {
        assert_eq!(keys.value(0), keys.value(i));
    }
    let lists = array::<ListArray>(&batch, "positive_bucket_counts");
    assert!(lists.is_valid(7));
    assert!(lists.value(7).is_empty());
    assert!(array::<ListArray>(&batch, "negative_bucket_counts").is_null(7));
    assert!(array::<ListArray>(&batch, "bucket_counts").is_valid(6));
    assert!(
        array::<ListArray>(&batch, "bucket_counts")
            .value(6)
            .is_empty()
    );
}
#[test]
fn invalid_protocol_values_and_unknown_temporality_fail_closed() {
    let valid = NumberDataPoint {
        time_unix_nano: 2,
        value: Some(Value::AsInt(1)),
        ..Default::default()
    };
    for point in [
        NumberDataPoint {
            value: None,
            ..valid.clone()
        },
        NumberDataPoint {
            time_unix_nano: 0,
            ..valid.clone()
        },
        NumberDataPoint {
            exemplars: vec![Exemplar {
                time_unix_nano: 1,
                ..Default::default()
            }],
            ..valid.clone()
        },
    ] {
        assert_eq!(
            project_metrics(
                &export(vec![Metric {
                    name: "x".into(),
                    data: Some(Data::Gauge(Gauge {
                        data_points: vec![point]
                    })),
                    ..Default::default()
                }]),
                &snapshot(),
                0
            )
            .unwrap_err(),
            StorageError::Invalid
        );
    }
    for temporality in [0, 3, -1] {
        assert!(
            project_metrics(
                &export(vec![Metric {
                    name: "x".into(),
                    data: Some(Data::Sum(Sum {
                        aggregation_temporality: temporality,
                        data_points: vec![valid.clone()],
                        ..Default::default()
                    })),
                    ..Default::default()
                }]),
                &snapshot(),
                0
            )
            .is_err()
        );
    }
    for point in [
        HistogramDataPoint {
            time_unix_nano: 1,
            count: 4,
            bucket_counts: vec![1, 2],
            explicit_bounds: vec![1.0],
            ..Default::default()
        },
        HistogramDataPoint {
            time_unix_nano: 1,
            count: 2,
            bucket_counts: vec![1, 0, 1],
            explicit_bounds: vec![1.0, 1.0],
            ..Default::default()
        },
        HistogramDataPoint {
            time_unix_nano: 1,
            count: 1,
            bucket_counts: vec![u64::MAX, 2],
            explicit_bounds: vec![1.0],
            ..Default::default()
        },
    ] {
        assert!(
            Point::Histogram(&point)
                .validate(MetricFamily::Histogram)
                .is_err()
        );
    }
    // Ordered infinite bounds are representable; NaN is not an ordered boundary.
    assert!(
        Point::Histogram(&HistogramDataPoint {
            time_unix_nano: 1,
            count: 0,
            bucket_counts: vec![0, 0, 0],
            explicit_bounds: vec![f64::NEG_INFINITY, f64::INFINITY],
            ..Default::default()
        })
        .validate(MetricFamily::Histogram)
        .is_ok()
    );
    assert!(
        Point::Exponential(&ExponentialHistogramDataPoint {
            time_unix_nano: 1,
            count: 2,
            zero_count: 1,
            ..Default::default()
        })
        .validate(MetricFamily::ExponentialHistogram)
        .is_err()
    );
    assert!(
        Point::Summary(&SummaryDataPoint {
            time_unix_nano: 1,
            quantile_values: vec![ValueAtQuantile {
                quantile: f64::NAN,
                value: 1.0
            }],
            ..Default::default()
        })
        .validate(MetricFamily::Summary)
        .is_err()
    );
}
#[test]
fn bounded_points_context_and_identity_amplification_before_arrow_construction() {
    let p = NumberDataPoint {
        time_unix_nano: 1,
        value: Some(Value::AsInt(1)),
        ..Default::default()
    };
    let m = Metric {
        name: "x".into(),
        data: Some(Data::Gauge(Gauge {
            data_points: vec![p.clone(); 10_001],
        })),
        ..Default::default()
    };
    assert_eq!(
        project_metrics(&export(vec![m]), &snapshot(), 0).unwrap_err(),
        StorageError::Invalid
    );
    let mut m = Metric {
        name: "x".into(),
        data: Some(Data::Gauge(Gauge {
            data_points: vec![p; 100],
        })),
        ..Default::default()
    };
    m.description = "x".repeat(200_000);
    let request = export(vec![m]);
    assert!(request.raw().len() < MAX_BYTES);
    assert_eq!(
        project_metrics(&request, &snapshot(), 0).unwrap_err(),
        StorageError::Invalid
    );
    let kv = KeyValue {
        key: "duplicate".into(),
        value: Some(AnyValue {
            value: Some(any_value::Value::IntValue(1)),
        }),
        ..Default::default()
    };
    let m = Metric {
        name: "x".into(),
        data: Some(Data::Gauge(Gauge {
            data_points: vec![NumberDataPoint {
                time_unix_nano: 1,
                value: Some(Value::AsInt(1)),
                attributes: vec![kv.clone(), kv],
                ..Default::default()
            }],
        })),
        ..Default::default()
    };
    assert!(project_metrics(&export(vec![m]), &snapshot(), 0).is_err());
}
#[tokio::test]
async fn target_scope_and_empty_export_checked_without_network() {
    let snapshot = snapshot();
    let table = snapshot
        .destinations
        .iter()
        .find(|v| v.signal == Signal::Metrics)
        .unwrap()
        .table_id
        .clone();
    let client = Client::builder()
        .api_url("https://example.invalid")
        .scandal_url("https://scan.invalid")
        .build()
        .unwrap();
    let writer = SpiralMetricsWriter::new(
        client.project("owned").unwrap(),
        "main".into(),
        "points".into(),
        snapshot.installation.clone(),
        table,
    )
    .unwrap();
    writer.publish(&snapshot, &export(vec![])).await.unwrap();
    let mut foreign = snapshot.clone();
    foreign.installation.installation_id = o11y_model::ClientId::from("inst_other");
    assert_eq!(
        writer.validate_snapshot(&foreign),
        Err(StorageError::NotFound)
    );
    let mut rebound = snapshot;
    rebound
        .destinations
        .iter_mut()
        .find(|v| v.signal == Signal::Metrics)
        .unwrap()
        .table_id = TableId(Uuid::new_v4());
    assert_eq!(
        writer.validate_snapshot(&rebound),
        Err(StorageError::NotFound)
    );
}

#[test]
fn repeated_resource_identity_amplification_is_bounded_and_context_presence_preserved() {
    let metric = Metric {
        name: "x".into(),
        data: Some(Data::Gauge(Gauge {
            data_points: vec![NumberDataPoint {
                time_unix_nano: 1,
                value: Some(Value::AsInt(1)),
                ..Default::default()
            }],
        })),
        ..Default::default()
    };
    let absent = export(vec![metric]);
    let mut present = absent.message().clone();
    present.resource_metrics[0].resource = Some(Resource::default());
    present.resource_metrics[0].scope_metrics[0].scope = Some(InstrumentationScope::default());
    let present_request = Metrics::decode(present.encode_to_vec()).unwrap();
    let a = project_metrics(&absent, &snapshot(), 0).unwrap();
    let b = project_metrics(&present_request, &snapshot(), 0).unwrap();
    for name in ["resource_proto", "scope_proto"] {
        assert!(array::<BinaryArray>(&a, name).is_null(0));
        assert!(array::<BinaryArray>(&b, name).is_valid(0));
        assert!(array::<BinaryArray>(&b, name).value(0).is_empty());
    }
    present.resource_metrics[0]
        .resource
        .as_mut()
        .unwrap()
        .attributes = vec![KeyValue {
        key: "context".into(),
        value: Some(AnyValue {
            value: Some(any_value::Value::StringValue("x".repeat(200_000))),
        }),
        ..Default::default()
    }];
    let Data::Gauge(gauge) = present.resource_metrics[0].scope_metrics[0].metrics[0]
        .data
        .as_mut()
        .unwrap()
    else {
        unreachable!()
    };
    gauge.data_points = vec![gauge.data_points[0].clone(); 100];
    let amplified = Metrics::decode(present.encode_to_vec()).unwrap();
    assert!(amplified.raw().len() < MAX_BYTES);
    assert_eq!(
        project_metrics(&amplified, &snapshot(), 0).unwrap_err(),
        StorageError::Invalid
    );
}

fn vortex_roundtrip(batch: &RecordBatch) -> RecordBatch {
    let schema = batch.schema();
    let session = test_session();
    let mut ctx = session.create_execution_ctx();
    let native = session
        .arrow()
        .from_arrow_record_batch(batch.clone(), schema.as_ref())
        .unwrap();
    let target = Field::new("points", DataType::Struct(schema.fields().clone()), false);
    let arrow = native.execute_arrow(Some(&target), &mut ctx).unwrap();
    let array = arrow.as_any().downcast_ref::<StructArray>().unwrap();
    RecordBatch::try_new(schema, array.columns().to_vec()).unwrap()
}

#[test]
fn staleness_is_valid_without_a_payload_and_gauge_start_is_ignored() {
    let stale = NumberDataPoint {
        time_unix_nano: 2,
        flags: DataPointFlags::NoRecordedValueMask as u32,
        ..Default::default()
    };
    assert!(Point::Number(&stale).validate(MetricFamily::Sum).is_ok());
    let gauge = NumberDataPoint {
        start_time_unix_nano: 99,
        time_unix_nano: 2,
        value: Some(Value::AsInt(1)),
        ..Default::default()
    };
    assert!(Point::Number(&gauge).validate(MetricFamily::Gauge).is_ok());
    assert!(Point::Number(&gauge).validate(MetricFamily::Sum).is_err());
    // Ignored stale distributions/exemplars may be absent or inconsistent; retain bytes.
    let hist = HistogramDataPoint {
        time_unix_nano: 2,
        flags: 1,
        count: 99,
        bucket_counts: vec![1, 2],
        exemplars: vec![Exemplar::default()],
        ..Default::default()
    };
    assert!(
        Point::Histogram(&hist)
            .validate(MetricFamily::Histogram)
            .is_ok()
    );
    assert!(
        Point::Exponential(&ExponentialHistogramDataPoint {
            time_unix_nano: 2,
            flags: 1,
            count: 99,
            ..Default::default()
        })
        .validate(MetricFamily::ExponentialHistogram)
        .is_ok()
    );
    assert!(
        Point::Summary(&SummaryDataPoint {
            time_unix_nano: 2,
            flags: 1,
            count: 0,
            sum: 99.0,
            ..Default::default()
        })
        .validate(MetricFamily::Summary)
        .is_ok()
    );
    let metrics = export(vec![
        Metric {
            name: "stale".into(),
            data: Some(Data::Gauge(Gauge {
                data_points: vec![stale.clone(), gauge],
            })),
            ..Default::default()
        },
        Metric {
            name: "stale-hist".into(),
            data: Some(Data::Histogram(Histogram {
                aggregation_temporality: 1,
                data_points: vec![hist.clone()],
            })),
            ..Default::default()
        },
    ]);
    let batch = project_metrics(&metrics, &snapshot(), 0).unwrap();
    assert!(array::<Int64Array>(&batch, "value_int").is_null(0));
    assert!(array::<Float64Array>(&batch, "value_double").is_null(0));
    assert_eq!(
        array::<BinaryArray>(&batch, "point_proto").value(0),
        stale.encode_to_vec()
    );
    assert_eq!(
        array::<BinaryArray>(&batch, "point_proto").value(2),
        hist.encode_to_vec()
    );
}

#[test]
fn idle_summary_quantile_nan_is_a_value_not_a_missing_point() {
    // OpenMetrics summaries use NaN quantile values when no recent observations exist.
    let nan = f64::from_bits(0x7ff8_0000_0000_0042);
    let point = SummaryDataPoint {
        time_unix_nano: 2,
        count: 0,
        sum: 0.0,
        quantile_values: vec![ValueAtQuantile {
            quantile: 0.5,
            value: nan,
        }],
        ..Default::default()
    };
    let metrics = export(vec![Metric {
        name: "idle_summary".into(),
        data: Some(Data::Summary(Summary {
            data_points: vec![point.clone()],
        })),
        ..Default::default()
    }]);
    let batch = project_metrics(&metrics, &snapshot(), 3).unwrap();
    assert_eq!(
        array::<BinaryArray>(&batch, "point_proto").value(0),
        point.encode_to_vec()
    );
    let roundtrip = vortex_roundtrip(&batch);
    let values = array::<ListArray>(&roundtrip, "quantile_values").value(0);
    let values = values.as_any().downcast_ref::<Float64Array>().unwrap();
    assert_eq!(values.value(0).to_bits(), nan.to_bits());
    let mut invalid = point;
    invalid.quantile_values[0].value = -1.0;
    assert!(
        Point::Summary(&invalid)
            .validate(MetricFamily::Summary)
            .is_err()
    );
    invalid.quantile_values[0].value = nan;
    invalid.quantile_values[0].quantile = f64::NAN;
    assert!(
        Point::Summary(&invalid)
            .validate(MetricFamily::Summary)
            .is_err()
    );
}
