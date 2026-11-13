//! Native filtered spans reads over one immutable Table version, with no assembly/completion claim.
use std::time::Instant;

use arrow_array::{
    Array, BinaryArray, Int32Array, RecordBatch, StringArray, UInt32Array, UInt64Array,
};
use o11y_model::{
    DomainError, InstallationScope, Signal, SinkId, SinkSnapshot, TableId, VersionId,
};
use spiral::{Error as SdkError, Expression, Project, ScanOptions};
use tokio::time::timeout_at;
use vortex_array::expr::{and, col, eq, gt_eq, lit, lt};

use crate::{StorageError, storage_error};

const MAX_SPANS: usize = 1_000;
const MAX_BYTES: usize = 4 * 1024 * 1024;
const OVERHEAD: usize = 4096;
const COLUMNS: [&str; 17] = [
    "trace_id",
    "span_id",
    "parent_span_id",
    "start_time_unix_nano",
    "end_time_unix_nano",
    "ingested_at_unix_nano",
    "name",
    "kind",
    "service_name",
    "status_code",
    "status_message",
    "flags",
    "span_proto",
    "resource_proto",
    "scope_proto",
    "resource_schema_url",
    "scope_schema_url",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TraceSelection {
    /// All matching spans visible at this Table version, subject to result/deadline bounds.
    TraceId([u8; 16]),
    /// Match span START time in [start,end), optionally one exact service. This is not an
    /// overlap query and does not imply complete traces or a global trace-summary result.
    Window {
        start_time_unix_nanos: u64,
        end_time_unix_nanos: u64,
        service_name: Option<String>,
        conversation_id: Option<String>,
    },
}
#[derive(Clone, Debug)]
pub struct SearchTracesRequest {
    pub selection: TraceSelection,
    pub max_spans: usize,
    /// Conservative JSON-oriented budget including official proto/context bytes and metadata.
    /// The HTTP host must additionally cap final serialized wire bytes.
    pub max_response_bytes: usize,
    pub deadline: Instant,
}
impl SearchTracesRequest {
    pub fn validate(&self) -> Result<(), DomainError> {
        let invalid = match &self.selection {
            TraceSelection::TraceId(id) => id.iter().all(|v| *v == 0),
            TraceSelection::Window {
                start_time_unix_nanos,
                end_time_unix_nanos,
                service_name,
                conversation_id,
            } => {
                crate::query::validate_id(conversation_id.as_deref())?;
                start_time_unix_nanos >= end_time_unix_nanos
                    || service_name
                        .as_ref()
                        .is_some_and(|value| value.is_empty() || value.len() > 1024)
            }
        };
        if invalid
            || self.max_spans == 0
            || self.max_spans > MAX_SPANS
            || self.max_response_bytes < OVERHEAD
            || self.max_response_bytes > MAX_BYTES
        {
            return Err(DomainError::Invalid);
        }
        if self.deadline <= Instant::now() {
            return Err(DomainError::DeadlineExceeded);
        }
        Ok(())
    }
}
/// One stored span row. Duplicate IDs, orphan/late parents and source ordering are preserved.
/// None status/context is distinct from present empty official protobuf messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpanRow {
    pub trace_id: Vec<u8>,
    pub span_id: Vec<u8>,
    pub parent_span_id: Vec<u8>,
    pub start_time_unix_nanos: u64,
    pub end_time_unix_nanos: u64,
    pub ingested_at_unix_nanos: u64,
    pub name: String,
    pub kind: i32,
    pub service_name: Option<String>,
    pub status_code: Option<i32>,
    pub status_message: Option<String>,
    pub flags: u32,
    pub span_proto: Vec<u8>,
    pub resource_proto: Option<Vec<u8>>,
    pub scope_proto: Option<Vec<u8>>,
    pub resource_schema_url: String,
    pub scope_schema_url: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TraceSearchLimit {
    Spans,
    ResponseBytes,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchTracesResult {
    pub table_id: TableId,
    pub version_id: VersionId,
    pub spans: Vec<SpanRow>,
    /// None proves matching scan exhaustion at this snapshot only, never trace completeness.
    pub truncation: Option<TraceSearchLimit>,
}
/// The host MUST supply the current delegated USER ∩ installation Project client. This type
/// provides no authorization or installation/producer fallback and owns no query engine/cache.
pub struct SpiralTracesSearcher {
    project: Project,
    branch: String,
    path: String,
    installation: InstallationScope,
    table_id: TableId,
}
impl SpiralTracesSearcher {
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
        request: SearchTracesRequest,
    ) -> Result<SearchTracesResult, DomainError> {
        request.validate()?;
        snapshot.validate()?;
        let destination = snapshot
            .destinations
            .iter()
            .find(|v| v.signal == Signal::Traces)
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
        request: SearchTracesRequest,
    ) -> Result<SearchTracesResult, DomainError> {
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
        let mut result = SearchTracesResult {
            table_id: self.table_id.clone(),
            version_id: VersionId(identity.version_id),
            spans: vec![],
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
fn scan_options(request: &SearchTracesRequest, sink: &SinkId) -> Result<ScanOptions, DomainError> {
    let mut filter = Expression::new(eq(col("sink_id"), lit(sink.to_string())))
        .map_err(|_| DomainError::Invalid)?;
    match &request.selection {
        TraceSelection::TraceId(id) => {
            filter = filter
                .and(
                    &Expression::new(eq(col("trace_id"), lit(id.as_slice())))
                        .map_err(|_| DomainError::Invalid)?,
                )
                .map_err(|_| DomainError::Invalid)?
        }
        TraceSelection::Window {
            start_time_unix_nanos,
            end_time_unix_nanos,
            service_name,
            conversation_id,
        } => {
            if let Some(id) = conversation_id {
                filter = filter
                    .and(&crate::query::exact_conversation(
                        crate::ConversationSignal::Spans,
                        id,
                    )?)
                    .map_err(|_| DomainError::Invalid)?;
            }
            filter = filter
                .and(
                    &Expression::new(and(
                        gt_eq(col("start_time_unix_nano"), lit(*start_time_unix_nanos)),
                        lt(col("start_time_unix_nano"), lit(*end_time_unix_nanos)),
                    ))
                    .map_err(|_| DomainError::Invalid)?,
                )
                .map_err(|_| DomainError::Invalid)?;
            if let Some(service) = service_name {
                filter = filter
                    .and(
                        &Expression::new(eq(col("service_name"), lit(service.clone())))
                            .map_err(|_| DomainError::Invalid)?,
                    )
                    .map_err(|_| DomainError::Invalid)?;
            }
        }
    }
    Ok(ScanOptions {
        columns: Some(COLUMNS.iter().map(|v| v.to_string()).collect()),
        filter: Some(filter),
        limit: Some(request.max_spans as u64 + 1),
        batch_rows: Some(64),
        ..Default::default()
    })
}
fn consume_batch(
    result: &mut SearchTracesResult,
    batch: &RecordBatch,
    request: &SearchTracesRequest,
    bytes: &mut usize,
) -> Result<bool, DomainError> {
    let view = SpanBatch::new(batch)?;
    for index in 0..batch.num_rows() {
        if Instant::now() >= request.deadline {
            return Err(DomainError::DeadlineExceeded);
        }
        if result.spans.len() == request.max_spans {
            result.truncation = Some(TraceSearchLimit::Spans);
            return Ok(true);
        }
        let cost = view.response_bytes(index)?;
        if cost > request.max_response_bytes.saturating_sub(*bytes) {
            result.truncation = Some(TraceSearchLimit::ResponseBytes);
            return Ok(true);
        }
        *bytes += cost;
        result.spans.push(view.row(index));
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
        .and_then(|array| array.as_any().downcast_ref())
        .ok_or(DomainError::Unavailable)
}
struct SpanBatch<'a> {
    trace: &'a BinaryArray,
    span: &'a BinaryArray,
    parent: &'a BinaryArray,
    start: &'a UInt64Array,
    end: &'a UInt64Array,
    ingested: &'a UInt64Array,
    name: &'a StringArray,
    kind: &'a Int32Array,
    service: &'a StringArray,
    status: &'a Int32Array,
    status_message: &'a StringArray,
    flags: &'a UInt32Array,
    span_proto: &'a BinaryArray,
    resource_proto: &'a BinaryArray,
    scope_proto: &'a BinaryArray,
    resource_schema: &'a StringArray,
    scope_schema: &'a StringArray,
}
impl<'a> SpanBatch<'a> {
    fn new(batch: &'a RecordBatch) -> Result<Self, DomainError> {
        Ok(Self {
            trace: column(batch, "trace_id")?,
            span: column(batch, "span_id")?,
            parent: column(batch, "parent_span_id")?,
            start: column(batch, "start_time_unix_nano")?,
            end: column(batch, "end_time_unix_nano")?,
            ingested: column(batch, "ingested_at_unix_nano")?,
            name: column(batch, "name")?,
            kind: column(batch, "kind")?,
            service: column(batch, "service_name")?,
            status: column(batch, "status_code")?,
            status_message: column(batch, "status_message")?,
            flags: column(batch, "flags")?,
            span_proto: column(batch, "span_proto")?,
            resource_proto: column(batch, "resource_proto")?,
            scope_proto: column(batch, "scope_proto")?,
            resource_schema: column(batch, "resource_schema_url")?,
            scope_schema: column(batch, "scope_schema_url")?,
        })
    }
    fn response_bytes(&self, index: usize) -> Result<usize, DomainError> {
        let required: [&dyn Array; 12] = [
            self.trace,
            self.span,
            self.parent,
            self.start,
            self.end,
            self.ingested,
            self.name,
            self.kind,
            self.flags,
            self.span_proto,
            self.resource_schema,
            self.scope_schema,
        ];
        if required.iter().any(|array| array.is_null(index))
            || self.status.is_null(index) != self.status_message.is_null(index)
        {
            return Err(DomainError::Unavailable);
        }
        let strings = self.name.value(index).len()
            + self.resource_schema.value(index).len()
            + self.scope_schema.value(index).len()
            + string_value(self.service, index).map_or(0, str::len)
            + string_value(self.status_message, index).map_or(0, str::len);
        let binary = self.trace.value(index).len()
            + self.span.value(index).len()
            + self.parent.value(index).len()
            + self.span_proto.value(index).len()
            + binary_value(self.resource_proto, index).map_or(0, <[u8]>::len)
            + binary_value(self.scope_proto, index).map_or(0, <[u8]>::len);
        // Conservative escaping/base64/hex/byte-array budget before owned row allocation.
        Ok(1024 + 6 * (strings + binary))
    }
    fn row(&self, index: usize) -> SpanRow {
        SpanRow {
            trace_id: self.trace.value(index).to_vec(),
            span_id: self.span.value(index).to_vec(),
            parent_span_id: self.parent.value(index).to_vec(),
            start_time_unix_nanos: self.start.value(index),
            end_time_unix_nanos: self.end.value(index),
            ingested_at_unix_nanos: self.ingested.value(index),
            name: self.name.value(index).into(),
            kind: self.kind.value(index),
            service_name: string_value(self.service, index).map(str::to_owned),
            status_code: (!self.status.is_null(index)).then(|| self.status.value(index)),
            status_message: string_value(self.status_message, index).map(str::to_owned),
            flags: self.flags.value(index),
            span_proto: self.span_proto.value(index).to_vec(),
            resource_proto: binary_value(self.resource_proto, index).map(<[u8]>::to_vec),
            scope_proto: binary_value(self.scope_proto, index).map(<[u8]>::to_vec),
            resource_schema_url: self.resource_schema.value(index).into(),
            scope_schema_url: self.scope_schema.value(index).into(),
        }
    }
}
fn string_value(array: &StringArray, index: usize) -> Option<&str> {
    (!array.is_null(index)).then(|| array.value(index))
}
fn binary_value(array: &BinaryArray, index: usize) -> Option<&[u8]> {
    (!array.is_null(index)).then(|| array.value(index))
}

#[cfg(test)]
mod tests;
