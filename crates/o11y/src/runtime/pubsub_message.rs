//! The pilot's versioned Pub/Sub payload. The immutable sink revision identifies the
//! retained installation, Table, schema, and processing definition.

use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use o11y_auth::AuthenticatedSink;
use o11y_ingest::PublishError;
use o11y_model::{
    AcceptedEnvelope, ContractVersion, Signal, SinkId, SinkReference, SinkRevision, WorkloadId,
};
use o11y_storage::{LogWriteSize, log_write_size};
use o11y_telemetry::Logs;
use prost::Message;
use uuid::Uuid;

use super::publish_error;

const WIRE_VERSION: u32 = 1;
const MAX_OTLP_BYTES: usize = 1024 * 1024;
const MAX_MESSAGE_BYTES: usize = MAX_OTLP_BYTES + 512;
const MAX_PRODUCER_BYTES: usize = 256;

#[derive(Message)]
#[prost(skip_debug)]
struct LogsMessage {
    #[prost(uint32, tag = "1")]
    version: u32,
    #[prost(bytes, tag = "2")]
    operation_id: Vec<u8>,
    #[prost(bytes, tag = "3")]
    sink_id: Vec<u8>,
    #[prost(uint64, tag = "4")]
    sink_revision: u64,
    #[prost(string, tag = "5")]
    producer_id: String,
    #[prost(uint64, tag = "6")]
    accepted_at_unix_nanos: u64,
    #[prost(bytes = "bytes", tag = "7")]
    protobuf: Bytes,
}

pub(super) struct QueuedLogs {
    pub envelope: AcceptedEnvelope,
    pub logs: Logs,
    pub size: LogWriteSize,
}

pub(super) fn encode(
    sink: &AuthenticatedSink,
    logs: Logs,
) -> Result<Option<Vec<u8>>, PublishError> {
    let accepted_at_unix_nanos = u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| PublishError::Unavailable)?
            .as_nanos(),
    )
    .map_err(|_| PublishError::Unavailable)?;
    if accepted_at_unix_nanos >= sink.producer().expires_at_unix_nanos() {
        return Err(PublishError::NotFound);
    }
    let size = log_write_size(&logs).map_err(publish_error)?;
    if size.rows == 0 {
        return Ok(None);
    }
    let reference = &sink.snapshot().reference;
    let message = LogsMessage {
        version: WIRE_VERSION,
        operation_id: Uuid::now_v7().as_bytes().to_vec(),
        sink_id: reference.id.0.as_bytes().to_vec(),
        sink_revision: reference.revision.0.0,
        producer_id: sink.producer().audience().producer_id.as_str().to_owned(),
        accepted_at_unix_nanos,
        protobuf: logs.into_raw(),
    };
    message.validate()?;
    Ok(Some(message.encode_to_vec()))
}

impl LogsMessage {
    fn validate(&self) -> Result<(), PublishError> {
        if self.version != WIRE_VERSION
            || self.accepted_at_unix_nanos == 0
            || self.sink_revision == 0
            || self.protobuf.len() > MAX_OTLP_BYTES
            || self.producer_id.len() > MAX_PRODUCER_BYTES
            || !self.producer_id.strip_prefix("work_").is_some_and(|id| {
                !id.is_empty() && !id.chars().any(|c| c.is_control() || c.is_whitespace())
            })
        {
            return Err(PublishError::Invalid);
        }
        Ok(())
    }
}

impl QueuedLogs {
    pub(super) fn decode(data: Bytes) -> Result<Self, PublishError> {
        if data.len() > MAX_MESSAGE_BYTES {
            return Err(PublishError::Invalid);
        }
        let message = LogsMessage::decode(data).map_err(|_| PublishError::Invalid)?;
        message.validate()?;
        let id = |bytes: &[u8]| {
            Uuid::from_slice(bytes)
                .ok()
                .filter(|id| !id.is_nil())
                .ok_or(PublishError::Invalid)
        };
        let envelope = AcceptedEnvelope {
            version: ContractVersion::V1,
            operation_id: id(&message.operation_id)?,
            sink: SinkReference {
                id: SinkId(id(&message.sink_id)?),
                revision: SinkRevision(message.sink_revision.into()),
            },
            signal: Signal::Logs,
            producer_id: WorkloadId::from(message.producer_id),
            accepted_at_unix_nanos: message.accepted_at_unix_nanos,
            protobuf: message.protobuf,
        };
        let logs =
            Logs::decode_bytes(envelope.protobuf.clone()).map_err(|_| PublishError::Invalid)?;
        let size = log_write_size(&logs).map_err(publish_error)?;
        if size.rows == 0 {
            return Err(PublishError::Invalid);
        }
        Ok(Self {
            envelope,
            logs,
            size,
        })
    }
}

#[cfg(test)]
pub(super) fn fixture_message(
    sink: &SinkId,
    operation_id: Uuid,
    accepted_at_unix_nanos: u64,
) -> Vec<u8> {
    // One zero-clock record followed by an unknown top-level field.
    const RAW: &[u8] = &[0x0a, 4, 0x12, 2, 0x12, 0, 0x98, 6, 7];
    LogsMessage {
        version: WIRE_VERSION,
        operation_id: operation_id.as_bytes().to_vec(),
        sink_id: sink.0.as_bytes().to_vec(),
        sink_revision: 7,
        producer_id: "work_fixture".into(),
        accepted_at_unix_nanos,
        protobuf: Bytes::from_static(RAW),
    }
    .encode_to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_message_preserves_exact_bytes_identity_and_timestamp() {
        let sink = SinkId(Uuid::new_v4());
        let operation = Uuid::new_v4();
        let data = fixture_message(&sink, operation, 91);
        let original = LogsMessage::decode(data.as_slice()).unwrap().protobuf;
        let queued = QueuedLogs::decode(data.into()).unwrap();
        assert_eq!(queued.envelope.sink.id, sink);
        assert_eq!(queued.envelope.sink.revision.0.0, 7);
        assert_eq!(queued.envelope.operation_id, operation);
        assert_eq!(queued.envelope.accepted_at_unix_nanos, 91);
        assert_eq!(queued.envelope.protobuf, original);
        assert_eq!(queued.logs.raw(), original.as_ref());
        assert_eq!(queued.size.rows, 1);
    }

    #[test]
    fn invalid_or_empty_messages_cannot_be_committed() {
        let data = fixture_message(&SinkId(Uuid::new_v4()), Uuid::new_v4(), 91);
        let mut message = LogsMessage::decode(data.as_slice()).unwrap();
        message.version += 1;
        assert_eq!(
            QueuedLogs::decode(message.encode_to_vec().into()).err(),
            Some(PublishError::Invalid)
        );
        message.version = WIRE_VERSION;
        message.protobuf = Bytes::new();
        assert_eq!(
            QueuedLogs::decode(message.encode_to_vec().into()).err(),
            Some(PublishError::Invalid)
        );
        assert_eq!(
            QueuedLogs::decode(Bytes::from(vec![0; MAX_MESSAGE_BYTES + 1])).err(),
            Some(PublishError::Invalid)
        );
    }
}
