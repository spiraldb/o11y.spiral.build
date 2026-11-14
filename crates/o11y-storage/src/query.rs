//! Bounded stored-order log reads. The host supplies current delegated user ∩ installation
//! authority; no installation/producer fallback, cache, cursor or embedded engine exists.
use crate::VortexExpressionExt;
use std::collections::{BTreeMap, HashSet};
use std::time::Instant;

use arrow_array::{
    Array, BinaryArray, Int32Array, Int64Array, RecordBatch, StringArray, UInt32Array, UInt64Array,
};
use arrow_schema::{DataType, Schema};
use o11y_model::{
    DomainError, InstallationScope, MAX_RESOURCE_STRING_PROMOTIONS, ProjectCommitId,
    ResourceStringPromotion, Signal, SinkId, SinkSnapshot, TableId, VersionId,
    validate_resource_string_promotions,
};
use spiral::{
    Error as SdkError, Expression, NamedExpression, Project, ScanOptions, Table, TableSchema,
};
use tokio::time::timeout_at;
use vortex_array::expr::{and, col, eq, gt, gt_eq, lit, lt, or};

use crate::http_columns::validate_http_log_column_definitions;
use crate::{HTTP_METHOD_COLUMN, HTTP_STATUS_COLUMN, StorageError, logs_schema, storage_error};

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
const COLUMNS: [&str; 14] = [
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
    HTTP_METHOD_COLUMN,
    HTTP_STATUS_COLUMN,
];

/// Exact equality against a configured nullable native resource-string column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceStringFilter {
    pub column_name: String,
    pub value: String,
}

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
    /// Exact typed HTTP method; empty strings are present values.
    pub http_method: Option<String>,
    /// Exact typed OTLP integer status; strings are never coerced.
    pub http_status_code: Option<i64>,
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
                .http_method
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
    /// Exact typed HTTP method; empty strings are present values.
    pub http_method: Option<String>,
    /// Exact typed OTLP integer status; strings are never coerced.
    pub http_status_code: Option<i64>,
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
/// Rows are in stored order at this exact immutable Table version, never latest-first.
#[derive(Clone, Debug, PartialEq)]
pub struct SearchLogsResult {
    pub table_id: TableId,
    pub version_id: VersionId,
    pub catalog_commit_id: ProjectCommitId,
    /// Both built-in HTTP fields are declared Derived Columns at this exact snapshot.
    pub http_columns_available: bool,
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
        let description = table.schema_definition().await.map_err(query_error)?;
        validate_query_schema(&description, &self.resource_promotions)?;
        let http_columns_available = http_columns_available(&description)?;
        validate_http_definitions_if_configured(&table, http_columns_available).await?;
        let scan = table
            .scan(scan_options(
                &request,
                &sink,
                &self.resource_promotions,
                http_columns_available,
            )?)
            .await
            .map_err(query_error)?;
        validate_resource_schema(scan.schema().as_ref(), &self.resource_promotions)?;
        let mut stream = scan.into_stream();
        let mut result = SearchLogsResult {
            table_id: self.table_id.clone(),
            version_id: VersionId(identity.version_id),
            catalog_commit_id: head.snapshot().commit_id(),
            http_columns_available,
            rows: Vec::new(),
            truncation: None,
        };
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
    let view = LogBatch::new(batch, promotions, result.http_columns_available)?;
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

fn query_error(error: SdkError) -> DomainError {
    match storage_error(error) {
        StorageError::NotFound => DomainError::NotFound,
        _ => DomainError::Unavailable,
    }
}

fn sink_filter(sink: &SinkId) -> Result<Expression, DomainError> {
    Expression::new(eq(col("sink_id"), lit(sink.to_string()))).map_err(|_| DomainError::Invalid)
}

fn scan_options(
    request: &SearchLogsRequest,
    sink: &SinkId,
    promotions: &[ResourceStringPromotion],
    http_columns_available: bool,
) -> Result<ScanOptions, DomainError> {
    validate_http_filters(request, http_columns_available)?;
    let columns: Vec<String> = COLUMNS
        .iter()
        .filter(|name| {
            http_columns_available || !matches!(**name, HTTP_METHOD_COLUMN | HTTP_STATUS_COLUMN)
        })
        .map(|v| v.to_string())
        .chain(promotions.iter().map(|v| v.column_name.clone()))
        .collect();
    // `columns` and `projection` are exclusive; attribute decodes need a projection.
    let (columns, projection) = if request.attribute_columns.is_empty() {
        (Some(columns), None)
    } else {
        let mut outputs = columns
            .iter()
            .map(|name| {
                Ok(NamedExpression::new(
                    name.as_str(),
                    Expression::new(col(name.as_str())).map_err(|_| DomainError::Invalid)?,
                ))
            })
            .collect::<Result<Vec<_>, DomainError>>()?;
        outputs.extend(attributes::projections(&request.attribute_columns)?);
        (None, Some(outputs))
    };
    Ok(ScanOptions {
        columns,
        projection,
        filter: Some(log_filter(request, sink)?),
        limit: Some(request.max_rows as u64 + 1),
        batch_rows: Some(128),
        row_id_column: Some(ROW_ID_COLUMN.into()),
        ..Default::default()
    })
}

/// Native predicates shared by search and summary, so both select exactly the same records.
fn log_filter(request: &SearchLogsRequest, sink: &SinkId) -> Result<Expression, DomainError> {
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
        .and(&sink_filter(sink)?)
        .map_err(|_| DomainError::Invalid)?;
    if let Some(service) = &request.service_name {
        filter = filter
            .and(
                &Expression::new(eq(col("service_name"), lit(service.clone())))
                    .map_err(|_| DomainError::Invalid)?,
            )
            .map_err(|_| DomainError::Invalid)?;
    }
    if let Some(method) = &request.http_method {
        let predicate = Expression::new(eq(col(HTTP_METHOD_COLUMN), lit(method.clone())))
            .map_err(|_| DomainError::Invalid)?;
        filter = filter.and(&predicate).map_err(|_| DomainError::Invalid)?;
    }
    if let Some(status) = request.http_status_code {
        let predicate = Expression::new(eq(col(HTTP_STATUS_COLUMN), lit(status)))
            .map_err(|_| DomainError::Invalid)?;
        filter = filter.and(&predicate).map_err(|_| DomainError::Invalid)?;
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
    for resource in &request.resource_filters {
        let predicate = Expression::new(eq(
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

async fn validate_http_definitions_if_configured(
    table: &Table,
    available: bool,
) -> Result<(), DomainError> {
    if available {
        validate_http_log_column_definitions(table)
            .await
            .map_err(|error| match error {
                StorageError::NotFound => DomainError::NotFound,
                _ => DomainError::Unavailable,
            })?;
    }
    Ok(())
}

fn validate_query_schema(
    description: &TableSchema,
    promotions: &[ResourceStringPromotion],
) -> Result<(), DomainError> {
    let canonical = logs_schema();
    let names: Vec<&str> = canonical
        .fields()
        .iter()
        .map(|field| field.name().as_str())
        .chain(
            promotions
                .iter()
                .map(|promotion| promotion.column_name.as_str()),
        )
        .collect();
    let schema = description.project_schema(&names).map_err(query_error)?;
    for expected in canonical.fields() {
        let actual = schema
            .field_with_name(expected.name())
            .map_err(|_| DomainError::Unavailable)?;
        if actual.data_type() != expected.data_type()
            || actual.is_nullable() != expected.is_nullable()
            || [
                "ARROW:extension:name",
                "ARROW:extension:metadata",
                "vortex:extension:metadata:encoding",
            ]
            .iter()
            .any(|key| actual.metadata().get(*key) != expected.metadata().get(*key))
        {
            return Err(DomainError::Unavailable);
        }
    }
    validate_resource_schema(schema.as_ref(), promotions)
}

fn http_columns_available(description: &TableSchema) -> Result<bool, DomainError> {
    let derived_columns = description.derived_columns().map_err(query_error)?;
    if ![HTTP_METHOD_COLUMN, HTTP_STATUS_COLUMN]
        .iter()
        .all(|name| derived_columns.iter().any(|column| column == name))
    {
        return Ok(false);
    }
    let schema = description
        .project_schema(&[HTTP_METHOD_COLUMN, HTTP_STATUS_COLUMN])
        .map_err(query_error)?;
    Ok([
        (HTTP_METHOD_COLUMN, DataType::Utf8),
        (HTTP_STATUS_COLUMN, DataType::Int64),
    ]
    .into_iter()
    .all(|(name, dtype)| {
        schema
            .field_with_name(name)
            .is_ok_and(|field| field.data_type() == &dtype && field.is_nullable())
    }))
}

fn validate_http_filters(request: &SearchLogsRequest, available: bool) -> Result<(), DomainError> {
    if !available && (request.http_method.is_some() || request.http_status_code.is_some()) {
        return Err(DomainError::Invalid);
    }
    Ok(())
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
        if field.data_type() != &DataType::Utf8
            || !field.is_nullable()
            || field.metadata().contains_key("ARROW:extension:name")
        {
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
struct HttpBatch<'a> {
    method: &'a StringArray,
    status: &'a Int64Array,
}

struct LogBatch<'a> {
    row_id: &'a UInt64Array,
    time: &'a UInt64Array,
    observed: &'a UInt64Array,
    ingested: &'a UInt64Array,
    severity: &'a Int32Array,
    severity_text: &'a StringArray,
    service: &'a StringArray,
    http: Option<HttpBatch<'a>>,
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
        http_columns_available: bool,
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
            http: if http_columns_available {
                Some(HttpBatch {
                    method: column(batch, HTTP_METHOD_COLUMN)?,
                    status: column(batch, HTTP_STATUS_COLUMN)?,
                })
            } else {
                None
            },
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
            self.http
                .as_ref()
                .filter(|http| !http.method.is_null(row))
                .map_or(0, |http| http.method.value(row).len()),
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
            http_method: self
                .http
                .as_ref()
                .filter(|http| !http.method.is_null(row))
                .map(|http| http.method.value(row).into()),
            http_status_code: self
                .http
                .as_ref()
                .filter(|http| !http.status.is_null(row))
                .map(|http| http.status.value(row)),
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
    LogFacetCounts, LogHttpStatusCounts, LogSeverityCounts, LogSummary, MAX_SUMMARY_BUCKETS,
    SummarizeLogsRequest,
};

#[cfg(test)]
mod tests;
