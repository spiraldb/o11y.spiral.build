use crate::expression::DecodeVortex;

use super::*;
use crate::expression::test_session;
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

fn request() -> DiscoverMetricsRequest {
    DiscoverMetricsRequest {
        start_time_unix_nanos: 100,
        end_time_unix_nanos: 300,
        service_name: Some("checkout".into()),
        name_prefix: Some("r%_\\雪".into()),
        max_names: 3,
        max_response_bytes: 64 * 1024,
        deadline: Instant::now() + Duration::from_secs(10),
    }
}
/// A merged aggregate batch: one row per name, then a folded row when `folded`.
fn groups(names: &[&str], folded: bool) -> RecordBatch {
    RecordBatch::try_from_iter([
        (
            NAME,
            Arc::new(StringViewArray::from_iter(
                names.iter().map(|n| Some(*n)).chain(folded.then_some(None)),
            )) as ArrayRef,
        ),
        (
            OTHER_COLUMN,
            Arc::new(BooleanArray::from_iter(
                names
                    .iter()
                    .map(|_| Some(false))
                    .chain(folded.then_some(Some(true))),
            )) as ArrayRef,
        ),
    ])
    .unwrap()
}
fn discover(batches: &[RecordBatch], request: &DiscoverMetricsRequest) -> DiscoverMetricsResult {
    let mut groups = Groups::default();
    for batch in batches {
        groups.consume(batch).unwrap();
    }
    groups.finish(request, TableId(Uuid::new_v4()), VersionId(Uuid::new_v4()))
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
    let session = test_session();
    let mut ctx = session.create_execution_ctx();
    let options = scan_options(&request(), &sink).unwrap();
    assert_eq!(options.limit, None);
    assert_eq!(options.columns.unwrap(), [NAME]);
    let Some(Emit::Aggregate(aggregate)) = options.emit else {
        panic!("discovery groups by name");
    };
    assert_eq!(aggregate.groups, [NAME]);
    assert!(aggregate.aggregates.is_empty());
    assert_eq!(aggregate.max_groups, Some(MAX_GROUPS));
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
fn names_sort_across_batches() {
    let result = discover(
        &[groups(&["z", "b"], false), groups(&["a"], false)],
        &request(),
    );
    assert_eq!(result.names, ["a", "b", "z"]);
    assert_eq!(result.truncation, None);
    assert!(discover(&[], &request()).names.is_empty());
}
#[test]
fn folded_count_and_byte_bounds_report_truncation() {
    let mut r = request();
    let folded = discover(&[groups(&["a"], true)], &r);
    assert_eq!(folded.names, ["a"]);
    assert_eq!(folded.truncation, Some(MetricDiscoveryLimit::Names));
    r.max_names = 1;
    let counted = discover(&[groups(&["b", "a"], false)], &r);
    assert_eq!(counted.names, ["a"]);
    assert_eq!(counted.truncation, Some(MetricDiscoveryLimit::Names));
    r.max_names = 3;
    r.max_response_bytes = OVERHEAD + 6 + 8;
    let sized = discover(&[groups(&["a", "b"], false)], &r);
    assert_eq!(sized.names, ["a"]);
    assert_eq!(sized.truncation, Some(MetricDiscoveryLimit::ResponseBytes));
}
#[test]
fn empty_null_and_oversized_names_fail_closed() {
    let long = "x".repeat(1025);
    for name in ["", long.as_str()] {
        assert_eq!(
            Groups::default().consume(&groups(&[name], false)),
            Err(DomainError::Unavailable)
        );
    }
    let null = RecordBatch::try_from_iter([
        (
            NAME,
            Arc::new(StringArray::from(vec![None::<&str>])) as ArrayRef,
        ),
        (
            OTHER_COLUMN,
            Arc::new(BooleanArray::from(vec![false])) as ArrayRef,
        ),
    ])
    .unwrap();
    assert_eq!(
        Groups::default().consume(&null),
        Err(DomainError::Unavailable)
    );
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
        r.max_names = value;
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
