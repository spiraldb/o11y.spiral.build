use o11y_telemetry::Logs;
use prost::Message;

use crate::StorageError;

const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;
const MAX_LOG_RECORDS: usize = 10_000;

/// Maximum number of requests in one write, including empty requests.
pub const MAX_LOG_WRITES: usize = 64;

/// One accepted OTLP request and its original acceptance time.
#[derive(Clone, Copy)]
pub struct LogWrite<'a> {
    pub logs: &'a Logs,
    pub accepted_at_unix_nanos: u64,
}

/// Compatibility name for existing logs publication callers.
pub type LogWriteSize = WriteSize;

/// Size of a telemetry request or group. Logs charge repeated protobuf context before
/// projection; traces and metrics conservatively charge the projected Arrow allocation.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WriteSize {
    pub raw_bytes: usize,
    pub rows: usize,
    /// Repeated per-row protobuf payloads and schema URLs. Native copies of payload fields and
    /// per-row column overhead are bounded by this cost and the row limit, respectively.
    pub projected_bytes: usize,
}

impl WriteSize {
    /// Combine sizes while enforcing the same byte and row ceilings as a single synchronous write.
    pub fn checked_add(self, next: Self) -> Result<Self, StorageError> {
        Ok(Self {
            raw_bytes: charge(self.raw_bytes, next.raw_bytes, MAX_REQUEST_BYTES)?,
            rows: charge(self.rows, next.rows, MAX_LOG_RECORDS)?,
            projected_bytes: charge(
                self.projected_bytes,
                next.projected_bytes,
                MAX_REQUEST_BYTES,
            )?,
        })
    }
}

/// Check request bytes, rows and repeated context before materializing the projection.
/// Shared resource and scope messages are sized once and charged for every associated row.
pub fn log_write_size(logs: &Logs) -> Result<LogWriteSize, StorageError> {
    let mut size = LogWriteSize {
        raw_bytes: charge(0, logs.raw().len(), MAX_REQUEST_BYTES)?,
        ..LogWriteSize::default()
    };
    for group in &logs.message().resource_logs {
        let mut resource_bytes = None;
        for scope in &group.scope_logs {
            let rows = scope.log_records.len();
            if rows == 0 {
                continue;
            }
            size.rows = charge(size.rows, rows, MAX_LOG_RECORDS)?;
            let resource_bytes = *resource_bytes.get_or_insert_with(|| {
                group.resource.as_ref().map_or(0, Message::encoded_len) + group.schema_url.len()
            });
            let scope_bytes =
                scope.scope.as_ref().map_or(0, Message::encoded_len) + scope.schema_url.len();
            let context_bytes = charge(resource_bytes, scope_bytes, MAX_REQUEST_BYTES)?
                .checked_mul(rows)
                .ok_or(StorageError::Invalid)?;
            size.projected_bytes = charge(size.projected_bytes, context_bytes, MAX_REQUEST_BYTES)?;
            for record in &scope.log_records {
                size.projected_bytes = charge(
                    size.projected_bytes,
                    record.encoded_len(),
                    MAX_REQUEST_BYTES,
                )?;
            }
        }
    }
    Ok(size)
}

/// The combined size of `writes`, within the limits of one write.
pub(crate) fn log_writes_size(writes: &[LogWrite<'_>]) -> Result<LogWriteSize, StorageError> {
    writes
        .iter()
        .try_fold(LogWriteSize::default(), |size, write| {
            size.checked_add(log_write_size(write.logs)?)
        })
}

fn charge(used: usize, added: usize, limit: usize) -> Result<usize, StorageError> {
    used.checked_add(added)
        .filter(|total| *total <= limit)
        .ok_or(StorageError::Invalid)
}
