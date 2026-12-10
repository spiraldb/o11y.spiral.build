use crate::expression::DecodeVortex;

use super::*;
use crate::metrics_projection::tests::snapshot;
use arrow_array::ArrayRef;
use std::sync::Arc;
use uuid::Uuid;
use vortex_array::{
    IntoArray, VortexSessionExecute,
    arrays::bool::BoolArrayExt,
    arrays::{BoolArray, PrimitiveArray, StructArray, VarBinArray},
};
use vortex_expr::ArrayExprExt as _;
use vortex_session::VortexSession;

fn request() -> DiscoverMetricsRequest {
    DiscoverMetricsRequest {
        start_time_unix_nanos: 100,
        end_time_unix_nanos: 300,
        service_name: Some("checkout".into()),
        name_prefix: Some("r%_\\雪".into()),
        max_definitions: 3,
        max_rows: 4,
        max_response_bytes: 64 * 1024,
        deadline: Instant::now() + Duration::from_secs(10),
    }
}
type FixtureRow<'a> = (&'a str, &'a str, i32, Option<i32>, Option<bool>);
fn batch(rows: &[FixtureRow<'_>]) -> RecordBatch {
    RecordBatch::try_from_iter([
        (
            "metric_name",
            Arc::new(StringArray::from_iter_values(rows.iter().map(|r| r.0))) as ArrayRef,
        ),
        (
            "unit",
            Arc::new(StringArray::from_iter_values(rows.iter().map(|r| r.1))) as ArrayRef,
        ),
        (
            "family",
            Arc::new(Int32Array::from_iter_values(rows.iter().map(|r| r.2))) as ArrayRef,
        ),
        (
            "aggregation_temporality",
            Arc::new(Int32Array::from_iter(rows.iter().map(|r| r.3))) as ArrayRef,
        ),
        (
            "is_monotonic",
            Arc::new(BooleanArray::from_iter(rows.iter().map(|r| r.4))) as ArrayRef,
        ),
    ])
    .unwrap()
}
fn finish(builder: Definitions) -> DiscoverMetricsResult {
    builder
        .finish(TableId(Uuid::new_v4()), VersionId(Uuid::new_v4()))
        .unwrap()
}
#[test]
fn native_literal_prefix_sink_time_service_filters_precede_n_plus_one_limit() {
    let sink = SinkId(Uuid::new_v4());
    let text = sink.to_string();
    let array = StructArray::from_fields(&[
        (
            "sink_id",
            VarBinArray::from(vec![
                text.as_str(),
                text.as_str(),
                text.as_str(),
                text.as_str(),
                "other",
                text.as_str(),
                text.as_str(),
                text.as_str(),
                text.as_str(),
            ])
            .into_array(),
        ),
        (
            "metric_name",
            VarBinArray::from(vec![
                "r%_\\雪yes",
                "r%_\\雪yes",
                "r%_\\雪\n",
                "r%_\\雪yes",
                "r%_\\雪yes",
                "r%_\\雪yes",
                "rXX_\\雪yes",
                "r%X\\雪yes",
                "r%_雪yes",
            ])
            .into_array(),
        ),
        (
            "time_unix_nano",
            PrimitiveArray::from_iter([99_u64, 100, 299, 300, 200, 200, 200, 200, 200])
                .into_array(),
        ),
        (
            "service_name",
            VarBinArray::from(vec![
                "checkout", "checkout", "checkout", "checkout", "checkout", "other", "checkout",
                "checkout", "checkout",
            ])
            .into_array(),
        ),
    ])
    .unwrap()
    .into_array();
    let session = VortexSession::empty();
    let mut ctx = session.create_execution_ctx();
    let options = scan_options(&request(), &sink).unwrap();
    assert_eq!(options.limit, Some(5));
    assert_eq!(options.batch_rows, Some(128));
    assert_eq!(options.columns.unwrap(), COLUMNS);
    let filter = options.filter.unwrap().to_vortex(&session).unwrap();
    let actual = array
        .apply(&filter)
        .unwrap()
        .execute::<BoolArray>(&mut ctx)
        .unwrap();
    assert_eq!(
        actual.to_bit_buffer(),
        BoolArray::from_iter([false, true, true, false, false, false, false, false, false])
            .to_bit_buffer()
    );
}
#[test]
fn duplicate_rows_dedup_native_tuple_and_sort_only_observed_subset() {
    let mut r = request();
    r.max_rows = 100;
    r.max_definitions = 20;
    let first = batch(&[
        ("z", "1", 0, None, None),
        ("a", "s", 1, Some(2), Some(true)),
        ("z", "1", 0, None, None),
    ]);
    let second = batch(&[
        ("a", "s", 1, Some(1), Some(false)),
        ("a", "s", 1, Some(2), Some(true)),
        ("a", "s", 2, Some(2), None),
        ("a", "s", 3, Some(1), None),
        ("a", "s", 4, None, None),
    ]);
    let mut builder = Definitions::new();
    assert!(!builder.consume(&first, &r).unwrap());
    assert!(!builder.consume(&second, &r).unwrap());
    let result = finish(builder);
    assert_eq!(result.inspected_rows, 8);
    assert_eq!(result.definitions.len(), 6);
    assert_eq!(result.truncation, None);
    assert_eq!(result.definitions[0].name, "a");
    assert_eq!(result.definitions[0].aggregation_temporality, Some(1));
    assert_eq!(result.definitions[5].name, "z");
}
#[test]
fn row_sentinel_is_not_decoded_or_counted_and_duplicate_boundary_is_honest() {
    let mut r = request();
    r.max_rows = 2;
    let mut builder = Definitions::new();
    assert!(
        !builder
            .consume(
                &batch(&[("a", "", 0, None, None), ("a", "", 0, None, None)]),
                &r
            )
            .unwrap()
    );
    assert!(
        builder
            .consume(&batch(&[("unread", "", 99, None, None)]), &r)
            .unwrap()
    );
    let result = finish(builder);
    assert_eq!(result.inspected_rows, 2);
    assert_eq!(result.definitions.len(), 1);
    assert_eq!(result.truncation, Some(MetricDiscoveryLimit::Rows));
}
#[test]
fn distinct_and_response_budgets_are_explicit_and_keep_bounded_state() {
    let mut r = request();
    r.max_definitions = 1;
    r.max_rows = 100;
    let mut builder = Definitions::new();
    assert!(
        builder
            .consume(
                &batch(&[
                    ("a", "", 0, None, None),
                    ("a", "", 0, None, None),
                    ("b", "", 0, None, None)
                ]),
                &r
            )
            .unwrap()
    );
    let result = finish(builder);
    assert_eq!(result.inspected_rows, 3);
    assert_eq!(result.truncation, Some(MetricDiscoveryLimit::Definitions));
    assert_eq!(result.definitions.len(), 1);
    r.max_definitions = 3;
    r.max_response_bytes = OVERHEAD + 256 + 6;
    let mut builder = Definitions::new();
    assert!(
        builder
            .consume(
                &batch(&[("a", "", 0, None, None), ("b", "", 0, None, None)]),
                &r
            )
            .unwrap()
    );
    let result = finish(builder);
    assert_eq!(result.inspected_rows, 2);
    assert_eq!(result.truncation, Some(MetricDiscoveryLimit::ResponseBytes));
    assert_eq!(result.definitions.len(), 1);
    let mut builder = Definitions::new();
    assert!(
        builder
            .consume(&batch(&[("a", &"x".repeat(300_000), 0, None, None)]), &r)
            .unwrap()
    );
    assert!(builder.keys.is_empty());
}
#[test]
fn malformed_native_shapes_required_nulls_and_unknown_enums_fail_closed() {
    for row in [
        ("a", "", 99, None, None),
        ("a", "", 0, Some(1), None),
        ("a", "", 1, Some(0), Some(true)),
        ("a", "", 1, Some(2), None),
        ("a", "", 2, Some(2), Some(false)),
        ("a", "", 4, Some(2), None),
        ("", "", 0, None, None),
    ] {
        assert_eq!(
            Definitions::new().consume(&batch(&[row]), &request()),
            Err(DomainError::Unavailable)
        );
    }
    let good = batch(&[("a", "", 0, None, None)]);
    for name in ["metric_name", "unit", "family"] {
        let arrays = good
            .schema()
            .fields()
            .iter()
            .zip(good.columns())
            .map(|(field, array)| {
                let value = if field.name() == name {
                    arrow_array::new_null_array(field.data_type(), 1)
                } else {
                    array.clone()
                };
                (field.name().clone(), value)
            })
            .collect::<Vec<_>>();
        let invalid = RecordBatch::try_from_iter(arrays).unwrap();
        assert_eq!(
            Definitions::new().consume(&invalid, &request()),
            Err(DomainError::Unavailable)
        );
    }
}
#[test]
fn request_scope_limits_and_deadline_fail_before_scan() {
    let mut r = request();
    r.validate().unwrap();
    r.end_time_unix_nanos = r.start_time_unix_nanos;
    assert_eq!(r.validate(), Err(DomainError::Invalid));
    r = request();
    r.end_time_unix_nanos = r.start_time_unix_nanos + 7 * 24 * 3600 * 1_000_000_000 + 1;
    assert_eq!(r.validate(), Err(DomainError::Invalid));
    for value in [0, 201] {
        r = request();
        r.max_definitions = value;
        assert_eq!(r.validate(), Err(DomainError::Invalid));
    }
    r = request();
    r.name_prefix = Some("".into());
    assert_eq!(r.validate(), Err(DomainError::Invalid));
    r = request();
    r.deadline = Instant::now();
    assert_eq!(r.validate(), Err(DomainError::DeadlineExceeded));
    let snapshot = snapshot();
    let table = snapshot
        .destinations
        .iter()
        .find(|d| d.signal == Signal::Metrics)
        .unwrap()
        .table_id
        .clone();
    assert!(validate_binding(&snapshot, &snapshot.installation, &table).is_ok());
    assert_eq!(
        validate_binding(&snapshot, &snapshot.installation, &TableId(Uuid::new_v4())),
        Err(DomainError::NotFound)
    );
    let mut foreign = snapshot.installation.clone();
    foreign.organization_id = "org_other".into();
    assert_eq!(
        validate_binding(&snapshot, &foreign, &table),
        Err(DomainError::NotFound)
    );
}
