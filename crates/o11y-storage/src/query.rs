//! Bounded stored-order log reads. The host supplies current delegated user ∩ installation
//! authority; no installation/producer fallback, cache, cursor or embedded engine exists.
use std::time::Instant;

use arrow_array::{
    Array, BinaryArray, Int32Array, RecordBatch, StringArray, UInt32Array, UInt64Array,
};
use o11y_model::{
    DomainError, InstallationScope, Signal, SinkId, SinkSnapshot, TableId, VersionId,
};
use spiral::{Error as SdkError, Expression, Project, ScanOptions};
use tokio::time::timeout_at;
use vortex_array::expr::{and, col, eq, gt, gt_eq, lit, lt, or};

use crate::{StorageError, storage_error};

const MAX_ROWS: usize = 1_000;
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const RESPONSE_OVERHEAD: usize = 4096;
const COLUMNS: [&str; 12] = [
    "time_unix_nano",
    "observed_time_unix_nano",
    "ingested_at_unix_nano",
    "severity_number",
    "severity_text",
    "service_name",
    "body_text",
    "trace_id",
    "span_id",
    "flags",
    "event_name",
    "sink_revision",
];

/// Domain request, not an HTTP DTO. The time interval is [start,end), in exact u64 nanos.
/// Search uses nonzero event time, otherwise nonzero observed time (the OTel timestamp
/// fallback). As an app search policy, when both are zero it uses nonzero ingestion time.
/// All-zero clocks remain unknown and are excluded. Raw clocks and retained protobufs
/// are never rewritten or replaced. Stored nulls are not zero/missing sentinels: a null
/// needed to choose priority causes a native nonmatch, and any selected row with a null
/// required clock fails decoding.
#[derive(Clone, Debug)]
pub struct SearchLogsRequest {
    pub start_time_unix_nanos: u64,
    pub end_time_unix_nanos: u64,
    /// Exact source resource `service.name`. `None` is unconstrained; `Some("")` matches an
    /// explicitly empty string and does not match a missing/null service.
    pub service_name: Option<String>,
    /// Exact nonzero native trace ID; matching can cross services unless service_name is set.
    pub trace_id: Option<[u8; 16]>,
    /// Exact nonzero native span ID. Requires trace_id because span IDs alone are not unique.
    pub span_id: Option<[u8; 8]>,
    pub minimum_severity: Option<i32>,
    /// Literal, case-sensitive substring; never regex or SQL.
    pub body_contains: Option<String>,
    pub max_rows: usize,
    /// Conservative JSON row budget, including 4096 bytes reserved for result metadata.
    /// The HTTP host must still cap its final serialized wire response.
    pub max_response_bytes: usize,
    pub deadline: Instant,
}
impl SearchLogsRequest {
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.start_time_unix_nanos >= self.end_time_unix_nanos
            || self
                .trace_id
                .is_some_and(|id| id.iter().all(|byte| *byte == 0))
            || self
                .span_id
                .is_some_and(|id| id.iter().all(|byte| *byte == 0))
            || (self.span_id.is_some() && self.trace_id.is_none())
            || self.max_rows == 0
            || self.max_rows > MAX_ROWS
            || self.max_response_bytes < RESPONSE_OVERHEAD
            || self.max_response_bytes > MAX_RESPONSE_BYTES
            || self
                .minimum_severity
                .is_some_and(|v| !(0..=24).contains(&v))
            || self
                .service_name
                .as_ref()
                .is_some_and(|value| value.len() > 1024)
            || self
                .body_contains
                .as_ref()
                .is_some_and(|value| value.is_empty() || value.len() > 1024)
        {
            return Err(DomainError::Invalid);
        }
        if self.deadline <= Instant::now() {
            return Err(DomainError::DeadlineExceeded);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogRow {
    pub time_unix_nanos: u64,
    pub observed_time_unix_nanos: u64,
    pub ingested_at_unix_nanos: u64,
    pub severity_number: i32,
    pub severity_text: String,
    pub service_name: Option<String>,
    /// Null for non-string or absent bodies; original typed values remain in storage.
    pub body_text: Option<String>,
    pub trace_id: Vec<u8>,
    pub span_id: Vec<u8>,
    pub flags: u32,
    pub event_name: String,
    pub sink_revision: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogSearchLimit {
    Rows,
    ResponseBytes,
}
/// Rows are in stored order at this exact immutable Table version, never latest-first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchLogsResult {
    pub table_id: TableId,
    pub version_id: VersionId,
    pub rows: Vec<LogRow>,
    /// None means the matching scan completed at this exact snapshot, not event-time completeness.
    pub truncation: Option<LogSearchLimit>,
}

/// Trusted resolved target whose Project MUST use this request's current delegated user
/// authority intersected with the installation. Persistence scope alone is not authorization.
pub struct SpiralLogsSearcher {
    project: Project,
    branch: String,
    path: String,
    installation: InstallationScope,
    table_id: TableId,
}
impl SpiralLogsSearcher {
    pub fn new(
        delegated_user_project: Project,
        branch: String,
        path: String,
        installation: InstallationScope,
        table_id: TableId,
    ) -> Result<Self, DomainError> {
        if branch.is_empty() || path.is_empty() {
            return Err(DomainError::Invalid);
        }
        Ok(Self {
            project: delegated_user_project,
            branch,
            path,
            installation,
            table_id,
        })
    }
    pub async fn search(
        &self,
        snapshot: &SinkSnapshot,
        request: SearchLogsRequest,
    ) -> Result<SearchLogsResult, DomainError> {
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
            self.search_before_deadline(request, snapshot.reference.id.clone()),
        )
        .await
        .map_err(|_| DomainError::DeadlineExceeded)?
    }
    async fn search_before_deadline(
        &self,
        request: SearchLogsRequest,
        sink: SinkId,
    ) -> Result<SearchLogsResult, DomainError> {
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
        let mut stream = table
            .scan(scan_options(&request, &sink)?)
            .await
            .map_err(query_error)?
            .into_stream();
        let mut result = SearchLogsResult {
            table_id: self.table_id.clone(),
            version_id: VersionId(identity.version_id),
            rows: Vec::new(),
            truncation: None,
        };
        let mut bytes = RESPONSE_OVERHEAD;
        while let Some(batch) = stream.next_batch().await {
            let batch = batch.map_err(query_error)?;
            if consume_batch(&mut result, &batch, &request, &mut bytes)? {
                return Ok(result);
            }
        }
        if Instant::now() >= request.deadline {
            return Err(DomainError::DeadlineExceeded);
        }
        Ok(result)
    }
}
fn consume_batch(
    result: &mut SearchLogsResult,
    batch: &RecordBatch,
    request: &SearchLogsRequest,
    bytes: &mut usize,
) -> Result<bool, DomainError> {
    let view = LogBatch::new(batch)?;
    for row in 0..batch.num_rows() {
        if Instant::now() >= request.deadline {
            return Err(DomainError::DeadlineExceeded);
        }
        if result.rows.len() == request.max_rows {
            result.truncation = Some(LogSearchLimit::Rows);
            return Ok(true);
        }
        let cost = view.response_bytes(row)?;
        if cost > request.max_response_bytes.saturating_sub(*bytes) {
            result.truncation = Some(LogSearchLimit::ResponseBytes);
            return Ok(true);
        }
        *bytes += cost;
        result.rows.push(view.row(row)?);
    }
    Ok(false)
}

fn query_error(error: SdkError) -> DomainError {
    match storage_error(error) {
        StorageError::NotFound => DomainError::NotFound,
        _ => DomainError::Unavailable,
    }
}

fn scan_options(request: &SearchLogsRequest, sink: &SinkId) -> Result<ScanOptions, DomainError> {
    let known_time_in_window = |field: &str| {
        and(
            gt(col(field), lit(0_u64)),
            and(
                gt_eq(col(field), lit(request.start_time_unix_nanos)),
                lt(col(field), lit(request.end_time_unix_nanos)),
            ),
        )
    };
    // A later clock can qualify only when every higher-priority raw clock is zero.
    // Keep all branches native and ahead of the N+1 bound; no residual time filtering.
    let best_available_time = or(
        known_time_in_window("time_unix_nano"),
        and(
            eq(col("time_unix_nano"), lit(0_u64)),
            or(
                known_time_in_window("observed_time_unix_nano"),
                and(
                    eq(col("observed_time_unix_nano"), lit(0_u64)),
                    known_time_in_window("ingested_at_unix_nano"),
                ),
            ),
        ),
    );
    let mut filter = Expression::new(best_available_time).map_err(|_| DomainError::Invalid)?;
    filter = filter
        .and(
            &Expression::new(eq(col("sink_id"), lit(sink.to_string())))
                .map_err(|_| DomainError::Invalid)?,
        )
        .map_err(|_| DomainError::Invalid)?;
    if let Some(service) = &request.service_name {
        filter = filter
            .and(
                &Expression::new(eq(col("service_name"), lit(service.clone())))
                    .map_err(|_| DomainError::Invalid)?,
            )
            .map_err(|_| DomainError::Invalid)?;
    }
    if let Some(severity) = request.minimum_severity {
        filter = filter
            .and(
                &Expression::new(gt_eq(col("severity_number"), lit(severity)))
                    .map_err(|_| DomainError::Invalid)?,
            )
            .map_err(|_| DomainError::Invalid)?;
    }
    if let Some(body) = &request.body_contains {
        let contains = Expression::call(
            "spql.str.contains",
            vec![
                Expression::new(col("body_text")).map_err(|_| DomainError::Invalid)?,
                Expression::new(lit(body.clone())).map_err(|_| DomainError::Invalid)?,
            ],
        )
        .map_err(|_| DomainError::Invalid)?;
        filter = filter.and(&contains).map_err(|_| DomainError::Invalid)?;
    }
    if let Some(trace) = &request.trace_id {
        filter = filter
            .and(
                &Expression::new(eq(col("trace_id"), lit(trace.as_slice())))
                    .map_err(|_| DomainError::Invalid)?,
            )
            .map_err(|_| DomainError::Invalid)?;
    }
    if let Some(span) = &request.span_id {
        filter = filter
            .and(
                &Expression::new(eq(col("span_id"), lit(span.as_slice())))
                    .map_err(|_| DomainError::Invalid)?,
            )
            .map_err(|_| DomainError::Invalid)?;
    }
    Ok(ScanOptions {
        columns: Some(COLUMNS.iter().map(|v| v.to_string()).collect()),
        filter: Some(filter),
        limit: Some(request.max_rows as u64 + 1),
        batch_rows: Some(128),
        ..Default::default()
    })
}

fn column<'a, T: 'static>(batch: &'a RecordBatch, name: &str) -> Result<&'a T, DomainError> {
    batch
        .column_by_name(name)
        .and_then(|v| v.as_any().downcast_ref())
        .ok_or(DomainError::Unavailable)
}
struct LogBatch<'a> {
    time: &'a UInt64Array,
    observed: &'a UInt64Array,
    ingested: &'a UInt64Array,
    severity: &'a Int32Array,
    severity_text: &'a StringArray,
    service: &'a StringArray,
    body: &'a StringArray,
    trace: &'a BinaryArray,
    span: &'a BinaryArray,
    flags: &'a UInt32Array,
    event: &'a StringArray,
    revision: &'a UInt64Array,
}
impl<'a> LogBatch<'a> {
    fn new(batch: &'a RecordBatch) -> Result<Self, DomainError> {
        Ok(Self {
            time: column(batch, "time_unix_nano")?,
            observed: column(batch, "observed_time_unix_nano")?,
            ingested: column(batch, "ingested_at_unix_nano")?,
            severity: column(batch, "severity_number")?,
            severity_text: column(batch, "severity_text")?,
            service: column(batch, "service_name")?,
            body: column(batch, "body_text")?,
            trace: column(batch, "trace_id")?,
            span: column(batch, "span_id")?,
            flags: column(batch, "flags")?,
            event: column(batch, "event_name")?,
            revision: column(batch, "sink_revision")?,
        })
    }
    fn response_bytes(&self, row: usize) -> Result<usize, DomainError> {
        let required: [&dyn Array; 10] = [
            self.time,
            self.observed,
            self.ingested,
            self.severity,
            self.severity_text,
            self.trace,
            self.span,
            self.flags,
            self.event,
            self.revision,
        ];
        if required.iter().any(|v| v.is_null(row)) {
            return Err(DomainError::Unavailable);
        }
        // Six bytes safely covers JSON escaping per UTF-8 byte and hex/base64/byte-array
        // IDs. Fixed allowance covers field names, decimals and punctuation.
        let strings = self.severity_text.value(row).len()
            + self.event.value(row).len()
            + if self.service.is_null(row) {
                0
            } else {
                self.service.value(row).len()
            }
            + if self.body.is_null(row) {
                0
            } else {
                self.body.value(row).len()
            };
        Ok(1024 + 6 * (strings + self.trace.value(row).len() + self.span.value(row).len()))
    }
    fn row(&self, row: usize) -> Result<LogRow, DomainError> {
        Ok(LogRow {
            time_unix_nanos: self.time.value(row),
            observed_time_unix_nanos: self.observed.value(row),
            ingested_at_unix_nanos: self.ingested.value(row),
            severity_number: self.severity.value(row),
            severity_text: self.severity_text.value(row).into(),
            service_name: (!self.service.is_null(row)).then(|| self.service.value(row).into()),
            body_text: (!self.body.is_null(row)).then(|| self.body.value(row).into()),
            trace_id: self.trace.value(row).to_vec(),
            span_id: self.span.value(row).to_vec(),
            flags: self.flags.value(row),
            event_name: self.event.value(row).into(),
            sink_revision: self.revision.value(row),
        })
    }
}

#[cfg(test)]
mod tests;
