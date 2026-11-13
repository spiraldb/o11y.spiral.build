//! Log counts for the explorer's volume chart and value facets. Each grouped scan applies
//! native search predicates to the same authorized Table version. In the explorer, a field's
//! own selection is omitted from its counts so alternative values remain visible.
use arrow_array::{BooleanArray, StringViewArray, UInt8Array};
use spiral::Table;
use spiral::case_when;
use spiral::emit::{Aggregate, Emit, OTHER_COLUMN, ROWS_COLUMN};
use vortex_array::expr::{Expression as VortexExpression, binary, lt_eq};
use vortex_array::scalar_fn::fns::operators::Operator;

use super::*;

/// Most buckets one summary returns.
pub const MAX_SUMMARY_BUCKETS: usize = 240;
/// Distinct values counted per facet; a facet with more is incomplete.
const MAX_TRACKED_VALUES: u32 = 1_024;
/// Values listed per facet, highest count first.
const LISTED_VALUES: usize = 10;
/// Output columns of the volume aggregate; no log Table column has these names.
const BUCKET: &str = "summary_bucket";
const BAND: &str = "summary_band";
/// Unspecified, then the six OpenTelemetry severity ranges.
const SEVERITY_BANDS: usize = 7;

/// Domain request, not an HTTP DTO. Filters have the same meaning as [`SearchLogsRequest`].
#[derive(Clone, Debug)]
pub struct SummarizeLogsRequest {
    pub start_time_unix_nanos: u64,
    pub end_time_unix_nanos: u64,
    pub service_name: Option<String>,
    pub http_method: Option<String>,
    pub http_status_code: Option<i64>,
    pub trace_id: Option<[u8; 16]>,
    pub span_id: Option<[u8; 8]>,
    pub resource_filters: Vec<ResourceStringFilter>,
    pub minimum_severity: Option<i32>,
    pub exclude_own_facet_filter: bool,
    pub body_contains: Option<String>,
    pub attribute_filters: Vec<AttributeFilter>,
    /// Requested equal-width buckets across the window, from 1 to [`MAX_SUMMARY_BUCKETS`].
    pub bucket_count: usize,
    /// Fail with `DeadlineExceeded` when counting is still outstanding at this instant.
    pub deadline: Instant,
}
impl SummarizeLogsRequest {
    /// The equivalent search filter. Its row and byte bounds are unused by summaries.
    fn filter(&self) -> SearchLogsRequest {
        SearchLogsRequest {
            start_time_unix_nanos: self.start_time_unix_nanos,
            end_time_unix_nanos: self.end_time_unix_nanos,
            service_name: self.service_name.clone(),
            http_method: self.http_method.clone(),
            http_status_code: self.http_status_code,
            trace_id: self.trace_id,
            span_id: self.span_id,
            resource_filters: self.resource_filters.clone(),
            minimum_severity: self.minimum_severity,
            body_contains: self.body_contains.clone(),
            attribute_filters: self.attribute_filters.clone(),
            attribute_columns: Vec::new(),
            max_rows: 1,
            max_response_bytes: RESPONSE_OVERHEAD,
            deadline: self.deadline,
        }
    }
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.bucket_count == 0 || self.bucket_count > MAX_SUMMARY_BUCKETS {
            return Err(DomainError::Invalid);
        }
        self.filter().validate()
    }
    /// Width of each bucket. The last bucket can be narrower, ending at the exclusive end.
    fn bucket_width(&self) -> u64 {
        (self.end_time_unix_nanos - self.start_time_unix_nanos).div_ceil(self.bucket_count as u64)
    }
    /// Buckets that cover the window at [`Self::bucket_width`]; can be fewer than requested.
    fn buckets(&self) -> usize {
        (self.end_time_unix_nanos - self.start_time_unix_nanos).div_ceil(self.bucket_width())
            as usize
    }
}

/// Record counts by OpenTelemetry severity range.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LogSeverityCounts {
    /// Severity number 0, or a value outside 1 to 24.
    pub unspecified: u64,
    pub trace: u64,
    pub debug: u64,
    pub info: u64,
    pub warn: u64,
    pub error: u64,
    pub fatal: u64,
}
impl LogSeverityCounts {
    /// Add `rows` to a band of [`severity_band`]; `None` for a band outside it.
    fn add(&mut self, band: u8, rows: u64) -> Option<()> {
        let count = match band {
            0 => &mut self.unspecified,
            1 => &mut self.trace,
            2 => &mut self.debug,
            3 => &mut self.info,
            4 => &mut self.warn,
            5 => &mut self.error,
            6 => &mut self.fatal,
            _ => return None,
        };
        *count = count.checked_add(rows)?;
        Some(())
    }
}

/// The most frequent values of one field, highest count first, then by value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogFacetCounts {
    /// At most ten values. `None` counts stored nulls.
    pub values: Vec<(Option<String>, u64)>,
    /// Records whose values are not listed.
    pub other: u64,
    /// False when more distinct values appeared than the counting bound. Listed values are
    /// then the most frequent of those counted, and their counts can be low.
    pub complete: bool,
}

/// Bounded counts grouped by the nullable native HTTP integer status.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogHttpStatusCounts {
    pub values: Vec<(Option<i64>, u64)>,
    pub other: u64,
    pub complete: bool,
}

/// Exact counts over one Table version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogSummary {
    pub table_id: TableId,
    pub version_id: VersionId,
    pub start_time_unix_nanos: u64,
    pub bucket_width_nanos: u64,
    pub buckets: Vec<LogSeverityCounts>,
    pub severities: LogSeverityCounts,
    pub services: LogFacetCounts,
    /// None means these fields are not declared, rather than null data values.
    pub http_status_codes: Option<LogHttpStatusCounts>,
    /// Configured resource columns, in configuration order.
    pub resources: Vec<(String, LogFacetCounts)>,
    pub matched_rows: u64,
}

impl SpiralLogsSearcher {
    pub async fn summarize(
        &self,
        snapshot: &SinkSnapshot,
        request: SummarizeLogsRequest,
    ) -> Result<LogSummary, DomainError> {
        request.validate()?;
        snapshot.validate()?;
        let destination = snapshot
            .destinations
            .iter()
            .find(|v| v.signal == Signal::Logs)
            .ok_or(DomainError::Invalid)?;
        if snapshot.installation != self.installation || destination.table_id != self.table_id {
            return Err(DomainError::NotFound);
        }
        let deadline = request.deadline;
        timeout_at(
            deadline.into(),
            self.summarize_before_deadline(request, snapshot.reference.id.clone()),
        )
        .await
        .map_err(|_| DomainError::DeadlineExceeded)?
    }

    async fn summarize_before_deadline(
        &self,
        request: SummarizeLogsRequest,
        sink: SinkId,
    ) -> Result<LogSummary, DomainError> {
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
        // Membership is checked only after the delegated read and exact Table identity check.
        validate_filter_membership(&request.resource_filters, &self.resource_promotions)?;
        let description = table.schema_definition().await.map_err(query_error)?;
        validate_resource_schema(description.schema.as_ref(), &self.resource_promotions)?;
        let http_columns_available = http_columns_available(&description);
        validate_http_definitions_if_configured(&table, http_columns_available).await?;
        validate_http_filters(&request.filter(), http_columns_available)?;
        let http_status = async {
            if http_columns_available {
                http_status_facet(&table, &request, &sink).await.map(Some)
            } else {
                Ok(None)
            }
        };
        let resources = async {
            let mut facets = Vec::with_capacity(self.resource_promotions.len());
            for promotion in &self.resource_promotions {
                let column = &promotion.column_name;
                let counts = facet(&table, &request, &sink, column, true).await?;
                facets.push((column.clone(), counts));
            }
            Ok::<_, DomainError>(facets)
        };
        let ((buckets, severities, matched_rows), services, resources, http_status_codes) = tokio::try_join!(
            volume(&table, &request, &sink),
            facet(&table, &request, &sink, "service_name", false),
            resources,
            http_status,
        )?;
        Ok(LogSummary {
            table_id: self.table_id.clone(),
            version_id: VersionId(identity.version_id),
            start_time_unix_nanos: request.start_time_unix_nanos,
            bucket_width_nanos: request.bucket_width(),
            buckets,
            severities,
            services,
            http_status_codes,
            resources,
            matched_rows,
        })
    }
}

/// The scan's single merged aggregate result.
async fn aggregate(table: &Table, options: ScanOptions) -> Result<RecordBatch, DomainError> {
    let mut stream = table
        .scan(options)
        .await
        .map_err(query_error)?
        .into_stream();
    let result = stream
        .next_batch()
        .await
        .ok_or(DomainError::Unavailable)?
        .map_err(query_error)?;
    if stream.next_batch().await.is_some() {
        return Err(DomainError::Unavailable);
    }
    Ok(result)
}

/// Counts by bucket and severity band, the window's severity totals and its total.
async fn volume(
    table: &Table,
    request: &SummarizeLogsRequest,
    sink: &SinkId,
) -> Result<(Vec<LogSeverityCounts>, LogSeverityCounts, u64), DomainError> {
    let result = aggregate(table, volume_scan_options(request, sink)?).await?;
    volume_counts(&result, request.buckets())
}

fn volume_scan_options(
    request: &SummarizeLogsRequest,
    sink: &SinkId,
) -> Result<ScanOptions, DomainError> {
    let expression = |expression| Expression::new(expression).map_err(|_| DomainError::Invalid);
    let mut filter = request.filter();
    if request.exclude_own_facet_filter {
        filter.minimum_severity = None;
    }
    Ok(ScanOptions {
        projection: Some(vec![
            NamedExpression::new(BUCKET, expression(bucket_index(request)?)?),
            NamedExpression::new(BAND, expression(severity_band()?)?),
        ]),
        filter: Some(log_filter(&filter, sink)?),
        emit: Some(Emit::Aggregate(Aggregate {
            groups: vec![BUCKET.into(), BAND.into()],
            aggregates: Vec::new(),
            // Every possible group, so none fold into the other row.
            max_groups: Some((request.buckets() * SEVERITY_BANDS) as u32),
        })),
        ..Default::default()
    })
}

/// The record's bucket: the log time used for window filtering (nonzero event time, then
/// observed time, then ingestion time), as whole bucket widths from the window start.
fn bucket_index(request: &SummarizeLogsRequest) -> Result<VortexExpression, DomainError> {
    let invalid = |_| DomainError::Invalid;
    let start = request.start_time_unix_nanos;
    let time = case_when(
        vec![
            (gt(col("time_unix_nano"), lit(0_u64)), col("time_unix_nano")),
            (
                gt(col("observed_time_unix_nano"), lit(0_u64)),
                col("observed_time_unix_nano"),
            ),
        ],
        Some(col("ingested_at_unix_nano")),
    )
    .map_err(invalid)?;
    // The filter admits only records in the window. Clamping keeps the subtraction defined
    // for any row the projection might see before the filter applies.
    let from_start =
        case_when(vec![(lt(time.clone(), lit(start)), lit(start))], Some(time)).map_err(invalid)?;
    Ok(binary(
        Operator::Div,
        binary(Operator::Sub, from_start, lit(start)),
        lit(request.bucket_width()),
    ))
}

/// 0 for severity number 0 or outside 1 to 24, then 1 to 6 for TRACE to FATAL.
fn severity_band() -> Result<VortexExpression, DomainError> {
    let severity = || col("severity_number");
    let branches = (1_u8..=6)
        .map(|band| {
            let low = i32::from(band) * 4 - 3;
            (
                and(gt_eq(severity(), lit(low)), lt_eq(severity(), lit(low + 3))),
                lit(band),
            )
        })
        .collect();
    case_when(branches, Some(lit(0_u8))).map_err(|_| DomainError::Invalid)
}

fn volume_counts(
    result: &RecordBatch,
    buckets: usize,
) -> Result<(Vec<LogSeverityCounts>, LogSeverityCounts, u64), DomainError> {
    let bucket: &UInt64Array = column(result, BUCKET)?;
    let band: &UInt8Array = column(result, BAND)?;
    let rows: &UInt64Array = column(result, ROWS_COLUMN)?;
    let other: &BooleanArray = column(result, OTHER_COLUMN)?;
    let mut counts = vec![LogSeverityCounts::default(); buckets];
    let mut severities = LogSeverityCounts::default();
    let mut matched = 0_u64;
    for row in 0..result.num_rows() {
        // Every group fits under the cap, and the filter admits only in-window clocks: a
        // folded, null or out-of-range group means the counts cannot be trusted.
        if other.is_null(row) || other.value(row) || bucket.is_null(row) || band.is_null(row) {
            return Err(DomainError::Unavailable);
        }
        let n = rows.value(row);
        let index = usize::try_from(bucket.value(row)).map_err(|_| DomainError::Unavailable)?;
        counts
            .get_mut(index)
            .and_then(|counts| counts.add(band.value(row), n))
            .ok_or(DomainError::Unavailable)?;
        severities
            .add(band.value(row), n)
            .ok_or(DomainError::Unavailable)?;
        matched = matched.checked_add(n).ok_or(DomainError::Unavailable)?;
    }
    Ok((counts, severities, matched))
}

/// The most frequent values of a string column among matching records.
async fn facet(
    table: &Table,
    request: &SummarizeLogsRequest,
    sink: &SinkId,
    column_name: &str,
    require_nullable: bool,
) -> Result<LogFacetCounts, DomainError> {
    let result = aggregate(table, facet_scan_options(request, sink, column_name)?).await?;
    let field = result
        .schema()
        .field_with_name(column_name)
        .map_err(|_| DomainError::Unavailable)?
        .clone();
    // A promoted resource column is a nullable string, as search requires.
    if require_nullable && !field.is_nullable() {
        return Err(DomainError::Unavailable);
    }
    facet_counts(&result, column_name)
}

fn facet_scan_options(
    request: &SummarizeLogsRequest,
    sink: &SinkId,
    column_name: &str,
) -> Result<ScanOptions, DomainError> {
    let mut filter = request.filter();
    if request.exclude_own_facet_filter {
        if column_name == "service_name" {
            filter.service_name = None;
        } else {
            filter
                .resource_filters
                .retain(|f| f.column_name != column_name);
        }
    }
    Ok(ScanOptions {
        columns: Some(vec![column_name.into()]),
        filter: Some(log_filter(&filter, sink)?),
        emit: Some(Emit::Aggregate(Aggregate {
            groups: vec![column_name.into()],
            aggregates: Vec::new(),
            max_groups: Some(MAX_TRACKED_VALUES),
        })),
        ..Default::default()
    })
}

fn facet_counts(result: &RecordBatch, column_name: &str) -> Result<LogFacetCounts, DomainError> {
    let values = strings(result, column_name)?;
    let rows: &UInt64Array = column(result, ROWS_COLUMN)?;
    let other: &BooleanArray = column(result, OTHER_COLUMN)?;
    let mut counts = LogFacetCounts {
        complete: true,
        ..Default::default()
    };
    let mut listed = Vec::with_capacity(values.len());
    for (row, value) in values.into_iter().enumerate() {
        let n = rows.value(row);
        if other.is_null(row) {
            return Err(DomainError::Unavailable);
        }
        if other.value(row) {
            counts.complete = false;
            counts.other = counts
                .other
                .checked_add(n)
                .ok_or(DomainError::Unavailable)?;
        } else {
            listed.push((value, n));
        }
    }
    listed.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    for (_, n) in listed.iter().skip(LISTED_VALUES) {
        counts.other = counts
            .other
            .checked_add(*n)
            .ok_or(DomainError::Unavailable)?;
    }
    listed.truncate(LISTED_VALUES);
    counts.values = listed;
    Ok(counts)
}

async fn http_status_facet(
    table: &Table,
    request: &SummarizeLogsRequest,
    sink: &SinkId,
) -> Result<LogHttpStatusCounts, DomainError> {
    let result = aggregate(
        table,
        facet_scan_options(request, sink, HTTP_STATUS_COLUMN)?,
    )
    .await?;
    http_status_counts(&result)
}

fn http_status_counts(result: &RecordBatch) -> Result<LogHttpStatusCounts, DomainError> {
    let values: &Int64Array = column(result, HTTP_STATUS_COLUMN)?;
    let rows: &UInt64Array = column(result, ROWS_COLUMN)?;
    let other: &BooleanArray = column(result, OTHER_COLUMN)?;
    let mut counts = LogHttpStatusCounts {
        complete: true,
        ..Default::default()
    };
    let mut listed = Vec::new();
    for row in 0..result.num_rows() {
        if rows.is_null(row) || other.is_null(row) {
            return Err(DomainError::Unavailable);
        }
        let n = rows.value(row);
        if other.value(row) {
            counts.complete = false;
            counts.other = counts
                .other
                .checked_add(n)
                .ok_or(DomainError::Unavailable)?;
        } else {
            listed.push(((!values.is_null(row)).then(|| values.value(row)), n));
        }
    }
    listed.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    for (_, n) in listed.iter().skip(LISTED_VALUES) {
        counts.other = counts
            .other
            .checked_add(*n)
            .ok_or(DomainError::Unavailable)?;
    }
    listed.truncate(LISTED_VALUES);
    counts.values = listed;
    Ok(counts)
}

/// A string group column, whether the result carries it as Utf8 or Utf8View.
fn strings(result: &RecordBatch, name: &str) -> Result<Vec<Option<String>>, DomainError> {
    let array = result
        .column_by_name(name)
        .ok_or(DomainError::Unavailable)?;
    if let Some(values) = array.as_any().downcast_ref::<StringArray>() {
        return Ok(values.iter().map(|v| v.map(str::to_owned)).collect());
    }
    if let Some(values) = array.as_any().downcast_ref::<StringViewArray>() {
        return Ok(values.iter().map(|v| v.map(str::to_owned)).collect());
    }
    Err(DomainError::Unavailable)
}

#[cfg(test)]
mod tests;
