use std::sync::Arc;

use arrow_array::ArrayRef;
use o11y_telemetry::otlp::common::v1::{AnyValue, KeyValue, any_value::Value};
use o11y_telemetry::otlp::metrics::v1::{Gauge, Histogram, Metric, Sum, metric::Data};
use o11y_telemetry::otlp::resource::v1::Resource;
use o11y_telemetry::{Context, series_identity};
use uuid::Uuid;
use vortex_array::arrays::bool::BoolArrayExt;
use vortex_array::arrays::{BoolArray, PrimitiveArray, StructArray, VarBinArray};
use vortex_array::{IntoArray, VortexSessionExecute};
use vortex_expr::ArrayExprExt as _;
use vortex_session::VortexSession;

use crate::expression::DecodeVortex;

use super::*;

const S: u64 = 1_000_000_000;

fn sink() -> SinkId {
    SinkId(Uuid::parse_str("01900000-0000-7000-8000-000000000001").unwrap())
}
fn text(key: &str, value: &str) -> KeyValue {
    KeyValue {
        key: key.into(),
        value: Some(AnyValue {
            value: Some(Value::StringValue(value.into())),
        }),
        ..Default::default()
    }
}
/// A stored series key of `requests` with a service and point attributes.
fn key(data: Data, service: &str, points: &[KeyValue]) -> Vec<u8> {
    let resource = Resource {
        attributes: vec![text("service.name", service)],
        ..Default::default()
    };
    let metric = Metric {
        name: "requests".into(),
        unit: "1".into(),
        data: Some(data),
        ..Default::default()
    };
    let context = Context {
        resource: Some(&resource),
        resource_schema_url: "",
        scope: None,
        scope_schema_url: "",
    };
    series_identity(context, &metric, points).unwrap()
}
fn counter() -> Data {
    Data::Sum(Sum {
        is_monotonic: true,
        aggregation_temporality: 2,
        ..Default::default()
    })
}
fn tag(source: SeriesTagSource, key: &str) -> SeriesTag {
    SeriesTag {
        source,
        key: key.into(),
    }
}
fn request() -> TimeseriesRequest {
    TimeseriesRequest {
        metric_name: "requests".into(),
        start_time_unix_nanos: 3_600 * S,
        end_time_unix_nanos: 7_200 * S,
        interval_nanos: Some(60 * S),
        service_name: None,
        filters: Vec::new(),
        group_by: Vec::new(),
        time_aggregation: None,
        space_aggregation: None,
        deadline: Instant::now() + Duration::from_secs(20),
    }
}
fn stats(value: f64) -> BucketStats {
    BucketStats {
        values: 1,
        value_sum: Some(value),
        value_min: Some(value),
        value_max: Some(value),
        ..Default::default()
    }
}
/// Four 10s buckets from 10s, read from a lead bucket at 0.
fn plan() -> BucketPlan {
    BucketPlan::new(10 * S, 50 * S, Some(10 * S)).unwrap()
}

#[test]
fn intervals_are_round_aligned_and_bounded() {
    // Six hours: 1m gives 361 buckets after alignment, so the server picks 2m.
    let auto = BucketPlan::new(3_605 * S, 25_205 * S, None).unwrap();
    assert_eq!(auto.interval, 120 * S);
    assert_eq!(auto.start, 3_600 * S);
    // Alignment can add a bucket.
    assert_eq!(auto.buckets, 181);
    assert_eq!((auto.lead, auto.scan_start()), (1, 3_480 * S));
    // Automatic buckets are never finer than the 60s default export interval.
    let short = BucketPlan::new(0, 900 * S, None).unwrap();
    assert_eq!((short.interval, short.buckets), (60 * S, 15));
    // Seven days fit in 1h buckets (168).
    let week = BucketPlan::new(0, 7 * 86_400 * S, None).unwrap();
    assert_eq!((week.interval, week.buckets), (3_600 * S, 168));
    // A first bucket at the epoch has no lead bucket.
    assert_eq!((week.lead, week.scan_start()), (0, 0));

    assert!(BucketPlan::new(0, 1_000 * S, Some(S)).is_ok());
    for interval in [S - 1, 0] {
        assert_eq!(
            BucketPlan::new(0, 10 * S, Some(interval)),
            Err(DomainError::Invalid)
        );
    }
    assert_eq!(
        BucketPlan::new(0, 1_000 * S + 1, Some(S)),
        Err(DomainError::Invalid)
    );
}

#[test]
fn requests_validate_bounds_filters_and_group_by() {
    assert!(request().validate().is_ok());
    for change in [
        (|r: &mut TimeseriesRequest| r.end_time_unix_nanos = r.start_time_unix_nanos)
            as fn(&mut TimeseriesRequest),
        |r| r.end_time_unix_nanos = r.start_time_unix_nanos + MAX_WINDOW_NANOS + 1,
        |r| r.metric_name.clear(),
        |r| r.service_name = Some(String::new()),
        |r| {
            r.filters = vec![SeriesTagFilter {
                tag: tag(SeriesTagSource::Point, "route"),
                values: vec![String::new(); MAX_SERIES_FILTER_VALUES + 1],
                negate: false,
            }]
        },
        |r| r.group_by = vec![tag(SeriesTagSource::Point, "a"); 2],
        |r| r.interval_nanos = Some(1),
    ] {
        let mut r = request();
        change(&mut r);
        assert_eq!(r.validate(), Err(DomainError::Invalid));
    }
}

#[test]
fn bucket_projection_and_filter_select_the_scan_range() {
    let plan = plan();
    let selection = Selection {
        metric_name: "requests",
        service_name: Some("checkout"),
        start: plan.scan_start(),
        end: 50 * S,
    };
    let keep = b"keep".to_vec();
    let options = bucket_scan_options(
        &selection,
        &sink(),
        &plan,
        Some(std::slice::from_ref(&keep)),
    )
    .unwrap();
    let times = [0, 9 * S, 10 * S, 25 * S, 49 * S, 50 * S, 25 * S, 25 * S];
    let n = times.len();
    let sink_text = sink().to_string();
    let mut services = vec!["checkout"; n];
    services[6] = "other";
    let mut keys = vec![keep.as_slice(); n];
    keys[7] = b"drop";
    let array = StructArray::from_fields(&[
        (
            "sink_id",
            VarBinArray::from(vec![sink_text.as_str(); n]).into_array(),
        ),
        (
            "metric_name",
            VarBinArray::from(vec!["requests"; n]).into_array(),
        ),
        ("service_name", VarBinArray::from(services).into_array()),
        ("series_key", VarBinArray::from(keys).into_array()),
        (
            "time_unix_nano",
            PrimitiveArray::from_iter(times).into_array(),
        ),
    ])
    .unwrap()
    .into_array();
    let session = VortexSession::empty();
    let mut ctx = session.create_execution_ctx();
    let filter = options.filter.unwrap().to_vortex(&session).unwrap();
    let admitted = array
        .clone()
        .apply(&filter)
        .unwrap()
        .execute::<BoolArray>(&mut ctx)
        .unwrap();
    // The lead bucket [0, 10s) is read; the end, another service and other keys are not.
    assert_eq!(
        admitted.to_bit_buffer(),
        BoolArray::from_iter([true, true, true, true, true, false, false, false]).to_bit_buffer()
    );
    let bucket = options
        .projection
        .unwrap()
        .into_iter()
        .find(|n| n.name == BUCKET)
        .unwrap()
        .expression
        .to_vortex(&session)
        .unwrap();
    let buckets = array
        .apply(&bucket)
        .unwrap()
        .execute::<PrimitiveArray>(&mut ctx)
        .unwrap();
    assert_eq!(buckets.as_slice::<u64>(), [0, 0, 1, 2, 4, 5, 2, 2]);
}

#[test]
fn matched_keys_are_pushed_only_while_they_fit_the_expression_bounds() {
    let plan = plan();
    let selection = Selection {
        metric_name: "requests",
        service_name: None,
        start: plan.scan_start(),
        end: 50 * S,
    };
    let keys = |value: &str| -> Vec<Vec<u8>> {
        (0..MAX_PUSHED_SERIES)
            .map(|i| {
                let attributes = [
                    text("route", &format!("/api/v1/orders/{i}")),
                    text("http.method", "POST"),
                    text("detail", value),
                ];
                key(counter(), "checkout", &attributes)
            })
            .collect()
    };
    let session = VortexSession::empty();
    let admits_unlisted_key = |series: &[Vec<u8>]| {
        let options = bucket_scan_options(&selection, &sink(), &plan, Some(series)).unwrap();
        let sink_text = sink().to_string();
        let row = StructArray::from_fields(&[
            (
                "sink_id",
                VarBinArray::from(vec![sink_text.as_str()]).into_array(),
            ),
            (
                "metric_name",
                VarBinArray::from(vec!["requests"]).into_array(),
            ),
            (
                "series_key",
                VarBinArray::from(vec![b"unlisted".as_slice()]).into_array(),
            ),
            (
                "time_unix_nano",
                PrimitiveArray::from_iter([10 * S]).into_array(),
            ),
        ])
        .unwrap()
        .into_array();
        let filter = options.filter.unwrap().to_vortex(&session).unwrap();
        row.apply(&filter)
            .unwrap()
            .execute::<BoolArray>(&mut session.create_execution_ctx())
            .unwrap()
            .to_bit_buffer()
            .value(0)
    };
    // Realistic keys are pushed: another key is not admitted.
    assert!(!admits_unlisted_key(&keys("small")));
    // Keys too large for the SDK's encoded expression bound fall back to the selection alone.
    assert!(admits_unlisted_key(&keys(&"x".repeat(2_048))));
}

#[test]
fn cumulative_counters_handle_resets_gaps_and_the_lead_bucket() {
    let plan = plan();
    let shape = SeriesShape::Sum {
        is_monotonic: true,
        temporality: Temporality::Cumulative,
    };
    // Scan bucket 0 is the lead bucket; 2 has no points; 3 follows a reset.
    let buckets = BTreeMap::from([
        (0, stats(5.0)),
        (1, stats(8.0)),
        (3, stats(2.0)),
        (4, stats(6.0)),
    ]);
    let increase = time_aggregate(&buckets, shape, TimeAggregation::Increase, &plan);
    assert_eq!(increase, [(0, 3.0), (2, 2.0), (3, 4.0)]);
    // After the empty bucket 2, the increase spreads over the 20s since bucket 1.
    let rate = time_aggregate(&buckets, shape, TimeAggregation::Rate, &plan);
    assert_eq!(rate, [(0, 0.3), (2, 0.1), (3, 0.4)]);
    // Without a predecessor the first bucket has no increase.
    let first = BTreeMap::from([(1, stats(8.0)), (2, stats(9.0))]);
    assert_eq!(
        time_aggregate(&first, shape, TimeAggregation::Increase, &plan),
        [(1, 1.0)]
    );
    // Raw readings ignore the lead bucket.
    assert_eq!(
        time_aggregate(&buckets, shape, TimeAggregation::Max, &plan),
        [(0, 8.0), (2, 2.0), (3, 6.0)]
    );
}

#[test]
fn delta_counters_sum_and_gauges_average() {
    let plan = plan();
    let delta = SeriesShape::Sum {
        is_monotonic: true,
        temporality: Temporality::Delta,
    };
    let two = BucketStats {
        values: 2,
        value_sum: Some(7.0),
        value_min: Some(3.0),
        value_max: Some(4.0),
        ..Default::default()
    };
    let buckets = BTreeMap::from([(1, two), (2, stats(1.0))]);
    assert_eq!(
        time_aggregate(&buckets, delta, TimeAggregation::Increase, &plan),
        [(0, 7.0), (1, 1.0)]
    );
    assert_eq!(
        time_aggregate(&buckets, SeriesShape::Gauge, TimeAggregation::Avg, &plan),
        [(0, 3.5), (1, 1.0)]
    );
    assert_eq!(
        time_aggregate(&buckets, SeriesShape::Gauge, TimeAggregation::Count, &plan),
        [(0, 2.0), (1, 1.0)]
    );
    // An overflowed integer sum, or NaN, yields no point.
    let overflow = BTreeMap::from([(
        1,
        BucketStats {
            value_sum: None,
            ..two
        },
    )]);
    assert!(time_aggregate(&overflow, delta, TimeAggregation::Increase, &plan).is_empty());
    let nan = BTreeMap::from([(1, stats(f64::NAN))]);
    assert!(time_aggregate(&nan, SeriesShape::Gauge, TimeAggregation::Avg, &plan).is_empty());
}

#[test]
fn distributions_average_observations_from_count_and_sum() {
    let plan = plan();
    let point = |count: f64, sum: f64| BucketStats {
        counts: 1,
        count_sum: Some(count),
        count_max: Some(count),
        sums: 1,
        sum_sum: Some(sum),
        sum_max: Some(sum),
        ..Default::default()
    };
    let cumulative = SeriesShape::Distribution {
        temporality: Temporality::Cumulative,
    };
    // Lead, +10 observations summing 50, no change, then a reset to 4 summing 8.
    let buckets = BTreeMap::from([
        (0, point(10.0, 100.0)),
        (1, point(20.0, 150.0)),
        (2, point(20.0, 150.0)),
        (3, point(4.0, 8.0)),
    ]);
    assert_eq!(
        time_aggregate(&buckets, cumulative, TimeAggregation::Avg, &plan),
        [(0, 5.0), (2, 2.0)]
    );
    assert_eq!(
        time_aggregate(&buckets, cumulative, TimeAggregation::Increase, &plan),
        [(0, 10.0), (1, 0.0), (2, 4.0)]
    );
    let delta = SeriesShape::Distribution {
        temporality: Temporality::Delta,
    };
    assert_eq!(
        time_aggregate(&buckets, delta, TimeAggregation::Avg, &plan),
        [(0, 7.5), (1, 7.5), (2, 2.0)]
    );
    assert_eq!(
        time_aggregate(&buckets, delta, TimeAggregation::Sum, &plan),
        [(0, 150.0), (1, 150.0), (2, 8.0)]
    );
}

#[test]
fn aggregations_check_the_shape_and_default_by_family() {
    let gauge = SeriesShape::Gauge;
    let up_down = SeriesShape::Sum {
        is_monotonic: false,
        temporality: Temporality::Cumulative,
    };
    let unspecified = SeriesShape::Sum {
        is_monotonic: true,
        temporality: Temporality::Unspecified,
    };
    let histogram = SeriesShape::Distribution {
        temporality: Temporality::Delta,
    };
    for (shape, aggregation) in [
        (gauge, TimeAggregation::Rate),
        (up_down, TimeAggregation::Increase),
        (unspecified, TimeAggregation::Rate),
        (histogram, TimeAggregation::Max),
    ] {
        assert_eq!(
            shape.check(aggregation),
            Err(MetricSeriesError::Unsupported)
        );
    }
    assert_eq!(
        gauge.default_aggregations(),
        (TimeAggregation::Avg, SpaceAggregation::Avg)
    );
    assert_eq!(
        up_down.default_aggregations(),
        (TimeAggregation::Avg, SpaceAggregation::Sum)
    );
    assert_eq!(
        histogram.default_aggregations(),
        (TimeAggregation::Rate, SpaceAggregation::Sum)
    );
}

#[test]
fn space_aggregation_combines_only_series_with_points() {
    let a = [(0, 1.0), (1, 3.0)];
    let b = [(1, 5.0), (2, f64::MAX)];
    let c = [(2, f64::MAX)];
    let lines = [&a[..], &b[..], &c[..]];
    assert_eq!(
        space_aggregate(lines, SpaceAggregation::Avg),
        [(0, 1.0), (1, 4.0)]
    );
    // Bucket 2 overflows to infinity, so it is dropped from sums too.
    assert_eq!(
        space_aggregate(lines, SpaceAggregation::Sum),
        [(0, 1.0), (1, 8.0)]
    );
    assert_eq!(
        space_aggregate(lines, SpaceAggregation::Max),
        [(0, 1.0), (1, 5.0), (2, f64::MAX)]
    );
}

#[test]
fn tag_filters_match_display_text_and_missing_tags_only_when_negated() {
    let with = SeriesInfo::decode(
        &key(counter(), "checkout", &[text("route", "/pay")]),
        "requests",
    )
    .unwrap();
    let without = SeriesInfo::decode(&key(counter(), "checkout", &[]), "requests").unwrap();
    let route = |negate| SeriesTagFilter {
        tag: tag(SeriesTagSource::Point, "route"),
        values: vec!["/pay".into(), "/cart".into()],
        negate,
    };
    assert!(route(false).matches(&with));
    assert!(!route(false).matches(&without));
    assert!(!route(true).matches(&with));
    assert!(route(true).matches(&without));
    let none = |negate| SeriesTagFilter {
        values: Vec::new(),
        ..route(negate)
    };
    assert!(!none(false).matches(&with));
    assert!(none(true).matches(&with));
    // The source is part of the tag: service.name is a resource attribute.
    let service = |source| SeriesTagFilter {
        tag: tag(source, "service.name"),
        values: vec!["checkout".into()],
        negate: false,
    };
    assert!(service(SeriesTagSource::Resource).matches(&with));
    assert!(!service(SeriesTagSource::Point).matches(&with));
    // A key of another metric is an inconsistent row.
    assert_eq!(
        SeriesInfo::decode(&key(counter(), "checkout", &[]), "other"),
        Err(DomainError::Unavailable)
    );
}

/// A merged bucket aggregate: one row per (series key, scan bucket) holding one double value.
fn bucket_result(rows: &[(&[u8], u64, f64)], other: &[bool]) -> RecordBatch {
    let n = rows.len();
    let values = || Arc::new(Float64Array::from_iter_values(rows.iter().map(|r| r.2))) as ArrayRef;
    let zeros = || Arc::new(UInt64Array::from(vec![0; n])) as ArrayRef;
    let null_u64 = || Arc::new(UInt64Array::from(vec![None; n])) as ArrayRef;
    let null_f64 = || Arc::new(Float64Array::from(vec![None; n])) as ArrayRef;
    let null_i64 = || Arc::new(Int64Array::from(vec![None; n])) as ArrayRef;
    RecordBatch::try_from_iter([
        (
            SERIES_KEY,
            Arc::new(BinaryArray::from_iter_values(rows.iter().map(|r| r.0))) as ArrayRef,
        ),
        (
            BUCKET,
            Arc::new(UInt64Array::from_iter_values(rows.iter().map(|r| r.1))),
        ),
        (N_DOUBLE, Arc::new(UInt64Array::from(vec![1; n]))),
        (SUM_DOUBLE, values()),
        (MIN_DOUBLE, values()),
        (MAX_DOUBLE, values()),
        (N_INT, zeros()),
        (SUM_INT, Arc::new(Int64Array::from(vec![0; n]))),
        (MIN_INT, null_i64()),
        (MAX_INT, null_i64()),
        (N_COUNT, zeros()),
        (SUM_COUNT, zeros()),
        (MAX_COUNT, null_u64()),
        (N_SUM, zeros()),
        (SUM_SUM, Arc::new(Float64Array::from(vec![0.0; n]))),
        (MAX_SUM, null_f64()),
        (OTHER_COLUMN, Arc::new(BooleanArray::from(other.to_vec()))),
    ])
    .unwrap()
}
fn replace(batch: &RecordBatch, name: &str, array: ArrayRef) -> RecordBatch {
    let schema = batch.schema();
    RecordBatch::try_from_iter(schema.fields().iter().zip(batch.columns()).map(|(f, c)| {
        let column = if f.name() == name {
            array.clone()
        } else {
            c.clone()
        };
        (f.name().clone(), column)
    }))
    .unwrap()
}

#[test]
fn bucket_groups_merge_value_columns_and_a_folded_group_fails() {
    let result = bucket_result(&[(b"a", 1, 2.5), (b"a", 2, 4.0)], &[false, false]);
    assert_eq!(
        bucket_stats(&[result]).unwrap()[b"a".as_slice()][&1],
        stats(2.5)
    );
    // Integer and double points of one bucket merge; an overflowed integer sum is unknown.
    let mut batch = bucket_result(&[(b"a", 1, 2.5)], &[false]);
    batch = replace(&batch, N_INT, Arc::new(UInt64Array::from(vec![2])));
    batch = replace(&batch, SUM_INT, Arc::new(Int64Array::from(vec![Some(7)])));
    batch = replace(&batch, MIN_INT, Arc::new(Int64Array::from(vec![Some(1)])));
    batch = replace(&batch, MAX_INT, Arc::new(Int64Array::from(vec![Some(6)])));
    let merged = bucket_stats(std::slice::from_ref(&batch)).unwrap()[b"a".as_slice()][&1];
    assert_eq!(
        (
            merged.values,
            merged.value_sum,
            merged.value_min,
            merged.value_max
        ),
        (3, Some(9.5), Some(1.0), Some(6.0))
    );
    let overflow = replace(&batch, SUM_INT, Arc::new(Int64Array::from(vec![None])));
    assert_eq!(
        bucket_stats(&[overflow]).unwrap()[b"a".as_slice()][&1].value_sum,
        None
    );
    // The folded row means more groups than the cap: never a partial answer.
    let folded = bucket_result(&[(b"a", 1, 2.5), (b"a", 1, 1.0)], &[false, true]);
    assert_eq!(
        bucket_stats(&[folded]),
        Err(MetricSeriesError::BudgetExceeded)
    );
    let keys = RecordBatch::try_from_iter([
        (
            SERIES_KEY,
            Arc::new(BinaryArray::from(vec![Some(b"a".as_slice()), None])) as ArrayRef,
        ),
        (
            OTHER_COLUMN,
            Arc::new(BooleanArray::from(vec![false, true])),
        ),
    ])
    .unwrap();
    assert_eq!(series_keys(&[keys]), Err(MetricSeriesError::BudgetExceeded));
}

#[test]
fn series_group_by_tags_and_share_one_descriptor() {
    let plan = BucketPlan::new(3_600 * S, 3_720 * S, Some(60 * S)).unwrap();
    let series = |service: &str, route: Option<&str>, values: &[(u64, f64)]| {
        let points: Vec<_> = route.map(|r| text("route", r)).into_iter().collect();
        (
            SeriesInfo::decode(&key(counter(), service, &points), "requests").unwrap(),
            values
                .iter()
                .map(|(b, v)| (*b, stats(*v)))
                .collect::<BTreeMap<_, _>>(),
        )
    };
    let all = [
        series("checkout", Some("/pay"), &[(0, 1.0), (1, 3.0), (2, 4.0)]),
        series("checkout", Some("/cart"), &[(0, 0.0), (1, 2.0)]),
        series("checkout", None, &[(1, 10.0), (2, 20.0)]),
        series("billing", Some("/pay"), &[(0, 0.0), (2, 6.0)]),
        // Only in the lead bucket: not matched.
        series("search", Some("/pay"), &[(0, 9.0)]),
    ];
    let mut request = request();
    request.start_time_unix_nanos = 3_600 * S;
    request.end_time_unix_nanos = 3_720 * S;
    request.group_by = vec![tag(SeriesTagSource::Point, "route")];
    request.filters = vec![SeriesTagFilter {
        tag: tag(SeriesTagSource::Resource, "service.name"),
        values: vec!["billing".into()],
        negate: true,
    }];
    let id = || TableId(Uuid::nil());
    let version = || VersionId(Uuid::nil());
    // A window without series is an empty success, not a missing resource.
    let empty = assemble(&[], &request, plan, id(), version()).unwrap();
    assert_eq!((empty.resolved, empty.lines.len()), (None, 0));
    let result = assemble(&all, &request, plan, id(), version()).unwrap();
    assert_eq!(result.matched_series, 3);
    let resolved = result.resolved.as_ref().expect("series in the window");
    assert_eq!(resolved.time_aggregation, TimeAggregation::Rate);
    assert_eq!(resolved.space_aggregation, SpaceAggregation::Sum);
    assert_eq!(resolved.definition.family, MetricFamily::Sum);
    let lines: Vec<_> = result
        .lines
        .iter()
        .map(|l| (l.group[0].1.as_str(), l.series_count, l.points.clone()))
        .collect();
    // Sorted by group values; the series without a route groups under "".
    assert_eq!(
        lines,
        [
            ("", 1, vec![(1, 10.0 / 60.0)]),
            ("/cart", 1, vec![(0, 2.0 / 60.0)]),
            ("/pay", 1, vec![(0, 2.0 / 60.0), (1, 1.0 / 60.0)]),
        ]
    );
    // Series that disagree on a descriptor are not aggregated together.
    let gauge = (
        SeriesInfo::decode(&key(Data::Gauge(Gauge::default()), "x", &[]), "requests").unwrap(),
        BTreeMap::from([(1, stats(1.0))]),
    );
    let mixed = [all[0].clone(), gauge];
    assert_eq!(
        assemble(&mixed, &request, plan, id(), version()),
        Err(MetricSeriesError::Unsupported)
    );
    // Min of a histogram is refused.
    let histogram = Data::Histogram(Histogram {
        aggregation_temporality: 1,
        ..Default::default()
    });
    let histograms = [(
        SeriesInfo::decode(&key(histogram, "x", &[]), "requests").unwrap(),
        BTreeMap::from([(1, stats(1.0))]),
    )];
    request.filters.clear();
    request.time_aggregation = Some(TimeAggregation::Min);
    assert_eq!(
        assemble(&histograms, &request, plan, id(), version()),
        Err(MetricSeriesError::Unsupported)
    );
}

#[test]
fn search_lists_matched_descriptors_and_capped_tag_values() {
    let mut all = HashMap::new();
    for i in 0..=MAX_LISTED_TAG_VALUES {
        let k = key(counter(), "checkout", &[text("route", &format!("/{i:03}"))]);
        all.insert(k.clone(), SeriesInfo::decode(&k, "requests").unwrap());
    }
    let k = key(counter(), "billing", &[]);
    all.insert(k.clone(), SeriesInfo::decode(&k, "requests").unwrap());
    let filters = [SeriesTagFilter {
        tag: tag(SeriesTagSource::Resource, "service.name"),
        values: vec!["checkout".into()],
        negate: false,
    }];
    let result = summarize_series(TableId(Uuid::nil()), VersionId(Uuid::nil()), &all, &filters);
    assert_eq!(result.total_series, MAX_LISTED_TAG_VALUES + 2);
    assert_eq!(result.matched_series, MAX_LISTED_TAG_VALUES + 1);
    assert_eq!(result.definitions.len(), 1);
    assert_eq!(result.definitions[0].is_monotonic, Some(true));
    assert_eq!(result.tags.len(), 2);
    assert_eq!(
        result.tags[0].tag,
        tag(SeriesTagSource::Resource, "service.name")
    );
    assert_eq!(result.tags[0].values, ["checkout"]);
    assert!(!result.tags[0].values_truncated);
    assert_eq!(result.tags[1].values.len(), MAX_LISTED_TAG_VALUES);
    assert_eq!(result.tags[1].values[0], "/000");
    assert!(result.tags[1].values_truncated);
}
