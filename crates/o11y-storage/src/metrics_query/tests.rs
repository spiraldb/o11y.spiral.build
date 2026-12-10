use crate::expression::DecodeVortex;

use super::*;
use crate::metrics_projection::tests::export;
use crate::{
    metrics_projection::tests::{fixture, snapshot},
    project_metrics,
};
use o11y_telemetry::otlp::metrics::v1::{Gauge, Metric, NumberDataPoint, metric::Data};
use std::time::Duration;
use uuid::Uuid;
use vortex_array::{
    IntoArray, VortexSessionExecute,
    arrays::bool::BoolArrayExt,
    arrays::{BoolArray, PrimitiveArray, StructArray, VarBinArray},
};
use vortex_expr::ArrayExprExt as _;
use vortex_session::VortexSession;

fn request(selection: MetricSelection) -> SearchMetricsRequest {
    SearchMetricsRequest {
        selection,
        start_time_unix_nanos: 100,
        end_time_unix_nanos: 300,
        service_name: Some("checkout".into()),
        max_points: 2,
        max_response_bytes: 64 * 1024,
        deadline: Instant::now() + Duration::from_secs(10),
    }
}
fn result() -> SearchMetricsResult {
    SearchMetricsResult {
        table_id: TableId(Uuid::new_v4()),
        version_id: VersionId(Uuid::new_v4()),
        points: vec![],
        truncation: None,
    }
}

#[test]
fn actual_public_name_series_time_service_and_sink_kernels_precede_limit() {
    let sink = SinkId(Uuid::new_v4());
    let sink_text = sink.to_string();
    let key = b"o11y/otel-series/v1\0typed".to_vec();
    let array = StructArray::from_fields(&[
        (
            "sink_id",
            VarBinArray::from(vec![
                sink_text.as_str(),
                sink_text.as_str(),
                sink_text.as_str(),
                sink_text.as_str(),
                "other",
                sink_text.as_str(),
                sink_text.as_str(),
            ])
            .into_array(),
        ),
        (
            "metric_name",
            VarBinArray::from(vec![
                "requests", "requests", "requests", "requests", "requests", "requests", "other",
            ])
            .into_array(),
        ),
        (
            "series_key",
            VarBinArray::from(vec![
                key.clone(),
                key.clone(),
                key.clone(),
                key.clone(),
                key.clone(),
                key.clone(),
                vec![0],
            ])
            .into_array(),
        ),
        (
            "time_unix_nano",
            PrimitiveArray::from_iter([99_u64, 100, 299, 300, 200, 200, 200]).into_array(),
        ),
        (
            "service_name",
            VarBinArray::from(vec![
                "checkout", "checkout", "checkout", "checkout", "checkout", "other", "checkout",
            ])
            .into_array(),
        ),
    ])
    .unwrap()
    .into_array();
    let session = VortexSession::empty();
    let mut ctx = session.create_execution_ctx();
    for selection in [
        MetricSelection::Name("requests".into()),
        MetricSelection::SeriesKey(key),
    ] {
        let options = scan_options(&request(selection), &sink).unwrap();
        assert_eq!(options.limit, Some(3));
        let expression = options.filter.unwrap().to_vortex(&session).unwrap();
        let actual = array
            .clone()
            .apply(&expression)
            .unwrap()
            .execute::<BoolArray>(&mut ctx)
            .unwrap();
        assert_eq!(
            actual.to_bit_buffer(),
            BoolArray::from_iter([false, true, true, false, false, false, false]).to_bit_buffer()
        );
    }
}
#[test]
fn point_limits_and_bytes_report_explicit_incompleteness_without_accumulation() {
    let batch = project_metrics(&fixture(), &snapshot(), 42).unwrap();
    let request = request(MetricSelection::Name("requests".into()));
    let mut first = result();
    let mut bytes = OVERHEAD;
    assert!(consume_batch(&mut first, &batch, &request, &mut bytes).unwrap());
    assert_eq!(first.points.len(), 2);
    assert_eq!(first.truncation, Some(MetricSearchLimit::Points));
    assert_eq!(first.points[1].value_int, Some(9_007_199_254_740_993));
    assert_eq!(first.points[1].value_double, None);
    let mut full = result();
    let mut bytes = OVERHEAD;
    let mut request = request;
    request.max_points = 100;
    assert!(!consume_batch(&mut full, &batch, &request, &mut bytes).unwrap());
    assert_eq!(full.points.len(), 8);
    assert_eq!(full.truncation, None);
    assert_eq!(full.points[1].series_key, full.points[2].series_key);
    assert_eq!(full.points[1].value_int, full.points[2].value_int);
    let mut bounded = result();
    let mut bytes = OVERHEAD;
    request.max_response_bytes = OVERHEAD;
    assert!(consume_batch(&mut bounded, &batch, &request, &mut bytes).unwrap());
    assert!(bounded.points.is_empty());
    assert_eq!(bounded.truncation, Some(MetricSearchLimit::ResponseBytes));
}
#[test]
fn request_bounds_deadline_and_corrupt_required_cells_fail_closed() {
    let mut r = request(MetricSelection::Name("requests".into()));
    r.validate().unwrap();
    r.start_time_unix_nanos = r.end_time_unix_nanos;
    assert_eq!(r.validate(), Err(DomainError::Invalid));
    r.start_time_unix_nanos = 1;
    r.selection = MetricSelection::SeriesKey(vec![1]);
    assert_eq!(r.validate(), Err(DomainError::Invalid));
    r.selection = MetricSelection::Name("x".into());
    r.max_points = 1001;
    assert_eq!(r.validate(), Err(DomainError::Invalid));
    r.max_points = 1;
    r.deadline = Instant::now() - Duration::from_secs(1);
    assert_eq!(r.validate(), Err(DomainError::DeadlineExceeded));
    let batch = project_metrics(&fixture(), &snapshot(), 42).unwrap();
    let schema = batch.schema();
    let mut columns = batch.columns().to_vec();
    let index = schema.index_of("point_proto").unwrap();
    columns[index] = std::sync::Arc::new(BinaryArray::from(vec![None::<&[u8]>; batch.num_rows()]));
    let corrupt = RecordBatch::try_new(schema, columns).unwrap();
    assert_eq!(
        MetricBatch::new(&corrupt).unwrap().response_bytes(0),
        Err(DomainError::Unavailable)
    );
    let mut bytes = OVERHEAD;
    assert_eq!(
        consume_batch(&mut result(), &batch, &r, &mut bytes),
        Err(DomainError::DeadlineExceeded)
    );
}

#[test]
fn raw_search_preserves_stale_missing_values_and_ignored_gauge_start() {
    let metric = Metric {
        name: "stale".into(),
        data: Some(Data::Gauge(Gauge {
            data_points: vec![NumberDataPoint {
                start_time_unix_nano: 99,
                time_unix_nano: 2,
                flags: 1,
                ..Default::default()
            }],
        })),
        ..Default::default()
    };
    let batch = project_metrics(&export(vec![metric]), &snapshot(), 0).unwrap();
    let mut output = result();
    let mut bytes = OVERHEAD;
    assert!(
        !consume_batch(
            &mut output,
            &batch,
            &request(MetricSelection::Name("stale".into())),
            &mut bytes
        )
        .unwrap()
    );
    assert_eq!(output.points[0].value_int, None);
    assert_eq!(output.points[0].value_double, None);
    assert_eq!(output.points[0].flags, 1);
    assert_eq!(output.points[0].start_time_unix_nano, 99);
}
