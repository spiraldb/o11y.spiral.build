//! One metric's series and time-bucketed values, computed by ScanDAL aggregate pushdown over
//! one immutable Table version with the delegated user's credential. Points are grouped by
//! their canonical series key (and bucket) in ScanDAL; tags come from decoding those keys, and
//! tag filters, time and space aggregation run here over the grouped statistics. A group cap
//! that would fold groups fails the request instead of returning partial results.
//! See docs/metrics-timeseries.md.

mod buckets;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

use arrow_array::{
    Array, BinaryArray, BinaryViewArray, BooleanArray, Float64Array, Int64Array, LargeBinaryArray,
    RecordBatch, UInt64Array,
};
use o11y_model::{DomainError, InstallationScope, SinkSnapshot, TableId, VersionId};
use o11y_telemetry::{SeriesFamily, attribute_text, decode_series_identity};
use spiral::emit::{
    Aggregate, AggregateFunction, ColumnAggregate, CountAggregate, Emit, MAX_GROUPS,
    NamedAggregate, OTHER_COLUMN,
};
use spiral::{Expression, NamedExpression, Project, ScanOptions, Table};
use tokio::time::timeout_at;
use vortex_array::scalar::NumericOperator;
use vortex_expr::{
    Expression as VortexExpression, and, binary, col, eq, gt_eq, lit, lt, or_collect,
};
use vortex_functions::expr::nested_case_when as case_when;

pub use buckets::{
    AUTO_MAX_BUCKETS, BucketPlan, BucketStats, MAX_BUCKETS, MIN_INTERVAL_NANOS, SeriesShape,
    Temporality, space_aggregate, time_aggregate,
};

use crate::expression::to_wire;
use crate::metrics_discovery::{check_deadline, query_error, validate_binding};
use crate::{MetricDefinitionRow, MetricFamily};

const MAX_WINDOW_NANOS: u64 = 7 * 24 * 3600 * 1_000_000_000;
const MAX_TEXT_BYTES: usize = 1024;
/// Most tag filters, values per filter and group-by tags in one request.
pub const MAX_SERIES_TAG_FILTERS: usize = 20;
pub const MAX_SERIES_FILTER_VALUES: usize = 100;
pub const MAX_GROUP_BY_TAGS: usize = 10;
/// Values listed per tag key in a series search.
pub const MAX_LISTED_TAG_VALUES: usize = 100;
/// Matched series keys pushed into the bucket scan's filter. Each costs about four expression
/// nodes of the SDK's 4,096; a larger match set is filtered from the grouped result instead.
const MAX_PUSHED_SERIES: usize = 512;
const SERVER_DEADLINE: Duration = Duration::from_secs(20);

/// Output columns of the aggregate scans; no metrics Table column has these names.
const BUCKET: &str = "ts.bucket";
const SERIES_KEY: &str = "series_key";
const N_DOUBLE: &str = "ts.n_double";
const SUM_DOUBLE: &str = "ts.sum_double";
const MIN_DOUBLE: &str = "ts.min_double";
const MAX_DOUBLE: &str = "ts.max_double";
const N_INT: &str = "ts.n_int";
const SUM_INT: &str = "ts.sum_int";
const MIN_INT: &str = "ts.min_int";
const MAX_INT: &str = "ts.max_int";
const N_COUNT: &str = "ts.n_count";
const SUM_COUNT: &str = "ts.sum_count";
const MAX_COUNT: &str = "ts.max_count";
const N_SUM: &str = "ts.n_sum";
const SUM_SUM: &str = "ts.sum_sum";
const MAX_SUM: &str = "ts.max_sum";

/// Where an OTLP attribute is set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SeriesTagSource {
    Resource,
    Point,
}
/// One tag key of a series.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SeriesTag {
    pub source: SeriesTagSource,
    pub key: String,
}
/// Keeps series whose tag text is one of `values`, or none of them when `negate`. A series
/// without the tag matches only a negated filter; an empty `values` matches only when negated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeriesTagFilter {
    pub tag: SeriesTag,
    pub values: Vec<String>,
    pub negate: bool,
}
impl SeriesTagFilter {
    fn matches(&self, series: &SeriesInfo) -> bool {
        let found = series
            .tags
            .get(&self.tag)
            .is_some_and(|value| self.values.contains(value));
        found != self.negate
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeAggregation {
    Avg,
    Min,
    Max,
    Sum,
    Count,
    Rate,
    Increase,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpaceAggregation {
    Avg,
    Min,
    Max,
    Sum,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum MetricSeriesError {
    #[error(transparent)]
    Domain(#[from] DomainError),
    /// More groups than one aggregate keeps: series, or series × buckets.
    #[error("the query selects more series or buckets than one aggregate keeps")]
    BudgetExceeded,
    /// The aggregation has no meaning for the metric, or its series disagree on a descriptor.
    #[error("the aggregation does not apply to this metric")]
    Unsupported,
}

/// Domain request, not an HTTP DTO. The window is `[start, end)`, at most seven days.
#[derive(Clone, Debug)]
pub struct SearchSeriesRequest {
    pub metric_name: String,
    pub start_time_unix_nanos: u64,
    pub end_time_unix_nanos: u64,
    pub service_name: Option<String>,
    pub filters: Vec<SeriesTagFilter>,
    pub deadline: Instant,
}
impl SearchSeriesRequest {
    pub fn validate(&self) -> Result<(), DomainError> {
        validate_selection(
            &self.metric_name,
            self.start_time_unix_nanos,
            self.end_time_unix_nanos,
            self.service_name.as_deref(),
            &self.filters,
        )
    }
}

/// Domain request, not an HTTP DTO. Absent aggregations default by metric family.
#[derive(Clone, Debug)]
pub struct TimeseriesRequest {
    pub metric_name: String,
    pub start_time_unix_nanos: u64,
    pub end_time_unix_nanos: u64,
    pub interval_nanos: Option<u64>,
    pub service_name: Option<String>,
    pub filters: Vec<SeriesTagFilter>,
    pub group_by: Vec<SeriesTag>,
    pub time_aggregation: Option<TimeAggregation>,
    pub space_aggregation: Option<SpaceAggregation>,
    pub deadline: Instant,
}
impl TimeseriesRequest {
    pub fn validate(&self) -> Result<BucketPlan, DomainError> {
        validate_selection(
            &self.metric_name,
            self.start_time_unix_nanos,
            self.end_time_unix_nanos,
            self.service_name.as_deref(),
            &self.filters,
        )?;
        let unique: HashSet<_> = self.group_by.iter().collect();
        if self.group_by.len() > MAX_GROUP_BY_TAGS
            || unique.len() != self.group_by.len()
            || self.group_by.iter().any(|t| !valid_text(&t.key))
        {
            return Err(DomainError::Invalid);
        }
        BucketPlan::new(
            self.start_time_unix_nanos,
            self.end_time_unix_nanos,
            self.interval_nanos,
        )
    }
}

fn valid_text(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_TEXT_BYTES
}
fn validate_selection(
    metric_name: &str,
    start: u64,
    end: u64,
    service_name: Option<&str>,
    filters: &[SeriesTagFilter],
) -> Result<(), DomainError> {
    if start >= end
        || end - start > MAX_WINDOW_NANOS
        || !valid_text(metric_name)
        || service_name.is_some_and(|v| !valid_text(v))
        || filters.len() > MAX_SERIES_TAG_FILTERS
        || filters.iter().any(|f| {
            !valid_text(&f.tag.key)
                || f.values.len() > MAX_SERIES_FILTER_VALUES
                || f.values.iter().any(|v| v.len() > MAX_TEXT_BYTES)
        })
    {
        return Err(DomainError::Invalid);
    }
    Ok(())
}

/// One decoded series key.
#[derive(Clone, Debug, PartialEq)]
pub struct SeriesInfo {
    pub definition: MetricDefinitionRow,
    pub shape: SeriesShape,
    /// Resource and point attributes as display text.
    pub tags: BTreeMap<SeriesTag, String>,
}
impl SeriesInfo {
    /// Decode a stored key of the requested metric. A key that does not decode, or names
    /// another metric, means the stored row is inconsistent.
    pub fn decode(key: &[u8], metric_name: &str) -> Result<Self, DomainError> {
        let decoded = decode_series_identity(key).map_err(|_| DomainError::Unavailable)?;
        if decoded.metric_name != metric_name {
            return Err(DomainError::Unavailable);
        }
        let (family, temporality, is_monotonic, shape) = match decoded.family {
            SeriesFamily::Gauge => (MetricFamily::Gauge, None, None, SeriesShape::Gauge),
            SeriesFamily::Sum {
                is_monotonic,
                aggregation_temporality: t,
            } => (
                MetricFamily::Sum,
                Some(t),
                Some(is_monotonic),
                SeriesShape::Sum {
                    is_monotonic,
                    temporality: Temporality::from_otlp(t),
                },
            ),
            SeriesFamily::Histogram {
                aggregation_temporality: t,
            } => (
                MetricFamily::Histogram,
                Some(t),
                None,
                SeriesShape::Distribution {
                    temporality: Temporality::from_otlp(t),
                },
            ),
            SeriesFamily::ExponentialHistogram {
                aggregation_temporality: t,
            } => (
                MetricFamily::ExponentialHistogram,
                Some(t),
                None,
                SeriesShape::Distribution {
                    temporality: Temporality::from_otlp(t),
                },
            ),
            // OTLP summaries carry cumulative count and sum.
            SeriesFamily::Summary => (
                MetricFamily::Summary,
                None,
                None,
                SeriesShape::Distribution {
                    temporality: Temporality::Cumulative,
                },
            ),
        };
        let mut tags = BTreeMap::new();
        for (source, attributes) in [
            (SeriesTagSource::Resource, &decoded.resource_attributes),
            (SeriesTagSource::Point, &decoded.point_attributes),
        ] {
            for kv in attributes {
                tags.insert(
                    SeriesTag {
                        source,
                        key: kv.key.clone(),
                    },
                    attribute_text(kv.value.as_ref()),
                );
            }
        }
        Ok(Self {
            definition: MetricDefinitionRow {
                name: decoded.metric_name,
                unit: decoded.unit,
                family,
                aggregation_temporality: temporality,
                is_monotonic,
            },
            shape,
            tags,
        })
    }
}

/// The distinct values of one tag key across the matched series, sorted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeriesTagValues {
    pub tag: SeriesTag,
    pub values: Vec<String>,
    pub values_truncated: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeriesSearchResult {
    pub table_id: TableId,
    pub version_id: VersionId,
    /// Distinct descriptors of the matched series, sorted.
    pub definitions: Vec<MetricDefinitionRow>,
    pub total_series: usize,
    pub matched_series: usize,
    pub tags: Vec<SeriesTagValues>,
}

/// One chart line: the group's tag values in group-by order and its finite bucket values.
#[derive(Clone, Debug, PartialEq)]
pub struct TimeseriesLine {
    pub group: Vec<(SeriesTag, String)>,
    pub series_count: usize,
    pub points: Vec<(u32, f64)>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct TimeseriesResult {
    pub table_id: TableId,
    pub version_id: VersionId,
    pub plan: BucketPlan,
    /// The metric's definition and the aggregations applied; `None` without series.
    pub resolved: Option<ResolvedTimeseries>,
    pub matched_series: usize,
    /// Sorted by group values.
    pub lines: Vec<TimeseriesLine>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedTimeseries {
    pub definition: MetricDefinitionRow,
    pub time_aggregation: TimeAggregation,
    pub space_aggregation: SpaceAggregation,
}

/// Supply the SAME currently admitted delegated user Project. Scope/IDs are host consistency
/// checks, not grants. No credential discovery, installation fallback or embedded engine.
pub struct SpiralMetricSeries {
    project: Project,
    branch: String,
    path: String,
    installation: InstallationScope,
    table_id: TableId,
}
impl SpiralMetricSeries {
    pub fn new(
        delegated_user_project: Project,
        branch: String,
        path: String,
        installation: InstallationScope,
        expected_table_id: TableId,
    ) -> Result<Self, DomainError> {
        if branch.is_empty() || path.is_empty() {
            return Err(DomainError::Invalid);
        }
        Ok(Self {
            project: delegated_user_project,
            branch,
            path,
            installation,
            table_id: expected_table_id,
        })
    }

    /// List the series of one metric in the window, with their descriptors and tag values.
    pub async fn search(
        &self,
        snapshot: &SinkSnapshot,
        request: SearchSeriesRequest,
    ) -> Result<SeriesSearchResult, MetricSeriesError> {
        request.validate()?;
        validate_binding(snapshot, &self.installation, &self.table_id)?;
        let deadline = request.deadline.min(Instant::now() + SERVER_DEADLINE);
        let sink = snapshot.reference.id.to_string();
        let sink = sink.as_str();
        let work = async {
            let (table, version_id) = self.table().await?;
            let selection = Selection {
                metric_name: &request.metric_name,
                service_name: request.service_name.as_deref(),
                start: request.start_time_unix_nanos,
                end: request.end_time_unix_nanos,
            };
            let series = series(&table, &selection, sink).await?;
            check_deadline(deadline)?;
            Ok(summarize_series(
                self.table_id.clone(),
                version_id,
                &series,
                &request.filters,
            ))
        };
        timeout_at(deadline.into(), work)
            .await
            .map_err(|_| DomainError::DeadlineExceeded)?
    }

    /// Bucket one metric's values, aggregating each series over time and then the series of
    /// each group-by group.
    pub async fn timeseries(
        &self,
        snapshot: &SinkSnapshot,
        request: TimeseriesRequest,
    ) -> Result<TimeseriesResult, MetricSeriesError> {
        let plan = request.validate()?;
        validate_binding(snapshot, &self.installation, &self.table_id)?;
        self.timeseries_within_deadline(&snapshot.reference.id.to_string(), request, plan)
            .await
    }

    /// Bucket one metric's values in a sink on the hosted collector. Its rows carry the
    /// Project ID as `sink_id`, and the Table this series reads is the Project's `metrics`.
    pub async fn project_timeseries(
        &self,
        project_id: &str,
        request: TimeseriesRequest,
    ) -> Result<TimeseriesResult, MetricSeriesError> {
        let plan = request.validate()?;
        self.timeseries_within_deadline(project_id, request, plan)
            .await
    }

    /// `sink` is the `sink_id` value the sink's rows carry.
    async fn timeseries_within_deadline(
        &self,
        sink: &str,
        request: TimeseriesRequest,
        plan: BucketPlan,
    ) -> Result<TimeseriesResult, MetricSeriesError> {
        let deadline = request.deadline.min(Instant::now() + SERVER_DEADLINE);
        timeout_at(
            deadline.into(),
            self.timeseries_before_deadline(sink, &request, plan, deadline),
        )
        .await
        .map_err(|_| DomainError::DeadlineExceeded)?
    }

    async fn timeseries_before_deadline(
        &self,
        sink: &str,
        request: &TimeseriesRequest,
        plan: BucketPlan,
        deadline: Instant,
    ) -> Result<TimeseriesResult, MetricSeriesError> {
        let (table, version_id) = self.table().await?;
        let selection = Selection {
            metric_name: &request.metric_name,
            service_name: request.service_name.as_deref(),
            start: plan.scan_start(),
            end: request.end_time_unix_nanos,
        };
        // With tag filters, resolve the matching keys first over the same range and version,
        // so the bucket scan groups only them.
        let (known, pushed) = if request.filters.is_empty() {
            (HashMap::new(), None)
        } else {
            let all = series(&table, &selection, sink).await?;
            let matched: Vec<&Vec<u8>> = all
                .iter()
                .filter(|(_, s)| request.filters.iter().all(|f| f.matches(s)))
                .map(|(key, _)| key)
                .collect();
            if matched.is_empty() {
                let definition = single_definition(all.values())?;
                return empty_result(self.table_id.clone(), version_id, plan, definition, request);
            }
            let pushed = (matched.len() < all.len() && matched.len() <= MAX_PUSHED_SERIES)
                .then(|| matched.into_iter().cloned().collect::<Vec<_>>());
            (all, pushed)
        };
        let result = aggregate(
            &table,
            bucket_scan_options(&selection, sink, &plan, pushed.as_deref())?,
        )
        .await?;
        let grouped = bucket_stats(&result)?;
        check_deadline(deadline)?;
        let mut decoded = known;
        let mut series = Vec::with_capacity(grouped.len());
        for (key, buckets) in grouped {
            let info = match decoded.remove(&key) {
                Some(info) => info,
                None => SeriesInfo::decode(&key, &request.metric_name)?,
            };
            series.push((info, buckets));
        }
        assemble(&series, request, plan, self.table_id.clone(), version_id)
    }

    async fn table(&self) -> Result<(Table, VersionId), DomainError> {
        let head = self
            .project
            .branch(&self.branch)
            .await
            .map_err(query_error)?;
        let table = head.table(&self.path).await.map_err(query_error)?;
        let identity = table.identity();
        if identity.resource_id != self.table_id.0 {
            return Err(DomainError::NotFound);
        }
        Ok((table, VersionId(identity.version_id)))
    }
}

/// The rows both scans read: one sink, one exact metric name, an optional exact native
/// service name, and `[start, end)` of point time.
struct Selection<'a> {
    metric_name: &'a str,
    service_name: Option<&'a str>,
    start: u64,
    end: u64,
}
fn selection_filter(
    selection: &Selection<'_>,
    sink: &str,
    series_keys: Option<&[Vec<u8>]>,
) -> Result<Expression, MetricSeriesError> {
    let mut predicate = and(
        and(
            eq(col("sink_id"), lit(sink.to_string())),
            eq(col("metric_name"), lit(selection.metric_name.to_owned())),
        ),
        and(
            gt_eq(col("time_unix_nano"), lit(selection.start)),
            lt(col("time_unix_nano"), lit(selection.end)),
        ),
    );
    if let Some(service) = selection.service_name {
        predicate = and(predicate, eq(col("service_name"), lit(service.to_owned())));
    }
    // Pushing matched keys only narrows the groups; the grouped result is filtered again, so
    // a key set too large for the SDK's expression bounds is read without it.
    if let Some(keys) = series_keys
        && let Some(keys) = or_collect(
            keys.iter()
                .map(|key| eq(col(SERIES_KEY), lit(key.as_slice()))),
        )
        && let Ok(pushed) = to_wire(and(predicate.clone(), keys))
    {
        return Ok(pushed);
    }
    Ok(wire(predicate)?)
}
fn wire(expression: VortexExpression) -> Result<Expression, DomainError> {
    to_wire(expression).map_err(|_| DomainError::Unavailable)
}

/// Every series of the selection, keyed by series key.
async fn series(
    table: &Table,
    selection: &Selection<'_>,
    sink: &str,
) -> Result<HashMap<Vec<u8>, SeriesInfo>, MetricSeriesError> {
    let result = aggregate(table, series_scan_options(selection, sink)?).await?;
    let mut out = HashMap::new();
    for key in series_keys(&result)? {
        let info = SeriesInfo::decode(&key, selection.metric_name)?;
        out.insert(key, info);
    }
    Ok(out)
}
fn series_scan_options(
    selection: &Selection<'_>,
    sink: &str,
) -> Result<ScanOptions, MetricSeriesError> {
    Ok(ScanOptions {
        columns: Some(vec![SERIES_KEY.into()]),
        filter: Some(selection_filter(selection, sink, None)?),
        emit: Some(Emit::Aggregate(Aggregate {
            groups: vec![SERIES_KEY.into()],
            aggregates: Vec::new(),
            max_groups: Some(MAX_GROUPS),
            limit: None,
            order_by: None,
        })),
        ..Default::default()
    })
}
/// The group keys of a series aggregate. A folded row means more series than one aggregate
/// keeps.
fn series_keys(batches: &[RecordBatch]) -> Result<Vec<Vec<u8>>, MetricSeriesError> {
    let mut keys = Vec::new();
    for batch in batches {
        let other: &BooleanArray = column(batch, OTHER_COLUMN)?;
        let values = binary_column(batch, SERIES_KEY)?;
        for (row, key) in values.into_iter().enumerate() {
            if folded(other, row)? {
                return Err(MetricSeriesError::BudgetExceeded);
            }
            keys.push(key.ok_or(DomainError::Unavailable)?);
        }
    }
    Ok(keys)
}

fn bucket_scan_options(
    selection: &Selection<'_>,
    sink: &str,
    plan: &BucketPlan,
    series_keys: Option<&[Vec<u8>]>,
) -> Result<ScanOptions, MetricSeriesError> {
    let column_aggregate =
        |name: &str, function: fn(ColumnAggregate) -> AggregateFunction, column: &str| {
            NamedAggregate {
                name: name.into(),
                function: function(ColumnAggregate {
                    column: column.into(),
                }),
                filter: None,
            }
        };
    let count = |name: &str, column: &str| NamedAggregate {
        name: name.into(),
        function: AggregateFunction::Count(CountAggregate {
            column: Some(column.into()),
        }),
        filter: None,
    };
    let mut projection = vec![
        NamedExpression::new(BUCKET, wire(bucket_index(plan))?),
        NamedExpression::new(SERIES_KEY, wire(col(SERIES_KEY))?),
    ];
    for column in ["value_double", "value_int", "count", "sum"] {
        projection.push(NamedExpression::new(column, wire(col(column))?));
    }
    Ok(ScanOptions {
        projection: Some(projection),
        filter: Some(selection_filter(selection, sink, series_keys)?),
        emit: Some(Emit::Aggregate(Aggregate {
            groups: vec![SERIES_KEY.into(), BUCKET.into()],
            aggregates: vec![
                count(N_DOUBLE, "value_double"),
                column_aggregate(SUM_DOUBLE, AggregateFunction::Sum, "value_double"),
                column_aggregate(MIN_DOUBLE, AggregateFunction::Min, "value_double"),
                column_aggregate(MAX_DOUBLE, AggregateFunction::Max, "value_double"),
                count(N_INT, "value_int"),
                column_aggregate(SUM_INT, AggregateFunction::Sum, "value_int"),
                column_aggregate(MIN_INT, AggregateFunction::Min, "value_int"),
                column_aggregate(MAX_INT, AggregateFunction::Max, "value_int"),
                count(N_COUNT, "count"),
                column_aggregate(SUM_COUNT, AggregateFunction::Sum, "count"),
                column_aggregate(MAX_COUNT, AggregateFunction::Max, "count"),
                count(N_SUM, "sum"),
                column_aggregate(SUM_SUM, AggregateFunction::Sum, "sum"),
                column_aggregate(MAX_SUM, AggregateFunction::Max, "sum"),
            ],
            max_groups: Some(MAX_GROUPS),
            limit: None,
            order_by: None,
        })),
        ..Default::default()
    })
}

/// Whole intervals from the scan start. The filter admits only rows at or after it; the clamp
/// keeps the unsigned subtraction defined for any row the projection sees first.
fn bucket_index(plan: &BucketPlan) -> VortexExpression {
    let start = plan.scan_start();
    let time = col("time_unix_nano");
    let from_start = case_when(vec![(lt(time.clone(), lit(start)), lit(start))], Some(time));
    binary(
        NumericOperator::Div,
        binary(NumericOperator::Sub, from_start, lit(start)),
        lit(plan.interval),
    )
}

/// Every batch of the scan's merged aggregate. An empty match may yield no batch.
async fn aggregate(table: &Table, options: ScanOptions) -> Result<Vec<RecordBatch>, DomainError> {
    let mut stream = table
        .scan(options)
        .await
        .map_err(query_error)?
        .into_stream();
    let mut batches = Vec::new();
    while let Some(batch) = stream.next_batch().await {
        batches.push(batch.map_err(query_error)?);
    }
    Ok(batches)
}

/// Per-series bucket statistics of the bucket aggregate, keyed by series key, then scan
/// bucket.
fn bucket_stats(
    batches: &[RecordBatch],
) -> Result<BTreeMap<Vec<u8>, BTreeMap<u64, BucketStats>>, MetricSeriesError> {
    let mut out: BTreeMap<Vec<u8>, BTreeMap<u64, BucketStats>> = BTreeMap::new();
    for batch in batches {
        let other: &BooleanArray = column(batch, OTHER_COLUMN)?;
        let keys = binary_column(batch, SERIES_KEY)?;
        let bucket: &UInt64Array = column(batch, BUCKET)?;
        let number = |name| Numbers::new(batch, name);
        let (n_double, sum_double, min_double, max_double) = (
            number(N_DOUBLE)?,
            number(SUM_DOUBLE)?,
            number(MIN_DOUBLE)?,
            number(MAX_DOUBLE)?,
        );
        let (n_int, sum_int, min_int, max_int) = (
            number(N_INT)?,
            number(SUM_INT)?,
            number(MIN_INT)?,
            number(MAX_INT)?,
        );
        let (n_count, sum_count, max_count) =
            (number(N_COUNT)?, number(SUM_COUNT)?, number(MAX_COUNT)?);
        let (n_sum, sum_sum, max_sum) = (number(N_SUM)?, number(SUM_SUM)?, number(MAX_SUM)?);
        for (row, key) in keys.into_iter().enumerate() {
            if folded(other, row)? {
                return Err(MetricSeriesError::BudgetExceeded);
            }
            let key = key.ok_or(DomainError::Unavailable)?;
            if bucket.is_null(row) {
                return Err(DomainError::Unavailable.into());
            }
            let (doubles, ints) = (n_double.count(row)?, n_int.count(row)?);
            let counts = n_count.count(row)?;
            let sums = n_sum.count(row)?;
            let stats = BucketStats {
                values: doubles + ints,
                value_sum: merge_sum(
                    (doubles > 0).then(|| sum_double.get(row)),
                    (ints > 0).then(|| sum_int.get(row)),
                ),
                value_min: extreme(min_double.get(row), min_int.get(row), f64::min),
                value_max: extreme(max_double.get(row), max_int.get(row), f64::max),
                counts,
                count_sum: sum_count.get(row).filter(|_| counts > 0),
                count_max: max_count.get(row),
                sums,
                sum_sum: sum_sum.get(row).filter(|_| sums > 0),
                sum_max: max_sum.get(row),
            };
            if out
                .entry(key)
                .or_default()
                .insert(bucket.value(row), stats)
                .is_some()
            {
                return Err(DomainError::Unavailable.into());
            }
        }
    }
    Ok(out)
}

/// The sum of both value columns; `None` when a column that has values summed to null
/// (integer overflow).
fn merge_sum(double: Option<Option<f64>>, int: Option<Option<f64>>) -> Option<f64> {
    let mut total = 0.0;
    for part in [double, int].into_iter().flatten() {
        total += part?;
    }
    Some(total)
}
fn extreme(a: Option<f64>, b: Option<f64>, pick: fn(f64, f64) -> f64) -> Option<f64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(pick(a, b)),
        (a, b) => a.or(b),
    }
}

/// Group the series, aggregate them and pick the one descriptor they share.
fn assemble(
    series: &[(SeriesInfo, BTreeMap<u64, BucketStats>)],
    request: &TimeseriesRequest,
    plan: BucketPlan,
    table_id: TableId,
    version_id: VersionId,
) -> Result<TimeseriesResult, MetricSeriesError> {
    let matched: Vec<_> = series
        .iter()
        .filter(|(info, _)| request.filters.iter().all(|f| f.matches(info)))
        .filter(|(_, buckets)| buckets.keys().any(|b| plan.in_window(*b)))
        .collect();
    let (definition, shape) = match single_definition(matched.iter().map(|(info, _)| info))? {
        Some(definition) => definition,
        // No series in the window: describe the metric by the series of the lead bucket, if any.
        None => {
            let definition = single_definition(series.iter().map(|(info, _)| info))?;
            return empty_result(table_id, version_id, plan, definition, request);
        }
    };
    let (time_aggregation, space_aggregation) = resolve(shape, request)?;
    let mut groups: BTreeMap<Vec<String>, Vec<Vec<(u32, f64)>>> = BTreeMap::new();
    for (info, buckets) in &matched {
        let group = request
            .group_by
            .iter()
            .map(|tag| info.tags.get(tag).cloned().unwrap_or_default())
            .collect();
        groups.entry(group).or_default().push(time_aggregate(
            buckets,
            shape,
            time_aggregation,
            &plan,
        ));
    }
    let lines = groups
        .into_iter()
        .map(|(values, lines)| TimeseriesLine {
            group: request.group_by.iter().cloned().zip(values).collect(),
            series_count: lines.len(),
            points: space_aggregate(lines.iter().map(Vec::as_slice), space_aggregation),
        })
        .collect();
    Ok(TimeseriesResult {
        table_id,
        version_id,
        plan,
        resolved: Some(ResolvedTimeseries {
            definition,
            time_aggregation,
            space_aggregation,
        }),
        matched_series: matched.len(),
        lines,
    })
}

fn resolve(
    shape: SeriesShape,
    request: &TimeseriesRequest,
) -> Result<(TimeAggregation, SpaceAggregation), MetricSeriesError> {
    let (time, space) = shape.default_aggregations();
    let time = request.time_aggregation.unwrap_or(time);
    shape.check(time)?;
    Ok((time, request.space_aggregation.unwrap_or(space)))
}

fn empty_result(
    table_id: TableId,
    version_id: VersionId,
    plan: BucketPlan,
    definition: Option<(MetricDefinitionRow, SeriesShape)>,
    request: &TimeseriesRequest,
) -> Result<TimeseriesResult, MetricSeriesError> {
    let resolved = definition
        .map(|(definition, shape)| {
            let (time_aggregation, space_aggregation) = resolve(shape, request)?;
            Ok::<_, MetricSeriesError>(ResolvedTimeseries {
                definition,
                time_aggregation,
                space_aggregation,
            })
        })
        .transpose()?;
    Ok(TimeseriesResult {
        table_id,
        version_id,
        plan,
        resolved,
        matched_series: 0,
        lines: Vec::new(),
    })
}

/// The descriptor all `series` share, `None` without series. Variants of one name (unit,
/// family, temporality or monotonicity) cannot be aggregated together.
fn single_definition<'a>(
    series: impl IntoIterator<Item = &'a SeriesInfo>,
) -> Result<Option<(MetricDefinitionRow, SeriesShape)>, MetricSeriesError> {
    let mut found: Option<&SeriesInfo> = None;
    for info in series {
        match found {
            None => found = Some(info),
            Some(first) if first.definition == info.definition => {}
            Some(_) => return Err(MetricSeriesError::Unsupported),
        }
    }
    Ok(found.map(|info| (info.definition.clone(), info.shape)))
}

/// The search response: counts before and after tag filters, matched descriptors and the tag
/// values of the matched series.
fn summarize_series(
    table_id: TableId,
    version_id: VersionId,
    series: &HashMap<Vec<u8>, SeriesInfo>,
    filters: &[SeriesTagFilter],
) -> SeriesSearchResult {
    let matched: Vec<&SeriesInfo> = series
        .values()
        .filter(|s| filters.iter().all(|f| f.matches(s)))
        .collect();
    let mut definitions = BTreeMap::new();
    let mut tags: BTreeMap<&SeriesTag, BTreeSet<&str>> = BTreeMap::new();
    for info in &matched {
        let d = &info.definition;
        definitions
            .entry((
                d.unit.as_str(),
                d.family as i32,
                d.aggregation_temporality,
                d.is_monotonic,
            ))
            .or_insert_with(|| d.clone());
        for (tag, value) in &info.tags {
            tags.entry(tag).or_default().insert(value);
        }
    }
    SeriesSearchResult {
        table_id,
        version_id,
        definitions: definitions.into_values().collect(),
        total_series: series.len(),
        matched_series: matched.len(),
        tags: tags
            .into_iter()
            .map(|(tag, values)| SeriesTagValues {
                tag: tag.clone(),
                values_truncated: values.len() > MAX_LISTED_TAG_VALUES,
                values: values
                    .into_iter()
                    .take(MAX_LISTED_TAG_VALUES)
                    .map(str::to_owned)
                    .collect(),
            })
            .collect(),
    }
}

fn folded(other: &BooleanArray, row: usize) -> Result<bool, DomainError> {
    if other.is_null(row) {
        return Err(DomainError::Unavailable);
    }
    Ok(other.value(row))
}
fn column<'a, T: 'static>(batch: &'a RecordBatch, name: &str) -> Result<&'a T, DomainError> {
    batch
        .column_by_name(name)
        .and_then(|a| a.as_any().downcast_ref())
        .ok_or(DomainError::Unavailable)
}
/// A binary group column, whether the result carries it as Binary, LargeBinary or BinaryView.
fn binary_column(batch: &RecordBatch, name: &str) -> Result<Vec<Option<Vec<u8>>>, DomainError> {
    let array = batch.column_by_name(name).ok_or(DomainError::Unavailable)?;
    let any = array.as_any();
    if let Some(values) = any.downcast_ref::<BinaryArray>() {
        return Ok(values.iter().map(|v| v.map(<[u8]>::to_vec)).collect());
    }
    if let Some(values) = any.downcast_ref::<LargeBinaryArray>() {
        return Ok(values.iter().map(|v| v.map(<[u8]>::to_vec)).collect());
    }
    if let Some(values) = any.downcast_ref::<BinaryViewArray>() {
        return Ok(values.iter().map(|v| v.map(<[u8]>::to_vec)).collect());
    }
    Err(DomainError::Unavailable)
}

/// A numeric aggregate column read as `f64`, whichever integer or float type it has.
enum Numbers<'a> {
    Float(&'a Float64Array),
    Int(&'a Int64Array),
    UInt(&'a UInt64Array),
}
impl<'a> Numbers<'a> {
    fn new(batch: &'a RecordBatch, name: &str) -> Result<Self, DomainError> {
        let any = batch
            .column_by_name(name)
            .ok_or(DomainError::Unavailable)?
            .as_any();
        if let Some(v) = any.downcast_ref() {
            return Ok(Self::Float(v));
        }
        if let Some(v) = any.downcast_ref() {
            return Ok(Self::Int(v));
        }
        if let Some(v) = any.downcast_ref() {
            return Ok(Self::UInt(v));
        }
        Err(DomainError::Unavailable)
    }
    fn get(&self, row: usize) -> Option<f64> {
        match self {
            Self::Float(v) => (!v.is_null(row)).then(|| v.value(row)),
            Self::Int(v) => (!v.is_null(row)).then(|| v.value(row) as f64),
            Self::UInt(v) => (!v.is_null(row)).then(|| v.value(row) as f64),
        }
    }
    /// A count column: non-null and unsigned.
    fn count(&self, row: usize) -> Result<u64, DomainError> {
        match self {
            Self::UInt(v) if !v.is_null(row) => Ok(v.value(row)),
            _ => Err(DomainError::Unavailable),
        }
    }
}

#[cfg(test)]
mod tests;
