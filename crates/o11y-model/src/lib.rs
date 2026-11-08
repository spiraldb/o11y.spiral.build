//! Draft shared boundaries for ingestion and recoverable publication.
//!
//! These are internal domain interfaces, not a second HTTP contract. API wire values come
//! from `o11y-api`. Implementations must not place reusable credentials in an envelope.
//! Buffer replay/read/checkpoint and publication-ledger interfaces are not defined yet.
//! No implementation of durability, recovery, or fencing is provided by this crate.

use bytes::Bytes;
use futures::future::BoxFuture;
use thiserror::Error;
use uuid::Uuid;

pub use o11y_api::objects::{Signal, SinkId, SinkReference, SinkRevision};

/// The admitted and policy-processed OTLP subset for one frozen sink configuration.
/// Rejected records and pre-redaction values must not remain in the buffered payload.
#[derive(Clone, Debug)]
pub struct AcceptedEnvelope {
    /// Envelope format version, independent of the OTLP message's own schema.
    pub format_version: u32,
    /// Stable application operation identity used again when recovering consumer work.
    pub operation_id: Uuid,
    /// A retained immutable processing/schema/destination snapshot. Current authorization
    /// must still follow the explicit suspension/revocation policy.
    pub sink: SinkReference,
    pub signal: Signal,
    /// Authenticated producer identity. This is an identifier, never a bearer credential.
    pub producer_id: String,
    pub accepted_at_unix_nanos: u64,
    /// Bytes of the admitted OTLP Export request after policy processing. Preserve all
    /// remaining OTLP types losslessly, never rejected records or pre-redaction values.
    pub protobuf: Bytes,
}

/// A source position in a stable stream incarnation and routing partition.
///
/// The incarnation survives ordinary restarts and changes when the stream is recreated,
/// even if its name is reused. Shared streams can interleave partitions: positions 1 and 3
/// for sink A never authorize trimming sink B's position 2. Replay/checkpoint/trim must
/// validate their stream, incarnation, partition, and sink ownership independently of ranges.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BufferPosition {
    pub stream: String,
    pub stream_incarnation: Uuid,
    /// Stable routing identity; may select only some messages in a shared stream.
    pub partition: String,
    pub sequence: u64,
}

/// Evidence that a message crossed the buffer's durable acceptance boundary.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DurableReceipt {
    pub operation_id: Uuid,
    pub position: BufferPosition,
}

#[derive(Debug, Error)]
pub enum AppendError {
    #[error("the ingestion buffer has no capacity; retry with backoff")]
    AtCapacity,
    #[error("durable acceptance could not be confirmed: {0}")]
    Unavailable(String),
}

/// A successful append must survive the buffer's documented process/replica failure model.
///
/// Neither a successful append nor an OTLP producer retry implies exactly-once telemetry.
/// Consumers retain source messages until the publication ledger proves recoverability.
pub trait IngestBuffer: Send + Sync {
    fn append(
        &self,
        envelope: AcceptedEnvelope,
    ) -> BoxFuture<'_, Result<DurableReceipt, AppendError>>;
}

/// Draft publication-attempt identity, to be persisted before writing Table data.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublicationIntent {
    pub operation_id: Uuid,
    pub sink: SinkReference,
    /// Inclusive source positions. Implementations reject ranges spanning streams,
    /// incarnations, or partitions; a range does not imply ownership of intervening messages.
    pub first: BufferPosition,
    pub last: BufferPosition,
    /// Ledger worker epoch. The publication path must enforce or reconcile fencing;
    /// increasing this value alone cannot invalidate an in-flight Spiral publication.
    pub fencing_token: u64,
}
