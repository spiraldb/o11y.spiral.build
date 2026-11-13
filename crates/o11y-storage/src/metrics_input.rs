//! Complete, bounded metric input from one immutable public-SDK Table version.
//!
//! The supplied Project must use the caller's delegated credential. Bindings are trusted-host
//! consistency checks, not authorization grants. Native filters precede limits. Every matching
//! point must be consumed, or the read fails; this reader never returns truncated input.
//! Empty windows perform a separately bounded full name/context metadata scan of the same Table.
//! This is not a descriptor catalog or an index, and neither limit bounds storage bytes scanned.
//! Scans request bounded columnar row batches (128 by default). The public SDK has no byte-bound
//! batch option: a received Arrow batch/transport allocation can exceed protobuf budgets before
//! cells are inspected. Limits are query-input/accounting bounds, not a hard RSS ceiling.

use crate::VortexExpressionExt;
use std::collections::HashSet;
use std::mem::size_of;
use std::time::Instant;

use arrow_array::{
    Array, BinaryArray, BooleanArray, Float64Array, Int32Array, Int64Array, RecordBatch,
    StringArray, UInt32Array, UInt64Array,
};
use o11y_model::{InstallationScope, Signal, SinkId, SinkSnapshot, TableId, VersionId};
use o11y_telemetry::{
    Context, descriptor_identity,
    otlp::{
        collector::metrics::v1::ExportMetricsServiceRequest,
        common::v1::{
            AnyValue, InstrumentationScope, KeyValue, any_value::Value as AttributeValue,
        },
        metrics::v1::{
            DataPointFlags, Exemplar, ExponentialHistogram, ExponentialHistogramDataPoint,
            Histogram, HistogramDataPoint, Metric, NumberDataPoint, ResourceMetrics, ScopeMetrics,
            Sum, SummaryDataPoint, metric::Data, number_data_point::Value,
            summary_data_point::ValueAtQuantile,
        },
        resource::v1::Resource,
    },
    series_identity,
};
use prost::Message;
use spiral::{Error as SdkError, Expression, Project, ScanOptions, Table};
use tokio::time::timeout_at;
use vortex_array::expr::{and, col, eq, gt_eq, lit, lt};

use crate::{StorageError, storage_error};

const MIB: usize = 1024 * 1024;
const MAX_POINTS: usize = 100_000;
const MAX_INPUT: usize = 16 * MIB;
const MAX_DECODED: usize = 128 * MIB;
const MAX_MESSAGE: usize = 64 * 1024;
const METADATA_COLUMNS: &[&str] = &[
    "sink_id",
    "metric_name",
    "service_name",
    "unit",
    "description",
    "family",
    "aggregation_temporality",
    "is_monotonic",
    "descriptor_key",
    "metric_descriptor_proto",
    "resource_proto",
    "scope_proto",
    "resource_schema_url",
    "scope_schema_url",
];
const POINT_COLUMNS: &[&str] = &[
    "start_time_unix_nano",
    "time_unix_nano",
    "flags",
    "value_int",
    "value_double",
    "count",
    "sum",
    "min",
    "max",
    "series_key",
    "point_proto",
];

/// Safe, credential-free input failures. Unsupported metric families remain input, not errors.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum MetricsInputError {
    #[error("invalid metric input request or limits")]
    Invalid,
    #[error("resource not found or not authorized")]
    NotFound,
    #[error("metric input temporarily unavailable")]
    Unavailable,
    #[error("canonical metric input is inconsistent or corrupt")]
    Corrupt,
    #[error("complete metric input exceeds the configured budget")]
    BudgetExceeded,
    #[error("metric input deadline exceeded")]
    DeadlineExceeded,
}
type Result<T> = std::result::Result<T, MetricsInputError>;

/// Host-resolved expected identity; this does not authenticate or grant resource access.
#[derive(Clone, Debug)]
pub struct MetricsInputBinding {
    pub installation: InstallationScope,
    pub sink_id: SinkId,
    pub table_id: TableId,
}
impl MetricsInputBinding {
    fn validate(&self, snapshot: &SinkSnapshot) -> Result<()> {
        snapshot
            .validate()
            .map_err(|_| MetricsInputError::Invalid)?;
        if snapshot.installation != self.installation
            || snapshot.reference.id != self.sink_id
            || !snapshot
                .destinations
                .iter()
                .any(|d| d.signal == Signal::Metrics && d.table_id == self.table_id)
        {
            return Err(MetricsInputError::NotFound);
        }
        Ok(())
    }
}

/// Hard ceilings may be lowered. Input includes repeated context and identity bytes, not just
/// unique descriptors. Decoded bytes account owned protobuf/vector/string capacities and
/// reconstruction wrappers; this is not allocator/RSS accounting. One capped cell can be decoded
/// before its owned capacity is known. No complete success is returned after any bound is crossed.
#[derive(Clone, Copy, Debug)]
pub struct MetricsInputLimits {
    pub max_points: usize,
    pub max_input_bytes: usize,
    pub max_context_bytes: usize,
    pub max_metadata_rows: usize,
    pub max_metadata_bytes: usize,
    pub max_message_bytes: usize,
    pub max_decoded_bytes: usize,
    /// Row bound only: the SDK exposes no corresponding Arrow-byte batch limit.
    pub batch_rows: usize,
}
impl Default for MetricsInputLimits {
    fn default() -> Self {
        Self {
            max_points: MAX_POINTS,
            max_input_bytes: MAX_INPUT,
            max_context_bytes: 8 * MIB,
            max_metadata_rows: MAX_POINTS,
            max_metadata_bytes: MAX_INPUT,
            max_message_bytes: MAX_MESSAGE,
            max_decoded_bytes: MAX_DECODED,
            batch_rows: 128,
        }
    }
}
impl MetricsInputLimits {
    fn validate(self) -> Result<()> {
        if self.max_points == 0
            || self.max_points > MAX_POINTS
            || self.max_metadata_rows == 0
            || self.max_metadata_rows > MAX_POINTS
            || self.max_input_bytes == 0
            || self.max_input_bytes > MAX_INPUT
            || self.max_context_bytes == 0
            || self.max_context_bytes > MAX_INPUT
            || self.max_metadata_bytes == 0
            || self.max_metadata_bytes > MAX_INPUT
            || self.max_message_bytes == 0
            || self.max_message_bytes > MAX_MESSAGE
            || self.max_decoded_bytes == 0
            || self.max_decoded_bytes > MAX_DECODED
            || self.batch_rows == 0
            || self.batch_rows > 256
        {
            return Err(MetricsInputError::Invalid);
        }
        Ok(())
    }
}

/// The engine-derived point END/observation window, inclusive start and exclusive end.
/// Equal endpoints describe an empty window and still trigger descriptor discovery.
#[derive(Clone, Debug)]
pub struct MetricsInputRequest {
    pub metric_name: String,
    /// Exact native resource `service.name` universe, independent of PromQL label translation.
    pub service_name: Option<String>,
    pub start_time_unix_nanos: u64,
    pub end_time_unix_nanos: u64,
    pub deadline: Instant,
}
impl MetricsInputRequest {
    /// Convert inclusive engine millisecond bounds without dropping their final millisecond.
    /// Negative time is outside OTLP's unsigned domain. An unrepresentable endpoint is rejected,
    /// including a range whose exclusive end would exceed u64::MAX; it is never saturated.
    pub fn from_milliseconds(
        metric_name: String,
        minimum: i64,
        maximum: i64,
        deadline: Instant,
    ) -> Result<Self> {
        if minimum > maximum {
            return Err(MetricsInputError::Invalid);
        }
        let start =
            u128::try_from(minimum.max(0)).map_err(|_| MetricsInputError::Invalid)? * 1_000_000;
        let end = if maximum < 0 {
            0
        } else {
            (maximum as u128 + 1) * 1_000_000
        };
        Ok(Self {
            metric_name,
            service_name: None,
            start_time_unix_nanos: u64::try_from(start).map_err(|_| MetricsInputError::Invalid)?,
            end_time_unix_nanos: u64::try_from(end).map_err(|_| MetricsInputError::Invalid)?,
            deadline,
        })
    }
    fn validate(&self) -> Result<()> {
        if self.metric_name.is_empty()
            || self.metric_name.len() > 1024
            || self
                .service_name
                .as_ref()
                .is_some_and(|name| name.is_empty() || name.len() > 1024)
            || self.start_time_unix_nanos > self.end_time_unix_nanos
        {
            return Err(MetricsInputError::Invalid);
        }
        check_deadline(self.deadline)
    }
}

/// A fully exhausted selection. An empty export means the pinned Table contains no descriptor
/// for this name; consumers must handle missing descriptors explicitly. All five families and
/// raw duplicate points are retained. Official known protobuf fields are preserved; unknown
/// future wire fields/noncanonical stored messages fail closed rather than being silently lost.
pub struct CompleteMetricsInput {
    pub table_id: TableId,
    pub version_id: VersionId,
    pub request: ExportMetricsServiceRequest,
    pub point_count: usize,
    pub metadata_rows: usize,
}

/// Retains ONE exact Table handle. Reads and metadata fallback never reopen its branch/path.
pub struct PinnedMetricsSource {
    table: Table,
    binding: MetricsInputBinding,
}
impl PinnedMetricsSource {
    /// Resolve and authorize through the supplied public SDK Project once, then retain the
    /// immutable Table. No credential is discovered or replaced here.
    pub async fn open(
        project: Project,
        branch: &str,
        path: &str,
        binding: MetricsInputBinding,
        snapshot: &SinkSnapshot,
        deadline: Instant,
    ) -> Result<Self> {
        binding.validate(snapshot)?;
        check_deadline(deadline)?;
        if branch.is_empty() || path.is_empty() {
            return Err(MetricsInputError::Invalid);
        }
        let table = timeout_at(deadline.into(), async {
            let head = project.branch(branch).await.map_err(sdk_error)?;
            let table = head.table(path).await.map_err(sdk_error)?;
            if table.identity().resource_id != binding.table_id.0 {
                return Err(MetricsInputError::NotFound);
            }
            Ok(table)
        })
        .await
        .map_err(|_| MetricsInputError::DeadlineExceeded)??;
        check_deadline(deadline)?;
        Ok(Self { table, binding })
    }
    pub fn table_id(&self) -> &TableId {
        &self.binding.table_id
    }
    pub fn version_id(&self) -> VersionId {
        VersionId(self.table.identity().version_id)
    }
    /// Exhaust the complete native name/sink/time/optional-service selection within all limits.
    /// If there are no candidate points, exhaust metadata with the same name/sink/service
    /// selection on this same version.
    /// Exact descriptor/context duplicates are collapsed only for empty metadata input;
    /// data points are never deduplicated. No partial export escapes on error. Metadata
    /// discovery can inspect every historical row of a name and has its own explicit bounds.
    pub async fn read(
        &self,
        request: MetricsInputRequest,
        limits: MetricsInputLimits,
    ) -> Result<CompleteMetricsInput> {
        request.validate()?;
        limits.validate()?;
        timeout_at(
            request.deadline.into(),
            self.read_before_deadline(&request, limits),
        )
        .await
        .map_err(|_| MetricsInputError::DeadlineExceeded)?
    }
    async fn read_before_deadline(
        &self,
        request: &MetricsInputRequest,
        limits: MetricsInputLimits,
    ) -> Result<CompleteMetricsInput> {
        let mut builder = InputBuilder::new(request, &self.binding.sink_id, limits);
        if request.start_time_unix_nanos != request.end_time_unix_nanos {
            let mut stream = self
                .table
                .scan(scan_options(request, &self.binding.sink_id, limits, false)?)
                .await
                .map_err(sdk_error)?
                .into_stream();
            while let Some(batch) = stream.next_batch().await {
                builder.consume(&batch.map_err(sdk_error)?, false)?;
            }
        }
        if builder.point_count == 0 {
            let mut stream = self
                .table
                .scan(scan_options(request, &self.binding.sink_id, limits, true)?)
                .await
                .map_err(sdk_error)?
                .into_stream();
            while let Some(batch) = stream.next_batch().await {
                builder.consume(&batch.map_err(sdk_error)?, true)?;
            }
        }
        check_deadline(request.deadline)?;
        if builder.export.encoded_len() > limits.max_input_bytes {
            return Err(MetricsInputError::BudgetExceeded);
        }
        Ok(CompleteMetricsInput {
            table_id: self.binding.table_id.clone(),
            version_id: self.version_id(),
            request: builder.export,
            point_count: builder.point_count,
            metadata_rows: builder.metadata_rows,
        })
    }
}
fn check_deadline(deadline: Instant) -> Result<()> {
    if Instant::now() >= deadline {
        Err(MetricsInputError::DeadlineExceeded)
    } else {
        Ok(())
    }
}
fn sdk_error(error: SdkError) -> MetricsInputError {
    match storage_error(error) {
        StorageError::NotFound => MetricsInputError::NotFound,
        _ => MetricsInputError::Unavailable,
    }
}
fn scan_options(
    request: &MetricsInputRequest,
    sink: &SinkId,
    limits: MetricsInputLimits,
    metadata: bool,
) -> Result<ScanOptions> {
    let mut predicate = and(
        eq(col("sink_id"), lit(sink.to_string())),
        eq(col("metric_name"), lit(request.metric_name.clone())),
    );
    if let Some(service) = &request.service_name {
        predicate = and(predicate, eq(col("service_name"), lit(service.clone())));
    }
    if !metadata {
        predicate = and(
            predicate,
            and(
                gt_eq(col("time_unix_nano"), lit(request.start_time_unix_nanos)),
                lt(col("time_unix_nano"), lit(request.end_time_unix_nanos)),
            ),
        );
    }
    let mut columns = METADATA_COLUMNS
        .iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>();
    if !metadata {
        columns.extend(POINT_COLUMNS.iter().map(|v| v.to_string()));
    }
    Ok(ScanOptions {
        columns: Some(columns),
        filter: Some(Expression::new(predicate).map_err(|_| MetricsInputError::Invalid)?),
        limit: Some(
            (if metadata {
                limits.max_metadata_rows
            } else {
                limits.max_points
            }) as u64
                + 1,
        ),
        batch_rows: Some(limits.batch_rows),
        ..Default::default()
    })
}

struct InputBuilder<'a> {
    request: &'a MetricsInputRequest,
    sink: &'a SinkId,
    limits: MetricsInputLimits,
    export: ExportMetricsServiceRequest,
    point_count: usize,
    metadata_rows: usize,
    input_bytes: usize,
    context_bytes: usize,
    metadata_bytes: usize,
    decoded_bytes: usize,
    descriptors: HashSet<Vec<u8>>,
}
impl<'a> InputBuilder<'a> {
    fn new(request: &'a MetricsInputRequest, sink: &'a SinkId, limits: MetricsInputLimits) -> Self {
        Self {
            request,
            sink,
            limits,
            export: ExportMetricsServiceRequest::default(),
            point_count: 0,
            metadata_rows: 0,
            input_bytes: 0,
            context_bytes: 0,
            metadata_bytes: 0,
            decoded_bytes: 0,
            descriptors: HashSet::new(),
        }
    }
    fn decode<M: Message + Default>(
        &mut self,
        bytes: &[u8],
        heap: impl FnOnce(&M) -> usize,
    ) -> Result<M> {
        if bytes.len() > self.limits.max_message_bytes {
            return Err(MetricsInputError::BudgetExceeded);
        }
        let value = M::decode(bytes).map_err(|_| MetricsInputError::Corrupt)?;
        charge(
            &mut self.decoded_bytes,
            size_of::<M>() + heap(&value),
            self.limits.max_decoded_bytes,
        )?;
        if value.encode_to_vec() != bytes {
            return Err(MetricsInputError::Corrupt);
        }
        Ok(value)
    }
    fn consume(&mut self, batch: &RecordBatch, metadata: bool) -> Result<()> {
        let columns = Columns { batch };
        for row in 0..batch.num_rows() {
            check_deadline(self.request.deadline)?;
            if metadata {
                self.metadata_rows += 1;
                if self.metadata_rows > self.limits.max_metadata_rows {
                    return Err(MetricsInputError::BudgetExceeded);
                }
            } else {
                self.point_count += 1;
                if self.point_count > self.limits.max_points {
                    return Err(MetricsInputError::BudgetExceeded);
                }
            }
            if columns.text("sink_id", row)? != self.sink.to_string()
                || columns.text("metric_name", row)? != self.request.metric_name
            {
                return Err(MetricsInputError::Corrupt);
            }
            let descriptor = columns.binary("metric_descriptor_proto", row)?;
            let resource = columns.optional_binary("resource_proto", row)?;
            let scope = columns.optional_binary("scope_proto", row)?;
            let resource_url = columns.text("resource_schema_url", row)?;
            let scope_url = columns.text("scope_schema_url", row)?;
            if [
                Some(descriptor),
                resource,
                scope,
                Some(resource_url.as_bytes()),
                Some(scope_url.as_bytes()),
            ]
            .into_iter()
            .flatten()
            .any(|value| value.len() > self.limits.max_message_bytes)
            {
                return Err(MetricsInputError::BudgetExceeded);
            }
            let bytes = descriptor.len()
                + resource.map_or(0, <[u8]>::len)
                + scope.map_or(0, <[u8]>::len)
                + resource_url.len()
                + scope_url.len();
            charge(
                &mut self.context_bytes,
                bytes,
                self.limits.max_context_bytes,
            )?;
            if metadata {
                charge(
                    &mut self.metadata_bytes,
                    bytes + 64,
                    self.limits.max_metadata_bytes,
                )?;
            } else {
                charge(
                    &mut self.input_bytes,
                    bytes
                        + columns.binary("point_proto", row)?.len()
                        + columns.binary("series_key", row)?.len()
                        + 128,
                    self.limits.max_input_bytes,
                )?;
            }
            let mut identity = Vec::new();
            for value in if metadata {
                vec![
                    Some(descriptor),
                    resource,
                    scope,
                    Some(resource_url.as_bytes()),
                    Some(scope_url.as_bytes()),
                ]
            } else {
                Vec::new()
            } {
                identity.push(u8::from(value.is_some()));
                if let Some(value) = value {
                    identity.extend_from_slice(&(value.len() as u64).to_be_bytes());
                    identity.extend_from_slice(value);
                }
            }
            // Check native/descriptor consistency on every row, even repeated metadata.
            let mut metric: Metric = self.decode(descriptor, metric_heap)?;
            validate_descriptor(&metric, &columns, row)?;
            // Validate every native service cell against its official Resource, including
            // metadata duplicates whose other context bytes have already been inspected.
            let resource = resource
                .map(|bytes| self.decode(bytes, resource_heap))
                .transpose()?;
            let native_service = columns.optional_text("service_name", row)?;
            if native_service.is_some_and(|name| name.len() > self.limits.max_message_bytes) {
                return Err(MetricsInputError::BudgetExceeded);
            }
            let actual_service = resource_service_name(resource.as_ref())?;
            if native_service != actual_service
                || self
                    .request
                    .service_name
                    .as_deref()
                    .is_some_and(|wanted| Some(wanted) != actual_service)
            {
                return Err(MetricsInputError::Corrupt);
            }
            if metadata && !self.descriptors.insert(identity.clone()) {
                continue;
            }
            if metadata {
                charge(
                    &mut self.decoded_bytes,
                    identity.capacity(),
                    self.limits.max_decoded_bytes,
                )?;
            }
            let scope = scope
                .map(|bytes| self.decode(bytes, scope_heap))
                .transpose()?;
            let context = Context {
                resource: resource.as_ref(),
                scope: scope.as_ref(),
                resource_schema_url: resource_url,
                scope_schema_url: scope_url,
            };
            if !metadata {
                self.append_point(&mut metric, context, &columns, row)?;
            }
            charge(
                &mut self.decoded_bytes,
                2 * size_of::<ResourceMetrics>()
                    + size_of::<ScopeMetrics>()
                    + resource_url.len()
                    + scope_url.len(),
                self.limits.max_decoded_bytes,
            )?;
            self.export.resource_metrics.push(ResourceMetrics {
                resource,
                schema_url: resource_url.to_owned(),
                scope_metrics: vec![ScopeMetrics {
                    scope,
                    schema_url: scope_url.to_owned(),
                    metrics: vec![metric],
                }],
            });
        }
        Ok(())
    }
    fn append_point(
        &mut self,
        metric: &mut Metric,
        context: Context<'_>,
        columns: &Columns<'_>,
        row: usize,
    ) -> Result<()> {
        let bytes = columns.binary("point_proto", row)?;
        macro_rules! point {
            ($family:expr, $type:ty, $heap:expr) => {{
                let point: $type = self.decode(bytes, $heap)?;
                if point.time_unix_nano < self.request.start_time_unix_nanos
                    || point.time_unix_nano >= self.request.end_time_unix_nanos
                    || columns.u64("time_unix_nano", row)? != point.time_unix_nano
                    || columns.u64("start_time_unix_nano", row)? != point.start_time_unix_nano
                    || columns.u32("flags", row)? != point.flags
                {
                    return Err(MetricsInputError::Corrupt);
                }
                let expected = series_identity(context, metric, &point.attributes)
                    .map_err(|_| MetricsInputError::Corrupt)?;
                if expected != columns.binary("series_key", row)? {
                    return Err(MetricsInputError::Corrupt);
                }
                $family.data_points.push(point);
            }};
        }
        // Remove the descriptor's empty data variant while validating the point against the
        // descriptor itself. Reattach the same variant after inserting the official point.
        let mut data = metric.data.take().ok_or(MetricsInputError::Corrupt)?;
        metric.data = Some(empty_data(&data));
        match &mut data {
            Data::Gauge(v) => point!(v, NumberDataPoint, number_heap),
            Data::Sum(v) => point!(v, NumberDataPoint, number_heap),
            Data::Histogram(v) => point!(v, HistogramDataPoint, histogram_heap),
            Data::ExponentialHistogram(v) => {
                point!(v, ExponentialHistogramDataPoint, exponential_heap)
            }
            Data::Summary(v) => point!(v, SummaryDataPoint, summary_heap),
        }
        validate_values(&data, columns, row)?;
        metric.data = Some(data);
        Ok(())
    }
}
fn resource_service_name(resource: Option<&Resource>) -> Result<Option<&str>> {
    let Some(resource) = resource else {
        return Ok(None);
    };
    let mut attributes = resource
        .attributes
        .iter()
        .filter(|value| value.key == "service.name");
    let Some(attribute) = attributes.next() else {
        return Ok(None);
    };
    if attributes.next().is_some() {
        return Err(MetricsInputError::Corrupt);
    }
    Ok(
        match attribute.value.as_ref().and_then(|v| v.value.as_ref()) {
            Some(AttributeValue::StringValue(value)) => Some(value.as_str()),
            _ => None,
        },
    )
}
fn charge(total: &mut usize, amount: usize, maximum: usize) -> Result<()> {
    *total = total
        .checked_add(amount)
        .filter(|value| *value <= maximum)
        .ok_or(MetricsInputError::BudgetExceeded)?;
    Ok(())
}
struct Columns<'a> {
    batch: &'a RecordBatch,
}
impl Columns<'_> {
    fn array<T: 'static>(&self, name: &str) -> Result<&T> {
        self.batch
            .column_by_name(name)
            .and_then(|v| v.as_any().downcast_ref())
            .ok_or(MetricsInputError::Corrupt)
    }
    fn text(&self, name: &str, row: usize) -> Result<&str> {
        let values: &StringArray = self.array(name)?;
        if values.is_null(row) {
            return Err(MetricsInputError::Corrupt);
        }
        Ok(values.value(row))
    }
    fn optional_text(&self, name: &str, row: usize) -> Result<Option<&str>> {
        let values: &StringArray = self.array(name)?;
        Ok((!values.is_null(row)).then(|| values.value(row)))
    }
    fn binary(&self, name: &str, row: usize) -> Result<&[u8]> {
        self.optional_binary(name, row)?
            .ok_or(MetricsInputError::Corrupt)
    }
    fn optional_binary(&self, name: &str, row: usize) -> Result<Option<&[u8]>> {
        let values: &BinaryArray = self.array(name)?;
        Ok((!values.is_null(row)).then(|| values.value(row)))
    }
    fn u64(&self, name: &str, row: usize) -> Result<u64> {
        let values: &UInt64Array = self.array(name)?;
        if values.is_null(row) {
            return Err(MetricsInputError::Corrupt);
        }
        Ok(values.value(row))
    }
    fn u32(&self, name: &str, row: usize) -> Result<u32> {
        let values: &UInt32Array = self.array(name)?;
        if values.is_null(row) {
            return Err(MetricsInputError::Corrupt);
        }
        Ok(values.value(row))
    }
    fn i32(&self, name: &str, row: usize) -> Result<i32> {
        let values: &Int32Array = self.array(name)?;
        if values.is_null(row) {
            return Err(MetricsInputError::Corrupt);
        }
        Ok(values.value(row))
    }
}
fn empty_data(data: &Data) -> Data {
    match data {
        Data::Gauge(_) => Data::Gauge(Default::default()),
        Data::Sum(v) => Data::Sum(Sum {
            aggregation_temporality: v.aggregation_temporality,
            is_monotonic: v.is_monotonic,
            ..Default::default()
        }),
        Data::Histogram(v) => Data::Histogram(Histogram {
            aggregation_temporality: v.aggregation_temporality,
            ..Default::default()
        }),
        Data::ExponentialHistogram(v) => Data::ExponentialHistogram(ExponentialHistogram {
            aggregation_temporality: v.aggregation_temporality,
            ..Default::default()
        }),
        Data::Summary(_) => Data::Summary(Default::default()),
    }
}
fn descriptor(data: &Data) -> (i32, Option<i32>, Option<bool>, usize) {
    match data {
        Data::Gauge(v) => (0, None, None, v.data_points.len()),
        Data::Sum(v) => (
            1,
            Some(v.aggregation_temporality),
            Some(v.is_monotonic),
            v.data_points.len(),
        ),
        Data::Histogram(v) => (
            2,
            Some(v.aggregation_temporality),
            None,
            v.data_points.len(),
        ),
        Data::ExponentialHistogram(v) => (
            3,
            Some(v.aggregation_temporality),
            None,
            v.data_points.len(),
        ),
        Data::Summary(v) => (4, None, None, v.data_points.len()),
    }
}
fn validate_descriptor(metric: &Metric, columns: &Columns<'_>, row: usize) -> Result<()> {
    let data = metric.data.as_ref().ok_or(MetricsInputError::Corrupt)?;
    let (family, temporality, monotonic, points) = descriptor(data);
    let temporal: &Int32Array = columns.array("aggregation_temporality")?;
    let mono: &BooleanArray = columns.array("is_monotonic")?;
    if metric.name != columns.text("metric_name", row)?
        || metric.unit != columns.text("unit", row)?
        || metric.description != columns.text("description", row)?
        || points != 0
        || columns.i32("family", row)? != family
        || temporality != (!temporal.is_null(row)).then(|| temporal.value(row))
        || monotonic != (!mono.is_null(row)).then(|| mono.value(row))
        || descriptor_identity(metric).map_err(|_| MetricsInputError::Corrupt)?
            != columns.binary("descriptor_key", row)?
    {
        return Err(MetricsInputError::Corrupt);
    }
    Ok(())
}
#[derive(Default)]
struct PointScalars {
    integer: Option<i64>,
    double: Option<f64>,
    count: Option<u64>,
    sum: Option<f64>,
    minimum: Option<f64>,
    maximum: Option<f64>,
    flags: u32,
}
fn validate_values(data: &Data, columns: &Columns<'_>, row: usize) -> Result<()> {
    let values = match data {
        Data::Gauge(v) => number_values(&v.data_points[0]),
        Data::Sum(v) => number_values(&v.data_points[0]),
        Data::Histogram(v) => {
            let p = &v.data_points[0];
            PointScalars {
                count: Some(p.count),
                sum: p.sum,
                minimum: p.min,
                maximum: p.max,
                flags: p.flags,
                ..Default::default()
            }
        }
        Data::ExponentialHistogram(v) => {
            let p = &v.data_points[0];
            PointScalars {
                count: Some(p.count),
                sum: p.sum,
                minimum: p.min,
                maximum: p.max,
                flags: p.flags,
                ..Default::default()
            }
        }
        Data::Summary(v) => {
            let p = &v.data_points[0];
            PointScalars {
                count: Some(p.count),
                sum: Some(p.sum),
                flags: p.flags,
                ..Default::default()
            }
        }
    };
    // A staleness marker's other payload fields are ignored by the OTLP data model.
    if values.flags & DataPointFlags::NoRecordedValueMask as u32 != 0 {
        return Ok(());
    }
    let ints: &Int64Array = columns.array("value_int")?;
    let counts: &UInt64Array = columns.array("count")?;
    if values.integer != (!ints.is_null(row)).then(|| ints.value(row))
        || values.count != (!counts.is_null(row)).then(|| counts.value(row))
    {
        return Err(MetricsInputError::Corrupt);
    }
    for (name, expected) in [
        ("value_double", values.double),
        ("sum", values.sum),
        ("min", values.minimum),
        ("max", values.maximum),
    ] {
        let actual: &Float64Array = columns.array(name)?;
        if expected.map(f64::to_bits) != (!actual.is_null(row)).then(|| actual.value(row).to_bits())
        {
            return Err(MetricsInputError::Corrupt);
        }
    }
    Ok(())
}
fn number_values(point: &NumberDataPoint) -> PointScalars {
    let (integer, double) = match point.value {
        Some(Value::AsInt(v)) => (Some(v), None),
        Some(Value::AsDouble(v)) => (None, Some(v)),
        None => (None, None),
    };
    PointScalars {
        integer,
        double,
        flags: point.flags,
        ..Default::default()
    }
}

// Owned capacity accounting for the pinned official message shapes. Static fields are charged
// by decode(); these helpers count heap payloads, including repeated empty messages and nested
// AnyValue containers, so encoded-byte limits alone cannot hide context amplification.
fn vector_heap<T>(values: &Vec<T>, nested: impl Fn(&T) -> usize) -> usize {
    values.capacity() * size_of::<T>() + values.iter().map(nested).sum::<usize>()
}
fn attributes_heap(values: &Vec<KeyValue>) -> usize {
    vector_heap(values, |v| {
        v.key.capacity() + v.value.as_ref().map_or(0, any_heap)
    })
}
fn any_heap(value: &AnyValue) -> usize {
    match value.value.as_ref() {
        Some(AttributeValue::StringValue(v)) => v.capacity(),
        Some(AttributeValue::BytesValue(v)) => v.capacity(),
        Some(AttributeValue::ArrayValue(v)) => vector_heap(&v.values, any_heap),
        Some(AttributeValue::KvlistValue(v)) => attributes_heap(&v.values),
        _ => 0,
    }
}
fn resource_heap(value: &Resource) -> usize {
    attributes_heap(&value.attributes)
        + vector_heap(&value.entity_refs, |v| {
            v.schema_url.capacity()
                + v.r#type.capacity()
                + vector_heap(&v.id_keys, String::capacity)
                + vector_heap(&v.description_keys, String::capacity)
        })
}
fn scope_heap(value: &InstrumentationScope) -> usize {
    value.name.capacity() + value.version.capacity() + attributes_heap(&value.attributes)
}
fn metric_heap(value: &Metric) -> usize {
    value.name.capacity()
        + value.description.capacity()
        + value.unit.capacity()
        + attributes_heap(&value.metadata)
        + match value.data.as_ref() {
            Some(Data::Gauge(v)) => vector_heap(&v.data_points, number_heap),
            Some(Data::Sum(v)) => vector_heap(&v.data_points, number_heap),
            Some(Data::Histogram(v)) => vector_heap(&v.data_points, histogram_heap),
            Some(Data::ExponentialHistogram(v)) => vector_heap(&v.data_points, exponential_heap),
            Some(Data::Summary(v)) => vector_heap(&v.data_points, summary_heap),
            None => 0,
        }
}
fn exemplars_heap(values: &Vec<Exemplar>) -> usize {
    vector_heap(values, |v| {
        attributes_heap(&v.filtered_attributes) + v.trace_id.capacity() + v.span_id.capacity()
    })
}
fn number_heap(value: &NumberDataPoint) -> usize {
    attributes_heap(&value.attributes) + exemplars_heap(&value.exemplars)
}
fn histogram_heap(value: &HistogramDataPoint) -> usize {
    attributes_heap(&value.attributes)
        + exemplars_heap(&value.exemplars)
        + value.bucket_counts.capacity() * 8
        + value.explicit_bounds.capacity() * 8
}
fn exponential_heap(value: &ExponentialHistogramDataPoint) -> usize {
    attributes_heap(&value.attributes)
        + exemplars_heap(&value.exemplars)
        + value
            .positive
            .as_ref()
            .map_or(0, |v| v.bucket_counts.capacity() * 8)
        + value
            .negative
            .as_ref()
            .map_or(0, |v| v.bucket_counts.capacity() * 8)
}
fn summary_heap(value: &SummaryDataPoint) -> usize {
    attributes_heap(&value.attributes)
        + value.quantile_values.capacity() * size_of::<ValueAtQuantile>()
}

#[cfg(test)]
mod tests;
