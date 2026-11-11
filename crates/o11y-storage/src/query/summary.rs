//! Bounded log counts for the explorer's volume chart and value facets. A summary uses the
//! same native predicates and delegated authority as search, so it counts exactly the records
//! a search of the same window would select. Counts are exact for the records inspected;
//! inspection bounds are reported, never extrapolated.
use std::collections::HashMap;

use super::*;

/// Most buckets one summary returns.
pub const MAX_SUMMARY_BUCKETS: usize = 240;
/// Most matching records one summary inspects before it reports a partial result.
pub const MAX_SUMMARY_ROWS: usize = 1_000_000;
/// Distinct values tracked per facet; later new values count toward `other`.
const MAX_TRACKED_VALUES: usize = 1_024;
/// Values listed per facet, highest count first.
const LISTED_VALUES: usize = 10;
const SUMMARY_BATCH_ROWS: usize = 8_192;
const SUMMARY_COLUMNS: [&str; 5] = [
    "time_unix_nano",
    "observed_time_unix_nano",
    "ingested_at_unix_nano",
    "severity_number",
    "service_name",
];

/// Domain request, not an HTTP DTO. Filters have the same meaning as [`SearchLogsRequest`].
#[derive(Clone, Debug)]
pub struct SummarizeLogsRequest {
    pub start_time_unix_nanos: u64,
    pub end_time_unix_nanos: u64,
    pub service_name: Option<String>,
    pub trace_id: Option<[u8; 16]>,
    pub span_id: Option<[u8; 8]>,
    pub resource_filters: Vec<ResourceStringFilter>,
    pub minimum_severity: Option<i32>,
    pub body_contains: Option<String>,
    pub attribute_filters: Vec<AttributeFilter>,
    /// Requested equal-width buckets across the window, from 1 to [`MAX_SUMMARY_BUCKETS`].
    pub bucket_count: usize,
    /// Stop after this many matching records and report [`LogSummaryLimit::Rows`].
    pub max_rows: usize,
    /// Stop reading further batches after this instant and report [`LogSummaryLimit::Time`].
    pub soft_deadline: Instant,
    /// Fail with `DeadlineExceeded` when a read is still outstanding at this instant.
    pub deadline: Instant,
}
impl SummarizeLogsRequest {
    /// The equivalent search filter. Its row and byte bounds are unused by summaries.
    fn filter(&self) -> SearchLogsRequest {
        SearchLogsRequest {
            start_time_unix_nanos: self.start_time_unix_nanos,
            end_time_unix_nanos: self.end_time_unix_nanos,
            service_name: self.service_name.clone(),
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
        if self.bucket_count == 0
            || self.bucket_count > MAX_SUMMARY_BUCKETS
            || self.max_rows == 0
            || self.max_rows > MAX_SUMMARY_ROWS
            || self.soft_deadline > self.deadline
        {
            return Err(DomainError::Invalid);
        }
        self.filter().validate()
    }
    /// Width of each bucket. The last bucket can be narrower, ending at the exclusive end.
    fn bucket_width(&self) -> u64 {
        (self.end_time_unix_nanos - self.start_time_unix_nanos).div_ceil(self.bucket_count as u64)
    }
}

/// Record counts by OpenTelemetry severity range.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LogSeverityCounts {
    /// Severity number 0, or a value outside 1 to 24.
    pub unspecified: u32,
    pub trace: u32,
    pub debug: u32,
    pub info: u32,
    pub warn: u32,
    pub error: u32,
    pub fatal: u32,
}
impl LogSeverityCounts {
    fn add(&mut self, severity: i32) {
        let count = match severity {
            1..=4 => &mut self.trace,
            5..=8 => &mut self.debug,
            9..=12 => &mut self.info,
            13..=16 => &mut self.warn,
            17..=20 => &mut self.error,
            21..=24 => &mut self.fatal,
            _ => &mut self.unspecified,
        };
        *count += 1;
    }
}

/// The most frequent values of one field, highest count first, then by value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogFacetCounts {
    /// At most ten values. `None` counts stored nulls.
    pub values: Vec<(Option<String>, u32)>,
    /// Records whose values are not listed, including untracked values.
    pub other: u32,
    /// False when more distinct values appeared than the tracking bound.
    pub complete: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogSummaryLimit {
    Rows,
    Time,
}

/// Counts over one exact Table version. With a limit, counts cover only the records
/// inspected before it, in stored order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogSummary {
    pub table_id: TableId,
    pub version_id: VersionId,
    pub start_time_unix_nanos: u64,
    pub bucket_width_nanos: u64,
    pub buckets: Vec<LogSeverityCounts>,
    pub severities: LogSeverityCounts,
    pub services: LogFacetCounts,
    /// Configured resource columns, in configuration order.
    pub resources: Vec<(String, LogFacetCounts)>,
    pub matched_rows: u32,
    pub truncation: Option<LogSummaryLimit>,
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
        let scan = table
            .scan(summary_scan_options(
                &request,
                &sink,
                &self.resource_promotions,
            )?)
            .await
            .map_err(query_error)?;
        validate_resource_schema(scan.schema().as_ref(), &self.resource_promotions)?;
        let mut summary = SummaryAccumulator::new(&request, &self.resource_promotions);
        let mut stream = scan.into_stream();
        let mut truncation = None;
        loop {
            if Instant::now() >= request.soft_deadline {
                truncation = Some(LogSummaryLimit::Time);
                break;
            }
            let Some(batch) = stream.next_batch().await else {
                break;
            };
            if summary.consume(&batch.map_err(query_error)?, request.max_rows)? {
                truncation = Some(LogSummaryLimit::Rows);
                break;
            }
        }
        Ok(summary.finish(
            self.table_id.clone(),
            VersionId(identity.version_id),
            truncation,
        ))
    }
}

fn summary_scan_options(
    request: &SummarizeLogsRequest,
    sink: &SinkId,
    promotions: &[ResourceStringPromotion],
) -> Result<ScanOptions, DomainError> {
    Ok(ScanOptions {
        columns: Some(
            SUMMARY_COLUMNS
                .iter()
                .map(|v| v.to_string())
                .chain(promotions.iter().map(|v| v.column_name.clone()))
                .collect(),
        ),
        filter: Some(log_filter(&request.filter(), sink)?),
        // One extra record distinguishes an exact count from a reached bound.
        limit: Some(request.max_rows as u64 + 1),
        batch_rows: Some(SUMMARY_BATCH_ROWS),
        ..Default::default()
    })
}

#[derive(Default)]
struct FacetAccumulator {
    values: HashMap<String, u32>,
    nulls: u32,
    untracked: u32,
}
impl FacetAccumulator {
    fn add(&mut self, value: Option<&str>) {
        match value {
            None => self.nulls += 1,
            Some(value) => {
                if let Some(count) = self.values.get_mut(value) {
                    *count += 1;
                } else if self.values.len() < MAX_TRACKED_VALUES {
                    self.values.insert(value.to_owned(), 1);
                } else {
                    self.untracked += 1;
                }
            }
        }
    }
    fn finish(self) -> LogFacetCounts {
        let mut values = self
            .values
            .into_iter()
            .map(|(value, count)| (Some(value), count))
            .chain((self.nulls > 0).then_some((None, self.nulls)))
            .collect::<Vec<_>>();
        values.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let other = values
            .iter()
            .skip(LISTED_VALUES)
            .map(|(_, count)| *count)
            .sum::<u32>()
            + self.untracked;
        values.truncate(LISTED_VALUES);
        LogFacetCounts {
            values,
            other,
            complete: self.untracked == 0,
        }
    }
}

struct SummaryAccumulator {
    start: u64,
    end: u64,
    width: u64,
    buckets: Vec<LogSeverityCounts>,
    severities: LogSeverityCounts,
    services: FacetAccumulator,
    resources: Vec<(String, FacetAccumulator)>,
    matched: usize,
}
impl SummaryAccumulator {
    fn new(request: &SummarizeLogsRequest, promotions: &[ResourceStringPromotion]) -> Self {
        let width = request.bucket_width();
        let span = request.end_time_unix_nanos - request.start_time_unix_nanos;
        Self {
            start: request.start_time_unix_nanos,
            end: request.end_time_unix_nanos,
            width,
            buckets: vec![LogSeverityCounts::default(); span.div_ceil(width) as usize],
            severities: LogSeverityCounts::default(),
            services: FacetAccumulator::default(),
            resources: promotions
                .iter()
                .map(|value| (value.column_name.clone(), FacetAccumulator::default()))
                .collect(),
            matched: 0,
        }
    }

    /// Count a batch's records. Returns true when a record past `max_rows` was seen.
    fn consume(&mut self, batch: &RecordBatch, max_rows: usize) -> Result<bool, DomainError> {
        let time: &UInt64Array = column(batch, "time_unix_nano")?;
        let observed: &UInt64Array = column(batch, "observed_time_unix_nano")?;
        let ingested: &UInt64Array = column(batch, "ingested_at_unix_nano")?;
        let severity: &Int32Array = column(batch, "severity_number")?;
        let service: &StringArray = column(batch, "service_name")?;
        let resources = self
            .resources
            .iter()
            .map(|(name, _)| column::<StringArray>(batch, name))
            .collect::<Result<Vec<_>, _>>()?;
        for row in 0..batch.num_rows() {
            if self.matched == max_rows {
                return Ok(true);
            }
            if [
                time.is_null(row),
                observed.is_null(row),
                ingested.is_null(row),
            ]
            .into_iter()
            .any(|null| null)
                || severity.is_null(row)
            {
                return Err(DomainError::Unavailable);
            }
            // The same clock priority the native window predicate used to select the record.
            let at = [time.value(row), observed.value(row), ingested.value(row)]
                .into_iter()
                .find(|value| *value != 0)
                .unwrap_or(0);
            if at < self.start || at >= self.end {
                // The native predicate admitted a record outside the window: never miscount it.
                return Err(DomainError::Unavailable);
            }
            let level = severity.value(row);
            self.buckets[((at - self.start) / self.width) as usize].add(level);
            self.severities.add(level);
            self.services
                .add((!service.is_null(row)).then(|| service.value(row)));
            for ((_, facet), values) in self.resources.iter_mut().zip(&resources) {
                facet.add((!values.is_null(row)).then(|| values.value(row)));
            }
            self.matched += 1;
        }
        Ok(false)
    }

    fn finish(
        self,
        table_id: TableId,
        version_id: VersionId,
        truncation: Option<LogSummaryLimit>,
    ) -> LogSummary {
        LogSummary {
            table_id,
            version_id,
            start_time_unix_nanos: self.start,
            bucket_width_nanos: self.width,
            buckets: self.buckets,
            severities: self.severities,
            services: self.services.finish(),
            resources: self
                .resources
                .into_iter()
                .map(|(name, facet)| (name, facet.finish()))
                .collect(),
            // Bounded by MAX_SUMMARY_ROWS, which fits u32.
            matched_rows: self.matched as u32,
            truncation,
        }
    }
}

#[cfg(test)]
mod tests;
