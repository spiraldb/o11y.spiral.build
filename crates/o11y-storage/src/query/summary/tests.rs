use std::sync::Arc;
use std::time::Duration;

use arrow_array::ArrayRef;
use arrow_schema::Field;
use uuid::Uuid;

use super::*;

fn sink() -> SinkId {
    SinkId(Uuid::parse_str("01900000-0000-7000-8000-000000000001").unwrap())
}

fn request() -> SummarizeLogsRequest {
    let now = Instant::now();
    SummarizeLogsRequest {
        start_time_unix_nanos: 100,
        end_time_unix_nanos: 200,
        service_name: None,
        trace_id: None,
        span_id: None,
        resource_filters: vec![],
        minimum_severity: Some(9),
        body_contains: Some("payment".into()),
        attribute_filters: vec![],
        bucket_count: 4,
        max_rows: 10,
        soft_deadline: now + Duration::from_secs(10),
        deadline: now + Duration::from_secs(20),
    }
}

fn promotion() -> ResourceStringPromotion {
    ResourceStringPromotion {
        column_name: "resource_deployment_environment".into(),
        attribute_key: "deployment.environment".into(),
    }
}

/// Rows of (event, observed, ingested, severity, service, environment).
type Row<'a> = (u64, u64, u64, i32, Option<&'a str>, Option<&'a str>);

fn batch(rows: &[Row]) -> RecordBatch {
    let columns: Vec<(&str, ArrayRef)> = vec![
        (
            "time_unix_nano",
            Arc::new(UInt64Array::from_iter_values(rows.iter().map(|r| r.0))),
        ),
        (
            "observed_time_unix_nano",
            Arc::new(UInt64Array::from_iter_values(rows.iter().map(|r| r.1))),
        ),
        (
            "ingested_at_unix_nano",
            Arc::new(UInt64Array::from_iter_values(rows.iter().map(|r| r.2))),
        ),
        (
            "severity_number",
            Arc::new(Int32Array::from_iter_values(rows.iter().map(|r| r.3))),
        ),
        (
            "service_name",
            Arc::new(StringArray::from_iter(rows.iter().map(|r| r.4))),
        ),
        (
            "resource_deployment_environment",
            Arc::new(StringArray::from_iter(rows.iter().map(|r| r.5))),
        ),
    ];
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

fn finish(accumulator: SummaryAccumulator, truncation: Option<LogSummaryLimit>) -> LogSummary {
    accumulator.finish(TableId(Uuid::nil()), VersionId(Uuid::nil()), truncation)
}

#[test]
fn summary_selects_exactly_the_records_search_selects() {
    let summary = request();
    let search = summary.filter();
    let summary_options = summary_scan_options(&summary, &sink(), &[promotion()]).unwrap();
    let search_options = scan_options(&search, &sink(), &[promotion()]).unwrap();
    assert_eq!(
        summary_options.filter.unwrap().to_bytes().unwrap(),
        search_options.filter.unwrap().to_bytes().unwrap()
    );
    assert_eq!(summary_options.limit, Some(11));
    let columns = summary_options.columns.unwrap();
    assert!(columns.contains(&"resource_deployment_environment".to_string()));
    assert!(!columns.contains(&"body_text".to_string()));
}

#[test]
fn validation_bounds_buckets_rows_and_deadlines() {
    assert!(request().validate().is_ok());
    for change in [
        (|r: &mut SummarizeLogsRequest| r.bucket_count = 0) as fn(&mut SummarizeLogsRequest),
        |r| r.bucket_count = MAX_SUMMARY_BUCKETS + 1,
        |r| r.max_rows = 0,
        |r| r.max_rows = MAX_SUMMARY_ROWS + 1,
        |r| r.soft_deadline = r.deadline + Duration::from_secs(1),
        |r| r.end_time_unix_nanos = r.start_time_unix_nanos,
        |r| r.span_id = Some([1; 8]),
    ] {
        let mut request = request();
        change(&mut request);
        assert_eq!(request.validate(), Err(DomainError::Invalid));
    }
}

#[test]
fn records_count_in_the_bucket_of_the_clock_used_for_window_filtering() {
    let request = request();
    let mut summary = SummaryAccumulator::new(&request, &[promotion()]);
    let limited = summary
        .consume(
            &batch(&[
                // Event time wins when nonzero.
                (100, 199, 199, 9, Some("checkout"), Some("prod")),
                // Observed time is used when event time is zero.
                (0, 130, 199, 13, Some("checkout"), Some("prod")),
                // Ingestion time is used when both OTel clocks are zero.
                (0, 0, 199, 17, Some("cart"), None),
                (124, 0, 0, 0, None, Some("")),
                (125, 0, 0, 25, Some("cart"), Some("prod")),
            ]),
            request.max_rows,
        )
        .unwrap();
    assert!(!limited);
    let summary = finish(summary, None);
    assert_eq!(summary.bucket_width_nanos, 25);
    assert_eq!(summary.buckets.len(), 4);
    assert_eq!(summary.buckets[0].info, 1);
    assert_eq!(summary.buckets[0].unspecified, 1);
    assert_eq!(summary.buckets[1].warn, 1);
    // Severity 25 is outside the OTel range and counts as unspecified.
    assert_eq!(summary.buckets[1].unspecified, 1);
    assert_eq!(summary.buckets[3].error, 1);
    assert_eq!(summary.severities.unspecified, 2);
    assert_eq!(summary.matched_rows, 5);
    assert_eq!(
        summary.services.values,
        vec![
            (Some("cart".into()), 2),
            (Some("checkout".into()), 2),
            (None, 1)
        ]
    );
    assert_eq!(summary.services.other, 0);
    assert!(summary.services.complete);
    // Null and the empty string are different stored values.
    assert_eq!(
        summary.resources,
        vec![(
            "resource_deployment_environment".into(),
            LogFacetCounts {
                values: vec![(Some("prod".into()), 3), (None, 1), (Some("".into()), 1)],
                other: 0,
                complete: true,
            }
        )]
    );
}

#[test]
fn uneven_windows_end_with_a_narrower_final_bucket() {
    let mut request = request();
    request.end_time_unix_nanos = 110;
    request.bucket_count = 6;
    let mut summary = SummaryAccumulator::new(&request, &[]);
    let columns = batch(&[(109, 0, 0, 9, None, None)]);
    let columns = columns.project(&[0, 1, 2, 3, 4]).unwrap();
    summary.consume(&columns, request.max_rows).unwrap();
    let summary = finish(summary, None);
    // A width of two covers ten nanoseconds in five buckets, not the six requested.
    assert_eq!(summary.bucket_width_nanos, 2);
    assert_eq!(summary.buckets.len(), 5);
    assert_eq!(summary.buckets[4].info, 1);
}

#[test]
fn the_row_bound_reports_a_partial_summary_without_extrapolating() {
    let mut request = request();
    request.max_rows = 2;
    let mut summary = SummaryAccumulator::new(&request, &[promotion()]);
    let rows = [(110, 0, 0, 9, Some("a"), None); 2];
    assert!(!summary.consume(&batch(&rows), request.max_rows).unwrap());
    assert!(
        summary
            .consume(&batch(&rows[..1]), request.max_rows)
            .unwrap()
    );
    let summary = finish(summary, Some(LogSummaryLimit::Rows));
    assert_eq!(summary.matched_rows, 2);
    assert_eq!(summary.severities.info, 2);
    assert_eq!(summary.truncation, Some(LogSummaryLimit::Rows));
}

#[test]
fn facets_list_ten_values_and_count_the_rest_as_other() {
    let mut facet = FacetAccumulator::default();
    for value in 0..12 {
        for _ in 0..=value {
            facet.add(Some(&format!("service-{value:02}")));
        }
    }
    let facet = facet.finish();
    assert_eq!(facet.values.len(), 10);
    assert_eq!(facet.values[0], (Some("service-11".into()), 12));
    // service-00 and service-01 are not listed: 1 + 2 records.
    assert_eq!(facet.other, 3);
    assert!(facet.complete);

    let mut facet = FacetAccumulator::default();
    for value in 0..=MAX_TRACKED_VALUES {
        facet.add(Some(&value.to_string()));
    }
    facet.add(Some("0"));
    let facet = facet.finish();
    assert!(!facet.complete);
    assert_eq!(facet.values[0], (Some("0".into()), 2));
    assert_eq!(facet.other, MAX_TRACKED_VALUES as u32 - 10 + 1);
}

#[test]
fn records_outside_the_window_or_with_null_clocks_fail_instead_of_miscounting() {
    let request = request();
    let mut summary = SummaryAccumulator::new(&request, &[promotion()]);
    assert_eq!(
        summary.consume(&batch(&[(200, 0, 0, 9, None, None)]), request.max_rows),
        Err(DomainError::Unavailable)
    );
    let mut summary = SummaryAccumulator::new(&request, &[promotion()]);
    let columns: Vec<ArrayRef> = vec![
        Arc::new(UInt64Array::from(vec![None::<u64>])),
        Arc::new(UInt64Array::from(vec![1_u64])),
        Arc::new(UInt64Array::from(vec![1_u64])),
        Arc::new(Int32Array::from(vec![9])),
        Arc::new(StringArray::from(vec![None::<&str>])),
        Arc::new(StringArray::from(vec![None::<&str>])),
    ];
    let nulls = RecordBatch::try_new(batch(&[]).schema(), columns).unwrap();
    assert_eq!(
        summary.consume(&nulls, request.max_rows),
        Err(DomainError::Unavailable)
    );
}
