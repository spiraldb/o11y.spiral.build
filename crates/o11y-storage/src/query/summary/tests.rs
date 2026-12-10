use std::sync::Arc;
use std::time::Duration;
use vortex_expr::ArrayExprExt as _;

use arrow_array::{ArrayRef, TimestampNanosecondArray};
use arrow_schema::Field;
use uuid::Uuid;
use vortex_array::arrays::bool::BoolArrayExt;
use vortex_array::arrays::{BoolArray, PrimitiveArray, StructArray, VarBinArray};
use vortex_array::{ArrayRef as VortexArrayRef, IntoArray, VortexSessionExecute};
use vortex_arrow::ArrowSessionExt;
use vortex_session::VortexSession;

use crate::expression::DecodeVortex;
use crate::log_timestamp;

use super::*;

fn sink() -> SinkId {
    SinkId(Uuid::parse_str("01900000-0000-7000-8000-000000000001").unwrap())
}

fn request() -> SummarizeLogsRequest {
    SummarizeLogsRequest {
        start_time_unix_nanos: 100,
        end_time_unix_nanos: 200,
        service_name: None,
        trace_id: None,
        span_id: None,
        resource_filters: vec![],
        minimum_severity: Some(9),
        exclude_own_facet_filter: false,
        body_contains: Some("payment".into()),
        attribute_filters: vec![],
        bucket_count: 4,
        deadline: Instant::now() + Duration::from_secs(20),
    }
}

/// The stored log timestamp column for these values, as a scan reads it.
fn timestamps(values: impl IntoIterator<Item = Option<i64>>) -> VortexArrayRef {
    let session = VortexSession::empty();
    let column = TimestampNanosecondArray::from_iter(values).with_timezone("UTC");
    let batch =
        RecordBatch::try_from_iter([(LOG_TIMESTAMP_COLUMN, Arc::new(column) as ArrayRef)]).unwrap();
    session
        .arrow()
        .from_arrow_record_batch(batch.clone(), batch.schema().as_ref())
        .unwrap()
        .apply(&col(LOG_TIMESTAMP_COLUMN))
        .unwrap()
}

/// Evaluate a projection over rows of (event, observed, ingested, severity), as the scan would.
fn project(expression: &Expression, rows: &[(u64, u64, u64, i32)]) -> PrimitiveArray {
    let u64s = |f: fn(&(u64, u64, u64, i32)) -> u64| {
        PrimitiveArray::from_iter(rows.iter().map(f)).into_array()
    };
    let array = StructArray::from_fields(&[
        ("time_unix_nano", u64s(|r| r.0)),
        ("observed_time_unix_nano", u64s(|r| r.1)),
        ("ingested_at_unix_nano", u64s(|r| r.2)),
        (
            "severity_number",
            PrimitiveArray::from_iter(rows.iter().map(|r| r.3)).into_array(),
        ),
        (
            LOG_TIMESTAMP_COLUMN,
            timestamps(rows.iter().map(|r| log_timestamp(r.0, r.1, r.2))),
        ),
    ])
    .unwrap()
    .into_array();
    let session = VortexSession::empty();
    array
        .apply(&expression.to_vortex(&session).unwrap())
        .unwrap()
        .execute::<PrimitiveArray>(&mut session.create_execution_ctx())
        .unwrap()
}

fn projection(options: &ScanOptions, name: &str) -> Expression {
    let named = options.projection.as_ref().unwrap();
    named
        .iter()
        .find(|n| n.name == name)
        .unwrap()
        .expression
        .clone()
}

fn groups(options: &ScanOptions) -> (Vec<String>, Option<u32>) {
    match options.emit.as_ref().unwrap() {
        Emit::Aggregate(aggregate) => (aggregate.groups.clone(), aggregate.max_groups),
        _ => panic!("aggregate emit"),
    }
}

/// A merged aggregate result: group columns, then the row count and other-row flag.
fn result(groups: Vec<(&str, ArrayRef)>, rows: &[u64], other: &[bool]) -> RecordBatch {
    let columns = groups
        .into_iter()
        .chain([
            (
                ROWS_COLUMN,
                Arc::new(UInt64Array::from(rows.to_vec())) as ArrayRef,
            ),
            (OTHER_COLUMN, Arc::new(BooleanArray::from(other.to_vec()))),
        ])
        .collect::<Vec<_>>();
    let fields = columns
        .iter()
        .map(|(name, array)| Field::new(*name, array.data_type().clone(), true))
        .collect::<Vec<_>>();
    RecordBatch::try_new(
        Arc::new(Schema::new(fields)),
        columns.into_iter().map(|(_, array)| array).collect(),
    )
    .unwrap()
}

#[test]
fn summaries_count_exactly_the_records_search_selects_inside_the_scan() {
    let mut summary = request();
    summary.service_name = Some("checkout".into());
    let search = scan_options(&summary.filter(), &sink(), &[]).unwrap();
    let volume = volume_scan_options(&summary, &sink()).unwrap();
    let facet = facet_scan_options(&summary, &sink(), "service_name").unwrap();
    for options in [&volume, &facet] {
        assert_eq!(
            options.filter.as_ref().unwrap().to_bytes().unwrap(),
            search.filter.as_ref().unwrap().to_bytes().unwrap()
        );
        assert_eq!(options.limit, None);
    }
    // Every bucket and band can be a group, so none fold into the other row.
    assert_eq!(
        groups(&volume),
        (vec![BUCKET.to_string(), BAND.to_string()], Some(28))
    );
    assert_eq!(
        groups(&facet),
        (vec!["service_name".to_string()], Some(MAX_TRACKED_VALUES))
    );
    assert_eq!(facet.columns, Some(vec!["service_name".to_string()]));
}

#[test]
fn explorer_counts_ignore_only_the_filter_on_the_grouped_field() {
    let mut request = request();
    request.exclude_own_facet_filter = true;
    request.service_name = Some("api".into());
    request.minimum_severity = Some(17);
    request.body_contains = None;
    request.resource_filters = vec![
        ResourceStringFilter {
            column_name: "attr_env".into(),
            value: "".into(),
        },
        ResourceStringFilter {
            column_name: "attr_region".into(),
            value: "us".into(),
        },
    ];
    // Baseline row, then one differing value per field, a foreign sink, and the exclusive end.
    let sink_id = sink().to_string();
    let array = StructArray::from_fields(&[
        (
            "time_unix_nano",
            PrimitiveArray::from_iter([150_u64, 150, 150, 150, 150, 150, 200]).into_array(),
        ),
        (
            "observed_time_unix_nano",
            PrimitiveArray::from_iter([0_u64; 7]).into_array(),
        ),
        (
            "ingested_at_unix_nano",
            PrimitiveArray::from_iter([0_u64; 7]).into_array(),
        ),
        (
            "severity_number",
            PrimitiveArray::from_iter([17_i32, 9, 17, 17, 17, 17, 17]).into_array(),
        ),
        (
            LOG_TIMESTAMP_COLUMN,
            timestamps([150, 150, 150, 150, 150, 150, 200].map(Some)),
        ),
        (
            "service_name",
            VarBinArray::from(vec!["api", "api", "worker", "api", "api", "api", "api"])
                .into_array(),
        ),
        (
            "attr_env",
            VarBinArray::from(vec!["", "", "", "dev", "", "", ""]).into_array(),
        ),
        (
            "attr_region",
            VarBinArray::from(vec!["us", "us", "us", "us", "eu", "us", "us"]).into_array(),
        ),
        (
            "sink_id",
            VarBinArray::from(vec![
                sink_id.as_str(),
                &sink_id,
                &sink_id,
                &sink_id,
                &sink_id,
                "foreign",
                &sink_id,
            ])
            .into_array(),
        ),
    ])
    .unwrap()
    .into_array();
    let session = VortexSession::empty();
    let matching_rows = |options: ScanOptions| {
        let expression = options.filter.unwrap().to_vortex(&session).unwrap();
        let mask = array
            .clone()
            .apply(&expression)
            .unwrap()
            .execute::<BoolArray>(&mut session.create_execution_ctx())
            .unwrap();
        mask.to_bit_buffer()
            .iter()
            .enumerate()
            .filter_map(|(row, matches)| matches.then_some(row))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        matching_rows(volume_scan_options(&request, &sink()).unwrap()),
        [0, 1]
    );
    for (column, alternative) in [("service_name", 2), ("attr_env", 3), ("attr_region", 4)] {
        assert_eq!(
            matching_rows(facet_scan_options(&request, &sink(), column).unwrap()),
            [0, alternative]
        );
    }
    request.exclude_own_facet_filter = false;
    assert_eq!(
        matching_rows(volume_scan_options(&request, &sink()).unwrap()),
        [0]
    );
    for column in ["service_name", "attr_env", "attr_region"] {
        assert_eq!(
            matching_rows(facet_scan_options(&request, &sink(), column).unwrap()),
            [0]
        );
    }
}

#[test]
fn records_count_in_the_bucket_of_their_log_timestamp() {
    let options = volume_scan_options(&request(), &sink()).unwrap();
    let buckets = project(
        &projection(&options, BUCKET),
        &[
            // Event time wins when nonzero.
            (100, 199, 199, 9),
            // Observed time is used when event time is zero.
            (0, 130, 199, 13),
            // Ingestion time is used when both OTel clocks are zero.
            (0, 0, 199, 17),
            (124, 0, 0, 0),
            (125, 0, 0, 25),
            // Before the window: the filter rejects it, and the projection must not fail.
            (0, 0, 7, 9),
        ],
    );
    assert_eq!(buckets.as_slice::<i64>(), [0, 1, 3, 0, 1, 0]);
}

#[test]
fn severity_numbers_fall_in_their_opentelemetry_range() {
    let options = volume_scan_options(&request(), &sink()).unwrap();
    let severities = [0, 1, 4, 5, 9, 12, 13, 17, 21, 24, 25, -1];
    let rows = severities.map(|s| (150, 0, 0, s));
    let bands = project(&projection(&options, BAND), &rows);
    assert_eq!(bands.as_slice::<u8>(), [0, 1, 1, 2, 3, 3, 4, 5, 6, 6, 0, 0]);
}

#[test]
fn uneven_windows_end_with_a_narrower_final_bucket() {
    let mut request = request();
    request.end_time_unix_nanos = 110;
    request.bucket_count = 6;
    // A width of two covers ten nanoseconds in five buckets, not the six requested.
    assert_eq!(request.bucket_width(), 2);
    assert_eq!(request.buckets(), 5);
    let options = volume_scan_options(&request, &sink()).unwrap();
    let buckets = project(&projection(&options, BUCKET), &[(109, 0, 0, 9)]);
    assert_eq!(buckets.as_slice::<i64>(), [4]);
}

#[test]
fn volume_groups_become_bucket_and_severity_totals() {
    let groups = |buckets: Vec<Option<i64>>, bands: Vec<Option<u8>>| {
        vec![
            (BUCKET, Arc::new(Int64Array::from(buckets)) as ArrayRef),
            (BAND, Arc::new(UInt8Array::from(bands))),
        ]
    };
    let merged = result(
        groups(
            vec![Some(0), Some(3), Some(0)],
            vec![Some(3), Some(5), Some(0)],
        ),
        &[5_000_000_000, 2, 1],
        &[false; 3],
    );
    let (buckets, severities, matched) = volume_counts(&merged, 4).unwrap();
    assert_eq!(buckets[0].info, 5_000_000_000);
    assert_eq!(buckets[0].unspecified, 1);
    assert_eq!(buckets[3].error, 2);
    assert_eq!(severities.info, 5_000_000_000);
    assert_eq!(matched, 5_000_000_003);

    // A folded group, a bucket past the window or a missing key cannot be counted.
    for invalid in [
        result(groups(vec![None], vec![None]), &[1], &[true]),
        result(groups(vec![Some(4)], vec![Some(3)]), &[1], &[false]),
        result(groups(vec![None], vec![Some(3)]), &[1], &[false]),
        result(groups(vec![Some(0)], vec![Some(7)]), &[1], &[false]),
    ] {
        assert_eq!(volume_counts(&invalid, 4), Err(DomainError::Unavailable));
    }
}

#[test]
fn facets_list_ten_values_and_count_the_rest_as_other() {
    let values = (0..12)
        .map(|v| Some(format!("service-{v:02}")))
        .chain([None])
        .collect::<Vec<_>>();
    let rows = (1..=12).chain([20]).collect::<Vec<u64>>();
    let column = || Arc::new(StringArray::from(values.clone())) as ArrayRef;
    let merged = result(vec![("service_name", column())], &rows, &[false; 13]);
    let facet = facet_counts(&merged, "service_name").unwrap();
    assert_eq!(facet.values.len(), 10);
    // Null is a stored value and counts like any other.
    assert_eq!(facet.values[0], (None, 20));
    assert_eq!(facet.values[1], (Some("service-11".into()), 12));
    // service-00 to service-02 are not listed: 1 + 2 + 3 records.
    assert_eq!(facet.other, 6);
    assert!(facet.complete);

    // Values past the counting bound fold into the scan's other row.
    let mut other = vec![false; 13];
    other[12] = true;
    let merged = result(vec![("service_name", column())], &rows, &other);
    let facet = facet_counts(&merged, "service_name").unwrap();
    assert!(!facet.complete);
    assert_eq!(facet.values[0], (Some("service-11".into()), 12));
    assert_eq!(facet.other, 20 + 1 + 2);
}

#[test]
fn validation_bounds_buckets_and_filters() {
    assert!(request().validate().is_ok());
    for change in [
        (|r: &mut SummarizeLogsRequest| r.bucket_count = 0) as fn(&mut SummarizeLogsRequest),
        |r| r.bucket_count = MAX_SUMMARY_BUCKETS + 1,
        |r| r.end_time_unix_nanos = r.start_time_unix_nanos,
        |r| r.span_id = Some([1; 8]),
    ] {
        let mut request = request();
        change(&mut request);
        assert_eq!(request.validate(), Err(DomainError::Invalid));
    }
}
