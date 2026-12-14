//! Bounded newest-first log reads. The host supplies current delegated user ∩ installation
//! authority; no installation/producer fallback, cache, cursor or embedded engine exists.
use crate::expression::to_wire;

use std::collections::{BTreeMap, HashSet};
use std::time::Instant;

use arrow_array::{
    Array, BinaryArray, Int32Array, RecordBatch, StringArray, UInt32Array, UInt64Array,
};
use arrow_schema::{DataType, Schema};
use o11y_model::{
    DomainError, InstallationScope, MAX_RESOURCE_STRING_PROMOTIONS, ProjectCommitId,
    ResourceStringPromotion, Signal, SinkId, SinkSnapshot, TableId, VersionId,
    validate_resource_string_promotions,
};
use spiral::emit::{Emit, SortKey, TopK};
use spiral::{Error as SdkError, Expression, NamedExpression, Project, ScanOptions, Table};
use tokio::time::timeout_at;
use vortex_array::scalar::Scalar;
use vortex_expr::{Expression as VortexExpression, and, col, eq, gt_eq, is_not_null, lit, lt};
use vortex_temporal::datetime::{TimeUnit, Timestamp, TimestampOptions};

use crate::{LOG_TIMESTAMP_COLUMN, StorageError, input_schema, storage_error};

mod attributes;
mod detail;
use attributes::AttributeBatch;
pub use attributes::{
    AttributeFilter, AttributeLiteral, AttributeOperator, AttributeRef, AttributeSource,
    AttributeValue, MAX_ATTRIBUTE_COLUMNS, MAX_ATTRIBUTE_FILTERS,
};
pub use detail::{LogDetail, LogDetailError, read_log_detail};

const MAX_ROWS: usize = 2_000;
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const RESPONSE_OVERHEAD: usize = 4096;
const ROW_ID_COLUMN: &str = "__o11y_log_row_id";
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

/// Exact equality against a configured nullable native resource-string column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceStringFilter {
    pub column_name: String,
    pub value: String,
}

/// Domain request, not an HTTP DTO. The time interval is [start,end), in exact u64 nanos.
/// Search matches the stored log timestamp: nonzero event time, otherwise nonzero observed time
/// (the OTel timestamp fallback), otherwise, as an app policy, ingestion time. Rows without
/// one, because every clock is zero or they predate the column, are excluded. Raw clocks and
/// retained protobufs are never rewritten or replaced; any selected row with a null clock
/// fails decoding.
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
    /// At most sixteen unique configured column names. Empty values match empty strings, not nulls.
    pub resource_filters: Vec<ResourceStringFilter>,
    pub minimum_severity: Option<i32>,
    /// Literal, case-sensitive substring; never regex or SQL.
    pub body_contains: Option<String>,
    /// Exact typed attribute equality, evaluated in the scan before row limits.
    pub attribute_filters: Vec<AttributeFilter>,
    /// Attribute values returned with each row, in this order. Only these keys are decoded.
    pub attribute_columns: Vec<AttributeRef>,
    pub max_rows: usize,
    /// Conservative JSON row budget, including 4096 bytes reserved for result metadata.
    /// The HTTP host must still cap its final serialized wire response.
    pub max_response_bytes: usize,
    pub deadline: Instant,
}
impl SearchLogsRequest {
    pub fn validate(&self) -> Result<(), DomainError> {
        attributes::validate(&self.attribute_columns, &self.attribute_filters)?;
        let mut names = HashSet::new();
        if self.resource_filters.len() > MAX_RESOURCE_STRING_PROMOTIONS
            || self.resource_filters.iter().any(|filter| {
                filter.column_name.len() > 64
                    || filter.value.len() > 1024
                    || !names.insert(&filter.column_name)
                    || validate_resource_string_promotions(&[ResourceStringPromotion {
                        column_name: filter.column_name.clone(),
                        attribute_key: "filter".into(),
                    }])
                    .is_err()
            })
        {
            return Err(DomainError::Invalid);
        }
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

#[derive(Clone, Debug, PartialEq)]
pub struct LogRow {
    /// Stable Spiral row identifier. A detail read also requires the search's snapshot.
    pub row_id: u64,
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
    /// All configured native columns, including explicit null values.
    pub resource_values: BTreeMap<String, Option<String>>,
    /// One value per requested attribute column, in request order.
    pub attribute_values: Vec<AttributeValue>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogSearchLimit {
    Rows,
    ResponseBytes,
}
/// Rows are newest first by the time each row's window match used, at this exact immutable
/// Table version. Rows with equal times keep stored order.
#[derive(Clone, Debug, PartialEq)]
pub struct SearchLogsResult {
    pub table_id: TableId,
    pub version_id: VersionId,
    pub catalog_commit_id: ProjectCommitId,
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
    resource_promotions: Vec<ResourceStringPromotion>,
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
            resource_promotions: Vec::new(),
        })
    }
    /// Bind definitions from the retained configuration selected by the host.
    pub fn with_resource_promotions(
        mut self,
        values: Vec<ResourceStringPromotion>,
    ) -> Result<Self, DomainError> {
        validate_resource_string_promotions(&values)?;
        self.resource_promotions = values;
        Ok(self)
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
        // Membership is checked only after the delegated read and exact Table identity check.
        validate_filter_membership(&request.resource_filters, &self.resource_promotions)?;
        let mut result = SearchLogsResult {
            table_id: self.table_id.clone(),
            version_id: VersionId(identity.version_id),
            catalog_commit_id: head.snapshot().commit_id(),
            rows: Vec::new(),
            truncation: None,
        };
        let scan = match table
            .scan(scan_options(&request, &sink, &self.resource_promotions)?)
            .await
        {
            Ok(scan) => scan,
            Err(_) if lacks_log_timestamp(&table).await => return Ok(result),
            Err(error) => return Err(query_error(error)),
        };
        validate_resource_schema(scan.schema().as_ref(), &self.resource_promotions)?;
        let mut stream = scan.into_stream();
        let mut bytes = RESPONSE_OVERHEAD;
        while let Some(batch) = stream.next_batch().await {
            let batch = batch.map_err(query_error)?;
            if consume_batch(
                &mut result,
                &batch,
                &request,
                &mut bytes,
                &self.resource_promotions,
            )? {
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
    promotions: &[ResourceStringPromotion],
) -> Result<bool, DomainError> {
    let view = LogBatch::new(batch, promotions)?;
    let attributes = AttributeBatch::new(batch, &request.attribute_columns)?;
    for row in 0..batch.num_rows() {
        if Instant::now() >= request.deadline {
            return Err(DomainError::DeadlineExceeded);
        }
        if result.rows.len() == request.max_rows {
            result.truncation = Some(LogSearchLimit::Rows);
            return Ok(true);
        }
        let values = attributes.values(row);
        let cost = view
            .response_bytes(row)?
            .checked_add(checked_response_bytes(
                0,
                values.iter().map(|value| 16 + attributes::value_len(value)),
            )?)
            .ok_or(DomainError::Unavailable)?;
        if cost > request.max_response_bytes.saturating_sub(*bytes) {
            result.truncation = Some(LogSearchLimit::ResponseBytes);
            return Ok(true);
        }
        *bytes += cost;
        let mut log = view.row(row)?;
        log.attribute_values = values;
        result.rows.push(log);
    }
    Ok(false)
}

/// Whether `table` predates [`LOG_TIMESTAMP_COLUMN`]. It gains the column on its next write;
/// until then no row has a timestamp, so every window is empty.
async fn lacks_log_timestamp(table: &Table) -> bool {
    input_schema(table)
        .await
        .is_ok_and(|schema| schema.field_with_name(LOG_TIMESTAMP_COLUMN).is_err())
}

fn query_error(error: SdkError) -> DomainError {
    match storage_error(error) {
        StorageError::NotFound => DomainError::NotFound,
        _ => DomainError::Unavailable,
    }
}

fn sink_filter(sink: &SinkId) -> Result<Expression, DomainError> {
    to_wire(eq(col("sink_id"), lit(sink.to_string()))).map_err(|_| DomainError::Invalid)
}

fn scan_options(
    request: &SearchLogsRequest,
    sink: &SinkId,
    promotions: &[ResourceStringPromotion],
) -> Result<ScanOptions, DomainError> {
    let columns: Vec<String> = COLUMNS
        .iter()
        .map(|v| v.to_string())
        .chain(promotions.iter().map(|v| v.column_name.clone()))
        .chain([LOG_TIMESTAMP_COLUMN.to_owned()])
        .collect();
    // Attribute outputs are computed, so every output is a projection. The stored timestamp
    // passes through unchanged, which lets the top-k skip splits that cannot hold a winner.
    let mut projection = columns
        .iter()
        .map(|name| {
            Ok(NamedExpression::new(
                name.as_str(),
                to_wire(col(name.as_str())).map_err(|_| DomainError::Invalid)?,
            ))
        })
        .collect::<Result<Vec<_>, DomainError>>()?;
    projection.extend(attributes::projections(&request.attribute_columns)?);
    // `k` is one more than the rows returned, so a full result shows whether more matched.
    let k = u32::try_from(request.max_rows + 1).map_err(|_| DomainError::Invalid)?;
    Ok(ScanOptions {
        projection: Some(projection),
        filter: Some(log_filter(request, sink)?),
        emit: Some(Emit::TopK(TopK {
            keys: vec![SortKey {
                column: LOG_TIMESTAMP_COLUMN.into(),
                descending: Some(true),
                nulls_first: Some(false),
            }],
            k,
        })),
        row_id_column: Some(ROW_ID_COLUMN.into()),
        ..Default::default()
    })
}

/// A UTC nanosecond timestamp literal that compares with [`LOG_TIMESTAMP_COLUMN`]. Times past
/// the largest timestamp saturate, so a window starting there selects nothing.
fn log_timestamp_literal(nanos: u64) -> VortexExpression {
    lit(Scalar::extension::<Timestamp>(
        TimestampOptions {
            unit: TimeUnit::Nanoseconds,
            tz: Some("UTC".into()),
        },
        i64::try_from(nanos).unwrap_or(i64::MAX).into(),
    ))
}

/// Native predicates shared by search and summary, so both select exactly the same records.
fn log_filter(request: &SearchLogsRequest, sink: &SinkId) -> Result<Expression, DomainError> {
    // Rows without a timestamp, written before the column existed or with every clock zero,
    // are outside every window. The comparisons alone exclude them, but stating it lets
    // planning rule out whole fragments written before the column, which read as all null.
    let in_window = and(
        is_not_null(col(LOG_TIMESTAMP_COLUMN)),
        and(
            gt_eq(
                col(LOG_TIMESTAMP_COLUMN),
                log_timestamp_literal(request.start_time_unix_nanos),
            ),
            lt(
                col(LOG_TIMESTAMP_COLUMN),
                log_timestamp_literal(request.end_time_unix_nanos),
            ),
        ),
    );
    let mut filter = to_wire(in_window).map_err(|_| DomainError::Invalid)?;
    filter = filter
        .and(&sink_filter(sink)?)
        .map_err(|_| DomainError::Invalid)?;
    if let Some(service) = &request.service_name {
        filter = filter
            .and(
                &to_wire(eq(col("service_name"), lit(service.clone())))
                    .map_err(|_| DomainError::Invalid)?,
            )
            .map_err(|_| DomainError::Invalid)?;
    }
    if let Some(severity) = request.minimum_severity {
        filter = filter
            .and(
                &to_wire(gt_eq(col("severity_number"), lit(severity)))
                    .map_err(|_| DomainError::Invalid)?,
            )
            .map_err(|_| DomainError::Invalid)?;
    }
    if let Some(body) = &request.body_contains {
        let contains = Expression::call(
            "spql.str.contains",
            vec![
                to_wire(col("body_text")).map_err(|_| DomainError::Invalid)?,
                to_wire(lit(body.clone())).map_err(|_| DomainError::Invalid)?,
            ],
        )
        .map_err(|_| DomainError::Invalid)?;
        filter = filter.and(&contains).map_err(|_| DomainError::Invalid)?;
    }
    if let Some(trace) = &request.trace_id {
        filter = filter
            .and(
                &to_wire(eq(col("trace_id"), lit(trace.as_slice())))
                    .map_err(|_| DomainError::Invalid)?,
            )
            .map_err(|_| DomainError::Invalid)?;
    }
    if let Some(span) = &request.span_id {
        filter = filter
            .and(
                &to_wire(eq(col("span_id"), lit(span.as_slice())))
                    .map_err(|_| DomainError::Invalid)?,
            )
            .map_err(|_| DomainError::Invalid)?;
    }
    for resource in &request.resource_filters {
        let predicate = to_wire(eq(
            col(resource.column_name.as_str()),
            lit(resource.value.clone()),
        ))
        .map_err(|_| DomainError::Invalid)?;
        filter = filter.and(&predicate).map_err(|_| DomainError::Invalid)?;
    }
    for attribute in &request.attribute_filters {
        filter = filter
            .and(&attributes::filter(attribute)?)
            .map_err(|_| DomainError::Invalid)?;
    }
    Ok(filter)
}

fn validate_filter_membership(
    filters: &[ResourceStringFilter],
    promotions: &[ResourceStringPromotion],
) -> Result<(), DomainError> {
    if filters.iter().any(|filter| {
        !promotions
            .iter()
            .any(|value| value.column_name == filter.column_name)
    }) {
        return Err(DomainError::Invalid);
    }
    Ok(())
}

fn validate_resource_schema(
    schema: &Schema,
    promotions: &[ResourceStringPromotion],
) -> Result<(), DomainError> {
    for promotion in promotions {
        let field = schema
            .field_with_name(&promotion.column_name)
            .map_err(|_| DomainError::Unavailable)?;
        if field.data_type() != &DataType::Utf8 || !field.is_nullable() {
            return Err(DomainError::Unavailable);
        }
    }
    Ok(())
}

fn checked_response_bytes(
    base: usize,
    sizes: impl IntoIterator<Item = usize>,
) -> Result<usize, DomainError> {
    sizes.into_iter().try_fold(base, |bytes, size| {
        size.checked_mul(6)
            .and_then(|size| bytes.checked_add(size))
            .ok_or(DomainError::Unavailable)
    })
}

fn column<'a, T: 'static>(batch: &'a RecordBatch, name: &str) -> Result<&'a T, DomainError> {
    batch
        .column_by_name(name)
        .and_then(|v| v.as_any().downcast_ref())
        .ok_or(DomainError::Unavailable)
}
struct LogBatch<'a> {
    row_id: &'a UInt64Array,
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
    resources: BTreeMap<&'a str, &'a StringArray>,
}
impl<'a> LogBatch<'a> {
    fn new(
        batch: &'a RecordBatch,
        promotions: &'a [ResourceStringPromotion],
    ) -> Result<Self, DomainError> {
        validate_resource_schema(batch.schema().as_ref(), promotions)?;
        Ok(Self {
            row_id: column(batch, ROW_ID_COLUMN)?,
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
            resources: promotions
                .iter()
                .map(|value| {
                    Ok((
                        value.column_name.as_str(),
                        column(batch, &value.column_name)?,
                    ))
                })
                .collect::<Result<_, DomainError>>()?,
        })
    }
    fn response_bytes(&self, row: usize) -> Result<usize, DomainError> {
        let required: [&dyn Array; 11] = [
            self.row_id,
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
        let sizes = [
            self.severity_text.value(row).len(),
            self.event.value(row).len(),
            if self.service.is_null(row) {
                0
            } else {
                self.service.value(row).len()
            },
            if self.body.is_null(row) {
                0
            } else {
                self.body.value(row).len()
            },
            self.trace.value(row).len(),
            self.span.value(row).len(),
        ];
        let mut bytes = checked_response_bytes(1056, sizes)?;
        for (name, values) in &self.resources {
            let value_len = if values.is_null(row) {
                0
            } else {
                values.value(row).len()
            };
            let resource = checked_response_bytes(16, [name.len(), value_len])?;
            bytes = bytes
                .checked_add(resource)
                .ok_or(DomainError::Unavailable)?;
        }
        Ok(bytes)
    }

    fn row(&self, row: usize) -> Result<LogRow, DomainError> {
        Ok(LogRow {
            row_id: self.row_id.value(row),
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
            resource_values: self
                .resources
                .iter()
                .map(|(name, values)| {
                    (
                        (*name).to_owned(),
                        (!values.is_null(row)).then(|| values.value(row).to_owned()),
                    )
                })
                .collect(),
            attribute_values: Vec::new(),
        })
    }
}

mod summary;
pub use summary::{
    LogFacetCounts, LogSeverityCounts, LogSummary, MAX_SUMMARY_BUCKETS, SummarizeLogsRequest,
};

#[cfg(test)]
mod tests;
