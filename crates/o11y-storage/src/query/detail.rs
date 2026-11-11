use std::time::Instant;

use arrow_array::{Array, BinaryArray, RecordBatch, StringArray, UInt64Array};
use o11y_model::{DomainError, SinkId};
use o11y_telemetry::{LogPayloadJson, LogPayloadJsonError, decode_log_payload_json};
use serde_json::Value;
use spiral::{Error as SdkError, ScanOptions, Table};
use tokio::time::timeout_at;

use super::{ROW_ID_COLUMN, column, query_error, sink_filter};

const MAX_STORED_BYTES: usize = 1024 * 1024;
const COLUMNS: [&str; 5] = [
    "log_record_proto",
    "resource_proto",
    "scope_proto",
    "resource_schema_url",
    "scope_schema_url",
];

#[derive(Debug, PartialEq)]
pub struct LogDetail {
    pub record: Value,
    pub resource: Option<Value>,
    pub scope: Option<Value>,
    pub resource_schema_url: String,
    pub scope_schema_url: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum LogDetailError {
    #[error("resource not found or not authorized")]
    NotFound,
    #[error("log detail temporarily unavailable")]
    Unavailable,
    #[error("query execution deadline exceeded")]
    DeadlineExceeded,
    #[error("stored log exceeds the detail response budget")]
    ResponseTooLarge,
}

/// Read one row in the exact Table version the host resolved from the Catalog snapshot
/// with current delegated user ∩ installation authority. The host verifies Table identity
/// and version before calling.
pub async fn read_log_detail(
    table: &Table,
    sink: &SinkId,
    row_id: u64,
    deadline: Instant,
) -> Result<LogDetail, LogDetailError> {
    check_deadline(deadline)?;
    timeout_at(deadline.into(), read(table, sink, row_id, deadline))
        .await
        .map_err(|_| LogDetailError::DeadlineExceeded)?
}

async fn read(
    table: &Table,
    sink: &SinkId,
    row_id: u64,
    deadline: Instant,
) -> Result<LogDetail, LogDetailError> {
    let scan = table
        .scan(scan_options(sink, row_id)?)
        .await
        .map_err(scan_error)?;
    let mut stream = scan.into_stream();
    let mut detail = None;
    while let Some(batch) = stream.next_batch().await {
        check_deadline(deadline)?;
        let batch = batch.map_err(scan_error)?;
        if batch.num_rows() == 0 {
            continue;
        }
        if batch.num_rows() != 1 || detail.is_some() {
            return Err(LogDetailError::Unavailable);
        }
        let decoded = decode_detail(&batch, row_id);
        check_deadline(deadline)?;
        detail = Some(decoded?);
    }
    check_deadline(deadline)?;
    detail.ok_or(LogDetailError::NotFound)
}

fn check_deadline(deadline: Instant) -> Result<(), LogDetailError> {
    if Instant::now() >= deadline {
        return Err(LogDetailError::DeadlineExceeded);
    }
    Ok(())
}

fn scan_options(sink: &SinkId, row_id: u64) -> Result<ScanOptions, LogDetailError> {
    // Spiral assigns row IDs from half-open ranges, so MAX cannot be a stored row ID.
    let end = row_id.checked_add(1).ok_or(LogDetailError::NotFound)?;
    Ok(ScanOptions {
        columns: Some(COLUMNS.into_iter().map(str::to_owned).collect()),
        filter: Some(sink_filter(sink).map_err(|_| LogDetailError::Unavailable)?),
        row_id_column: Some(ROW_ID_COLUMN.into()),
        row_ids: Some(std::iter::once(row_id..end).collect()),
        // A second hit signals an invariant violation.
        limit: Some(2),
        batch_rows: Some(2),
        ..Default::default()
    })
}

fn scan_error(error: SdkError) -> LogDetailError {
    match query_error(error) {
        DomainError::NotFound => LogDetailError::NotFound,
        _ => LogDetailError::Unavailable,
    }
}

fn detail_column<'a, T: 'static>(
    batch: &'a RecordBatch,
    name: &str,
) -> Result<&'a T, LogDetailError> {
    column(batch, name).map_err(|_| LogDetailError::Unavailable)
}

fn decode_detail(batch: &RecordBatch, row_id: u64) -> Result<LogDetail, LogDetailError> {
    let id = detail_column::<UInt64Array>(batch, ROW_ID_COLUMN)?;
    let record = detail_column::<BinaryArray>(batch, "log_record_proto")?;
    let resource = detail_column::<BinaryArray>(batch, "resource_proto")?;
    let scope = detail_column::<BinaryArray>(batch, "scope_proto")?;
    let resource_schema_url = detail_column::<StringArray>(batch, "resource_schema_url")?;
    let scope_schema_url = detail_column::<StringArray>(batch, "scope_schema_url")?;
    if id.is_null(0)
        || id.value(0) != row_id
        || record.is_null(0)
        || resource_schema_url.is_null(0)
        || scope_schema_url.is_null(0)
    {
        return Err(LogDetailError::Unavailable);
    }
    let record = record.value(0);
    let resource = (!resource.is_null(0)).then(|| resource.value(0));
    let scope = (!scope.is_null(0)).then(|| scope.value(0));
    let resource_schema_url = resource_schema_url.value(0);
    let scope_schema_url = scope_schema_url.value(0);
    let stored_bytes = record.len()
        + resource.map_or(0, <[u8]>::len)
        + scope.map_or(0, <[u8]>::len)
        + resource_schema_url.len()
        + scope_schema_url.len();
    if stored_bytes > MAX_STORED_BYTES {
        return Err(LogDetailError::ResponseTooLarge);
    }
    let LogPayloadJson {
        record,
        resource,
        scope,
    } = decode_log_payload_json(record, resource, scope).map_err(|error| match error {
        LogPayloadJsonError::Malformed => LogDetailError::Unavailable,
        LogPayloadJsonError::StructureLimit => LogDetailError::ResponseTooLarge,
    })?;
    Ok(LogDetail {
        record,
        resource,
        scope,
        resource_schema_url: resource_schema_url.to_owned(),
        scope_schema_url: scope_schema_url.to_owned(),
    })
}

#[cfg(test)]
mod tests;
