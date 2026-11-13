//! Bounded raw-point selection. No aggregation, deduplication, PromQL or completeness claim.
use crate::VortexExpressionExt;
use crate::{StorageError, storage_error};
use arrow_array::{
    Array, BinaryArray, BooleanArray, Float64Array, Int32Array, Int64Array, RecordBatch,
    StringArray, UInt32Array, UInt64Array,
};
use o11y_model::{
    DomainError, InstallationScope, Signal, SinkId, SinkSnapshot, TableId, VersionId,
};
use o11y_telemetry::otlp::metrics::v1::DataPointFlags;
use spiral::{Error as SdkError, Expression, Project, ScanOptions};
use std::time::Instant;
use tokio::time::timeout_at;
use vortex_array::expr::{and, col, eq, gt_eq, lit, lt};
const MAX_POINTS: usize = 1000;
const MAX_BYTES: usize = 4 * 1024 * 1024;
const OVERHEAD: usize = 4096;
const COLUMNS: &[&str] = &[
    "metric_name",
    "unit",
    "description",
    "family",
    "aggregation_temporality",
    "is_monotonic",
    "start_time_unix_nano",
    "time_unix_nano",
    "ingested_at_unix_nano",
    "flags",
    "value_int",
    "value_double",
    "count",
    "sum",
    "min",
    "max",
    "series_key",
    "descriptor_key",
    "point_proto",
    "metric_descriptor_proto",
    "resource_proto",
    "scope_proto",
    "resource_schema_url",
    "scope_schema_url",
    "service_name",
];
/// Select one exact metric name or one opaque canonical V1 series key from series_identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MetricSelection {
    Name(String),
    SeriesKey(Vec<u8>),
}
#[derive(Clone, Debug)]
pub struct SearchMetricsRequest {
    pub selection: MetricSelection,
    /// Match point END/observation time in this half-open interval, not interval overlap.
    pub start_time_unix_nanos: u64,
    pub end_time_unix_nanos: u64,
    pub service_name: Option<String>,
    pub max_points: usize,
    /// Conservative response budget; HTTP hosts must also cap final serialized bytes.
    pub max_response_bytes: usize,
    pub deadline: Instant,
}
impl SearchMetricsRequest {
    pub fn validate(&self) -> Result<(), DomainError> {
        let invalid = match &self.selection {
            MetricSelection::Name(name) => name.is_empty() || name.len() > 1024,
            MetricSelection::SeriesKey(key) => {
                !key.starts_with(b"o11y/otel-series/v1\0") || key.len() > 64 * 1024
            }
        };
        if invalid
            || self.start_time_unix_nanos >= self.end_time_unix_nanos
            || self.max_points == 0
            || self.max_points > MAX_POINTS
            || !(OVERHEAD..=MAX_BYTES).contains(&self.max_response_bytes)
            || self
                .service_name
                .as_ref()
                .is_some_and(|v| v.is_empty() || v.len() > 1024)
        {
            return Err(DomainError::Invalid);
        }
        if self.deadline <= Instant::now() {
            return Err(DomainError::DeadlineExceeded);
        }
        Ok(())
    }
}
/// Raw native scalars plus official typed point/context/empty-point Metric descriptor.
/// No automatic accumulation. Nonfinite doubles and exact int64 require an explicit wire codec.
#[derive(Clone, Debug, PartialEq)]
pub struct MetricPointRow {
    pub metric_name: String,
    pub unit: String,
    pub description: String,
    pub family: i32,
    pub aggregation_temporality: Option<i32>,
    pub is_monotonic: Option<bool>,
    pub start_time_unix_nano: u64,
    pub time_unix_nano: u64,
    pub ingested_at_unix_nano: u64,
    pub flags: u32,
    pub value_int: Option<i64>,
    pub value_double: Option<f64>,
    pub count: Option<u64>,
    pub sum: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub series_key: Vec<u8>,
    pub descriptor_key: Vec<u8>,
    pub point_proto: Vec<u8>,
    pub metric_descriptor_proto: Vec<u8>,
    pub resource_proto: Option<Vec<u8>>,
    pub scope_proto: Option<Vec<u8>>,
    pub resource_schema_url: String,
    pub scope_schema_url: String,
    pub service_name: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetricSearchLimit {
    Points,
    ResponseBytes,
}
#[derive(Clone, Debug, PartialEq)]
pub struct SearchMetricsResult {
    pub table_id: TableId,
    pub version_id: VersionId,
    pub points: Vec<MetricPointRow>,
    /// None means matching scan exhaustion at this snapshot, not a complete metric stream.
    pub truncation: Option<MetricSearchLimit>,
}
/// Host supplies the SAME delegated USER ∩ installation Project. No credential discovery,
/// installation fallback, local query engine or desktop cache. This type is not authorization.
pub struct SpiralMetricsSearcher {
    project: Project,
    branch: String,
    path: String,
    installation: InstallationScope,
    table_id: TableId,
}
impl SpiralMetricsSearcher {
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
        request: SearchMetricsRequest,
    ) -> Result<SearchMetricsResult, DomainError> {
        request.validate()?;
        snapshot.validate()?;
        let destination = snapshot
            .destinations
            .iter()
            .find(|v| v.signal == Signal::Metrics)
            .ok_or(DomainError::Invalid)?;
        if snapshot.installation != self.installation || destination.table_id != self.table_id {
            return Err(DomainError::NotFound);
        }
        timeout_at(
            request.deadline.into(),
            self.search_before_deadline(snapshot.reference.id.clone(), request),
        )
        .await
        .map_err(|_| DomainError::DeadlineExceeded)?
    }
    async fn search_before_deadline(
        &self,
        sink: SinkId,
        request: SearchMetricsRequest,
    ) -> Result<SearchMetricsResult, DomainError> {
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
        let mut result = SearchMetricsResult {
            table_id: self.table_id.clone(),
            version_id: VersionId(identity.version_id),
            points: vec![],
            truncation: None,
        };
        let mut bytes = OVERHEAD;
        while let Some(batch) = stream.next_batch().await {
            if consume_batch(
                &mut result,
                &batch.map_err(query_error)?,
                &request,
                &mut bytes,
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
fn scan_options(request: &SearchMetricsRequest, sink: &SinkId) -> Result<ScanOptions, DomainError> {
    let mut filter = Expression::new(and(
        eq(col("sink_id"), lit(sink.to_string())),
        and(
            gt_eq(col("time_unix_nano"), lit(request.start_time_unix_nanos)),
            lt(col("time_unix_nano"), lit(request.end_time_unix_nanos)),
        ),
    ))
    .map_err(|_| DomainError::Invalid)?;
    let selection = match &request.selection {
        MetricSelection::Name(v) => eq(col("metric_name"), lit(v.clone())),
        MetricSelection::SeriesKey(v) => eq(col("series_key"), lit(v.as_slice())),
    };
    filter = filter
        .and(&Expression::new(selection).map_err(|_| DomainError::Invalid)?)
        .map_err(|_| DomainError::Invalid)?;
    if let Some(service) = &request.service_name {
        filter = filter
            .and(
                &Expression::new(eq(col("service_name"), lit(service.clone())))
                    .map_err(|_| DomainError::Invalid)?,
            )
            .map_err(|_| DomainError::Invalid)?;
    }
    Ok(ScanOptions {
        columns: Some(COLUMNS.iter().map(|v| v.to_string()).collect()),
        filter: Some(filter),
        limit: Some(request.max_points as u64 + 1),
        batch_rows: Some(64),
        ..Default::default()
    })
}
fn consume_batch(
    result: &mut SearchMetricsResult,
    batch: &RecordBatch,
    request: &SearchMetricsRequest,
    bytes: &mut usize,
) -> Result<bool, DomainError> {
    let view = MetricBatch::new(batch)?;
    for index in 0..batch.num_rows() {
        if Instant::now() >= request.deadline {
            return Err(DomainError::DeadlineExceeded);
        }
        if result.points.len() == request.max_points {
            result.truncation = Some(MetricSearchLimit::Points);
            return Ok(true);
        }
        let cost = view.response_bytes(index)?;
        if cost > request.max_response_bytes.saturating_sub(*bytes) {
            result.truncation = Some(MetricSearchLimit::ResponseBytes);
            return Ok(true);
        }
        *bytes += cost;
        result.points.push(view.row(index));
    }
    Ok(false)
}
fn query_error(error: SdkError) -> DomainError {
    match storage_error(error) {
        StorageError::NotFound => DomainError::NotFound,
        _ => DomainError::Unavailable,
    }
}
fn column<'a, T: 'static>(batch: &'a RecordBatch, name: &str) -> Result<&'a T, DomainError> {
    batch
        .column_by_name(name)
        .and_then(|a| a.as_any().downcast_ref())
        .ok_or(DomainError::Unavailable)
}
struct MetricBatch<'a> {
    metric_name: &'a StringArray,
    unit: &'a StringArray,
    description: &'a StringArray,
    family: &'a Int32Array,
    aggregation_temporality: &'a Int32Array,
    is_monotonic: &'a BooleanArray,
    start_time_unix_nano: &'a UInt64Array,
    time_unix_nano: &'a UInt64Array,
    ingested_at_unix_nano: &'a UInt64Array,
    flags: &'a UInt32Array,
    value_int: &'a Int64Array,
    value_double: &'a Float64Array,
    count: &'a UInt64Array,
    sum: &'a Float64Array,
    min: &'a Float64Array,
    max: &'a Float64Array,
    series_key: &'a BinaryArray,
    descriptor_key: &'a BinaryArray,
    point_proto: &'a BinaryArray,
    metric_descriptor_proto: &'a BinaryArray,
    resource_proto: &'a BinaryArray,
    scope_proto: &'a BinaryArray,
    resource_schema_url: &'a StringArray,
    scope_schema_url: &'a StringArray,
    service_name: &'a StringArray,
}
impl<'a> MetricBatch<'a> {
    fn new(batch: &'a RecordBatch) -> Result<Self, DomainError> {
        Ok(Self {
            metric_name: column(batch, "metric_name")?,
            unit: column(batch, "unit")?,
            description: column(batch, "description")?,
            family: column(batch, "family")?,
            aggregation_temporality: column(batch, "aggregation_temporality")?,
            is_monotonic: column(batch, "is_monotonic")?,
            start_time_unix_nano: column(batch, "start_time_unix_nano")?,
            time_unix_nano: column(batch, "time_unix_nano")?,
            ingested_at_unix_nano: column(batch, "ingested_at_unix_nano")?,
            flags: column(batch, "flags")?,
            value_int: column(batch, "value_int")?,
            value_double: column(batch, "value_double")?,
            count: column(batch, "count")?,
            sum: column(batch, "sum")?,
            min: column(batch, "min")?,
            max: column(batch, "max")?,
            series_key: column(batch, "series_key")?,
            descriptor_key: column(batch, "descriptor_key")?,
            point_proto: column(batch, "point_proto")?,
            metric_descriptor_proto: column(batch, "metric_descriptor_proto")?,
            resource_proto: column(batch, "resource_proto")?,
            scope_proto: column(batch, "scope_proto")?,
            resource_schema_url: column(batch, "resource_schema_url")?,
            scope_schema_url: column(batch, "scope_schema_url")?,
            service_name: column(batch, "service_name")?,
        })
    }
    fn response_bytes(&self, index: usize) -> Result<usize, DomainError> {
        let required: [&dyn Array; 14] = [
            self.metric_name,
            self.unit,
            self.description,
            self.family,
            self.start_time_unix_nano,
            self.time_unix_nano,
            self.ingested_at_unix_nano,
            self.flags,
            self.series_key,
            self.descriptor_key,
            self.point_proto,
            self.metric_descriptor_proto,
            self.resource_schema_url,
            self.scope_schema_url,
        ];
        if required.iter().any(|a| a.is_null(index)) {
            return Err(DomainError::Unavailable);
        }
        let family = self.family.value(index);
        let numeric = family == 0 || family == 1;
        let stale = self.flags.value(index) & DataPointFlags::NoRecordedValueMask as u32 != 0;
        let has_temporality = (1..=3).contains(&family);
        if !(0..=4).contains(&family)
            || self.time_unix_nano.value(index) == 0
            || (family != 0
                && self.start_time_unix_nano.value(index) > self.time_unix_nano.value(index))
            || (numeric
                && !stale
                && self.value_int.is_null(index) == self.value_double.is_null(index))
            || (!numeric && (!self.value_int.is_null(index) || !self.value_double.is_null(index)))
            || self.count.is_null(index) != numeric
            || (has_temporality
                && (self.aggregation_temporality.is_null(index)
                    || !(1..=2).contains(&self.aggregation_temporality.value(index))))
            || (!has_temporality && !self.aggregation_temporality.is_null(index))
            || self.is_monotonic.is_null(index) != (family != 1)
        {
            return Err(DomainError::Unavailable);
        }
        let mut bytes = 1024;
        if !self.metric_name.is_null(index) {
            bytes += 6 * self.metric_name.value(index).len();
        }
        if !self.unit.is_null(index) {
            bytes += 6 * self.unit.value(index).len();
        }
        if !self.description.is_null(index) {
            bytes += 6 * self.description.value(index).len();
        }
        if !self.series_key.is_null(index) {
            bytes += 6 * self.series_key.value(index).len();
        }
        if !self.descriptor_key.is_null(index) {
            bytes += 6 * self.descriptor_key.value(index).len();
        }
        if !self.point_proto.is_null(index) {
            bytes += 6 * self.point_proto.value(index).len();
        }
        if !self.metric_descriptor_proto.is_null(index) {
            bytes += 6 * self.metric_descriptor_proto.value(index).len();
        }
        if !self.resource_proto.is_null(index) {
            bytes += 6 * self.resource_proto.value(index).len();
        }
        if !self.scope_proto.is_null(index) {
            bytes += 6 * self.scope_proto.value(index).len();
        }
        if !self.resource_schema_url.is_null(index) {
            bytes += 6 * self.resource_schema_url.value(index).len();
        }
        if !self.scope_schema_url.is_null(index) {
            bytes += 6 * self.scope_schema_url.value(index).len();
        }
        if !self.service_name.is_null(index) {
            bytes += 6 * self.service_name.value(index).len();
        }
        Ok(bytes)
    }
    fn row(&self, index: usize) -> MetricPointRow {
        MetricPointRow {
            metric_name: self.metric_name.value(index).to_owned(),
            unit: self.unit.value(index).to_owned(),
            description: self.description.value(index).to_owned(),
            family: self.family.value(index),
            aggregation_temporality: (!self.aggregation_temporality.is_null(index))
                .then(|| self.aggregation_temporality.value(index)),
            is_monotonic: (!self.is_monotonic.is_null(index))
                .then(|| self.is_monotonic.value(index)),
            start_time_unix_nano: self.start_time_unix_nano.value(index),
            time_unix_nano: self.time_unix_nano.value(index),
            ingested_at_unix_nano: self.ingested_at_unix_nano.value(index),
            flags: self.flags.value(index),
            value_int: (!self.value_int.is_null(index)).then(|| self.value_int.value(index)),
            value_double: (!self.value_double.is_null(index))
                .then(|| self.value_double.value(index)),
            count: (!self.count.is_null(index)).then(|| self.count.value(index)),
            sum: (!self.sum.is_null(index)).then(|| self.sum.value(index)),
            min: (!self.min.is_null(index)).then(|| self.min.value(index)),
            max: (!self.max.is_null(index)).then(|| self.max.value(index)),
            series_key: self.series_key.value(index).to_owned(),
            descriptor_key: self.descriptor_key.value(index).to_owned(),
            point_proto: self.point_proto.value(index).to_owned(),
            metric_descriptor_proto: self.metric_descriptor_proto.value(index).to_owned(),
            resource_proto: (!self.resource_proto.is_null(index))
                .then(|| self.resource_proto.value(index).to_owned()),
            scope_proto: (!self.scope_proto.is_null(index))
                .then(|| self.scope_proto.value(index).to_owned()),
            resource_schema_url: self.resource_schema_url.value(index).to_owned(),
            scope_schema_url: self.scope_schema_url.value(index).to_owned(),
            service_name: (!self.service_name.is_null(index))
                .then(|| self.service_name.value(index).to_owned()),
        }
    }
}
#[cfg(test)]
mod tests;
