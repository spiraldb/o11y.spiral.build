use bytes::Bytes;
use futures::future::BoxFuture;
use std::num::NonZeroUsize;
use uuid::Uuid;

use crate::{
    Checkpoint, ContractVersion, DomainError, Signal, SinkId, SinkReference, SinkSnapshot,
    WorkloadId,
};

/// Routing ownership includes incarnation AND sink. Recreated streams cannot reuse cursors.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BufferScope {
    pub stream: String,
    pub incarnation: Uuid,
    pub partition: String,
    pub sink: SinkId,
}

/// A nonzero source position in a single ownership scope.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BufferPosition {
    scope: BufferScope,
    sequence: u64,
}
impl BufferPosition {
    pub fn new(scope: BufferScope, sequence: u64) -> Result<Self, DomainError> {
        if scope.stream.is_empty() || scope.partition.is_empty() || sequence == 0 {
            return Err(DomainError::Invalid);
        }
        Ok(Self { scope, sequence })
    }
    pub fn scope(&self) -> &BufferScope {
        &self.scope
    }
    pub fn sequence(&self) -> u64 {
        self.sequence
    }
}

/// Exact owned messages, ordered strictly. Gaps do not authorize deleting interleaved messages.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceSelection {
    positions: Vec<BufferPosition>,
}
impl SourceSelection {
    pub fn new(positions: Vec<BufferPosition>) -> Result<Self, DomainError> {
        let Some(first) = positions.first() else {
            return Err(DomainError::Invalid);
        };
        if positions.iter().any(|p| p.scope != first.scope)
            || positions
                .windows(2)
                .any(|pair| pair[0].sequence >= pair[1].sequence)
        {
            return Err(DomainError::Invalid);
        }
        Ok(Self { positions })
    }
    pub fn positions(&self) -> &[BufferPosition] {
        &self.positions
    }
    pub fn scope(&self) -> &BufferScope {
        &self.positions[0].scope
    }
}

/// Admitted, policy-processed OTLP subset. Rejected/pre-redaction values must be removed.
/// No Debug implementation: telemetry can contain customer secrets even without credentials.
#[derive(Clone)]
pub struct AcceptedEnvelope {
    pub version: ContractVersion,
    pub operation_id: Uuid,
    pub sink: SinkReference,
    pub signal: Signal,
    /// Authenticated identity, never a token. Producer retries may create distinct operations.
    pub producer_id: WorkloadId,
    pub accepted_at_unix_nanos: u64,
    /// Lossless admitted OTLP Export request, not a JSON normalization.
    pub protobuf: Bytes,
}

impl AcceptedEnvelope {
    /// Validate the retained admission snapshot. Current replay grants are checked separately.
    pub fn validate(&self, snapshot: &SinkSnapshot) -> Result<(), DomainError> {
        snapshot.validate()?;
        if self.sink != snapshot.reference
            || !snapshot
                .destinations
                .iter()
                .any(|d| d.signal == self.signal)
            || !snapshot.allowed_producer_ids.contains(&self.producer_id)
        {
            return Err(DomainError::Invalid);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DurableReceipt {
    pub operation_id: Uuid,
    pub position: BufferPosition,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum AppendError {
    #[error("buffer capacity exhausted; retry with backoff")]
    AtCapacity,
    #[error("durable acceptance cannot be confirmed")]
    Unavailable,
    #[error("invalid admission envelope or scope")]
    Invalid,
}

/// Reads are bounded and sink-scoped. `after` is exclusive; None begins retained replay.
#[derive(Clone, Debug)]
pub struct ReplayRequest {
    pub scope: BufferScope,
    pub after: Option<BufferPosition>,
    pub max_messages: NonZeroUsize,
    pub max_payload_bytes: NonZeroUsize,
}
impl ReplayRequest {
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.after.as_ref().is_some_and(|p| p.scope != self.scope) {
            return Err(DomainError::Invalid);
        }
        Ok(())
    }
}
#[derive(Clone)]
pub struct BufferedEnvelope {
    pub receipt: DurableReceipt,
    pub envelope: AcceptedEnvelope,
}

impl BufferedEnvelope {
    pub fn validate(
        &self,
        scope: &BufferScope,
        snapshot: &SinkSnapshot,
    ) -> Result<(), DomainError> {
        self.envelope.validate(snapshot)?;
        if self.receipt.position.scope() != scope
            || scope.sink != self.envelope.sink.id
            || self.receipt.operation_id != self.envelope.operation_id
        {
            return Err(DomainError::Invalid);
        }
        Ok(())
    }
}

/// Append success is the adapter's qualified durable boundary, not merely a PubAck. Reads
/// must validate ownership, envelope operation/revision and increasing positions. Replay never
/// reruns admission policy. Trim accepts only committed ledger proof and deletes exact messages;
/// global purge-through-sequence is invalid on interleaved subjects. Unknown versions stop replay.
pub trait IngestBuffer: Send + Sync {
    fn append(
        &self,
        envelope: AcceptedEnvelope,
    ) -> BoxFuture<'_, Result<DurableReceipt, AppendError>>;
    fn replay(
        &self,
        request: ReplayRequest,
    ) -> BoxFuture<'_, Result<Vec<BufferedEnvelope>, DomainError>>;
    fn trim(&self, checkpoint: Checkpoint) -> BoxFuture<'_, Result<(), DomainError>>;
}
