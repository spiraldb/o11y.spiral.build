use futures::future::BoxFuture;
use spiral::{FrozenCommit, SavedCommit};
use std::fmt::{self, Debug, Formatter};
use std::sync::Arc;
use uuid::Uuid;

use crate::{
    BufferScope, ContractVersion, DomainError, ProjectCommitId, SinkReference, SourceSelection,
    TableId,
};

/// Durable operation/output identity, frozen before any external write. Source selections
/// may have gaps but all messages must use this exact sink revision and signal destination.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublicationIntent {
    pub version: ContractVersion,
    pub operation_id: Uuid,
    pub sink: SinkReference,
    pub source: SourceSelection,
    pub output: OutputIdentity,
}
impl PublicationIntent {
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.source.scope().sink != self.sink.id {
            return Err(DomainError::Invalid);
        }
        Ok(())
    }
}

/// An adapter must prove how these identities can be found through public APIs after a crash.
/// A UUID supplied by this crate does not imply the server supports idempotency or lookup.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutputIdentity {
    pub table_id: TableId,
    pub output_id: Uuid,
}

/// Publicly recoverable prepared output identifier. Never serialized bearer credentials or
/// signed URLs. The adapter owns any renewable authority used to recover this object.
#[derive(Clone, Eq, PartialEq)]
pub struct PreparedOutput {
    identity: OutputIdentity,
    catalog_operation_id: Uuid,
    saved_commit: Arc<SavedCommit>,
}
impl PreparedOutput {
    /// Save exactly the frozen SDK operation; the adapter must verify its staged destinations
    /// match the intent before persisting. Never reconstruct the request from output UUIDs.
    pub fn from_frozen(identity: OutputIdentity, commit: &FrozenCommit) -> Self {
        Self {
            identity,
            catalog_operation_id: commit.operation_id(),
            saved_commit: Arc::new(commit.save()),
        }
    }
    pub fn identity(&self) -> &OutputIdentity {
        &self.identity
    }
    pub fn catalog_operation_id(&self) -> Uuid {
        self.catalog_operation_id
    }
    pub fn saved_commit(&self) -> &SavedCommit {
        &self.saved_commit
    }
}
impl Debug for PreparedOutput {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedOutput")
            .field("identity", &self.identity)
            .field("catalog_operation_id", &self.catalog_operation_id)
            .finish_non_exhaustive()
    }
}

/// Evidence verified against the exact output through a qualified public read/recovery API.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommitEvidence {
    pub identity: OutputIdentity,
    pub catalog_commit_id: ProjectCommitId,
}

/// Explicit uncertainty. Neither timeout nor a newer PostgreSQL lease epoch proves absence.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PublicationState {
    IntentRecorded,
    Prepared(PreparedOutput),
    /// Persist before dispatch, so crash before/after sending has the same safe recovery path.
    InFlight(PreparedOutput),
    Ambiguous(PreparedOutput),
    /// This lane remains paused until the public API recovery prerequisite is qualified.
    RecoveryBlocked {
        prepared: PreparedOutput,
        platform_issue: String,
    },
    Committed(CommitEvidence),
}

/// CAS revision is a ledger concurrency control, NOT a fence against in-flight Spiral writes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublicationRecord {
    pub intent: PublicationIntent,
    pub revision: u64,
    pub state: PublicationState,
}

/// Recovery is separate from dispatch. `SafeToRetry` means re-publish the EXACT same
/// SavedCommit (public FrozenCommit::recover returned None), never create a new operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RecoveryOutcome {
    Committed(CommitEvidence),
    SafeToRetry(PreparedOutput),
    StillAmbiguous,
    Unsupported { platform_issue: String },
}

impl PublicationRecord {
    pub fn new(intent: PublicationIntent) -> Result<Self, DomainError> {
        intent.validate()?;
        Ok(Self {
            intent,
            revision: 0,
            state: PublicationState::IntentRecorded,
        })
    }

    /// Pure transition validation; persistence is required before acting on the result.
    pub fn transition(&self, next: PublicationState) -> Result<Self, DomainError> {
        use PublicationState::*;
        let valid = match (&self.state, &next) {
            (IntentRecorded, Prepared(p)) => p.identity == self.intent.output,
            (Prepared(p), InFlight(q)) | (InFlight(p), Ambiguous(q)) => p == q,
            (InFlight(_), Committed(e))
            | (Ambiguous(_), Committed(e))
            | (RecoveryBlocked { .. }, Committed(e)) => e.identity == self.intent.output,
            (
                InFlight(p) | Ambiguous(p),
                RecoveryBlocked {
                    prepared,
                    platform_issue,
                },
            ) => p == prepared && !platform_issue.is_empty(),
            _ => false,
        };
        if !valid {
            return Err(DomainError::Invalid);
        }
        Ok(Self {
            intent: self.intent.clone(),
            revision: self.revision.checked_add(1).ok_or(DomainError::Invalid)?,
            state: next,
        })
    }

    /// Only recovery can return an attempted operation to Prepared; ordinary transitions
    /// cannot erase uncertainty. The adapter is responsible for the public API proof.
    pub fn recover(&self, outcome: RecoveryOutcome) -> Result<Self, DomainError> {
        use PublicationState::*;
        let prepared = match &self.state {
            InFlight(p) | Ambiguous(p) | RecoveryBlocked { prepared: p, .. } => p,
            _ => return Err(DomainError::Invalid),
        };
        let next = match outcome {
            RecoveryOutcome::Committed(e) if e.identity == self.intent.output => Committed(e),
            RecoveryOutcome::SafeToRetry(p) if &p == prepared => Prepared(p),
            RecoveryOutcome::StillAmbiguous => Ambiguous(prepared.clone()),
            RecoveryOutcome::Unsupported { platform_issue } if !platform_issue.is_empty() => {
                RecoveryBlocked {
                    prepared: prepared.clone(),
                    platform_issue,
                }
            }
            _ => return Err(DomainError::Invalid),
        };
        Ok(Self {
            intent: self.intent.clone(),
            revision: self.revision.checked_add(1).ok_or(DomainError::Invalid)?,
            state: next,
        })
    }
}

/// Durable ledger checkpoint over EXACT messages. This value is only a reference to evidence:
/// buffer adapters must re-read the committed store record before trimming (not trust a caller).
/// Checkpoint creation and committed ledger persistence are one atomic store transaction.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Checkpoint {
    operation_id: Uuid,
    source: SourceSelection,
    evidence: CommitEvidence,
}
impl Checkpoint {
    /// Called by store adapters only after durable commit; trim must independently verify it.
    pub fn from_committed(record: &PublicationRecord) -> Result<Self, DomainError> {
        record.intent.validate()?;
        match &record.state {
            PublicationState::Committed(e) if e.identity == record.intent.output => Ok(Self {
                operation_id: record.intent.operation_id,
                source: record.intent.source.clone(),
                evidence: e.clone(),
            }),
            _ => Err(DomainError::Invalid),
        }
    }
    pub fn operation_id(&self) -> Uuid {
        self.operation_id
    }
    pub fn source(&self) -> &SourceSelection {
        &self.source
    }
    pub fn evidence(&self) -> &CommitEvidence {
        &self.evidence
    }
}

/// Implementations provide durable CAS and unique operation + exclusive source-message claims.
/// Recreating an operation with different intent is a conflict, never an overwrite. A source
/// message cannot enter two operations. Checkpoints cannot skip earlier owned uncommitted data.
/// Prepared receipts are persisted before dispatch; InFlight is persisted before starting I/O.
/// A stale lease cannot dispatch/retry; takeover MUST recover all old InFlight outcomes first.
/// Lease epochs protect ledger updates only, not Spiral I/O. No implementation is supplied here.
pub trait PublicationStore: Send + Sync {
    fn create(
        &self,
        intent: PublicationIntent,
    ) -> BoxFuture<'_, Result<PublicationRecord, DomainError>>;
    fn load(&self, operation_id: Uuid) -> BoxFuture<'_, Result<PublicationRecord, DomainError>>;
    /// Must validate transition, expected revision, current worker lease and output identity.
    /// Committed transition atomically persists its checkpoint as part of this transaction.
    fn compare_and_set(
        &self,
        lease: WorkerLease,
        expected: PublicationRecord,
        next: PublicationRecord,
    ) -> BoxFuture<'_, Result<PublicationRecord, DomainError>>;
    fn checkpoint(
        &self,
        operation_id: Uuid,
    ) -> BoxFuture<'_, Result<Option<Checkpoint>, DomainError>>;
}

/// Store-issued lease identity. Validate owner/epoch/expiry transactionally during ledger CAS.
/// This never travels to Spiral as a fencing promise.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkerLease {
    pub scope: BufferScope,
    pub owner_id: Uuid,
    pub epoch: u64,
}
