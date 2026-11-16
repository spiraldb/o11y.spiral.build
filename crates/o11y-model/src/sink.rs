use futures::future::BoxFuture;
use uuid::Uuid;

use crate::{
    ClientId, ContractVersion, DomainError, OrgId, Signal, SinkId, SinkReference, TableId,
    WorkloadId,
};

/// One Organization installation of the App. Sinks belong to it, not separate Apps.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallationScope {
    pub organization_id: OrgId,
    pub installation_id: ClientId,
}

/// Immutable schema/processing definition. Revision identities are content-stable and retained.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProcessingRevision {
    pub schema: Uuid,
    pub processor: Uuid,
}

/// A stable customer-owned destination; no daily/per-host/per-series resource rotation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SignalDestination {
    pub signal: Signal,
    pub table_id: TableId,
    pub processing: ProcessingRevision,
}

/// Exportable configuration, never credentials. Table maintenance is a platform policy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SinkSnapshot {
    pub version: ContractVersion,
    pub reference: SinkReference,
    pub installation: InstallationScope,
    pub destinations: Vec<SignalDestination>,
    pub allowed_producer_ids: Vec<WorkloadId>,
}

impl SinkSnapshot {
    /// Reject unknown/duplicate signals or empty routing. Adapters also validate real grants.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.destinations.is_empty()
            || self.destinations.iter().enumerate().any(|(i, d)| {
                matches!(d.signal, Signal::Unknown(_))
                    || self.destinations[..i]
                        .iter()
                        .any(|previous| previous.signal == d.signal)
            })
        {
            return Err(DomainError::Invalid);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SinkLifecycle {
    Active,
    Suspended,
    Deleted,
    Uninstalled,
}

/// Current mutable admission status is separate from retained immutable revisions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CurrentSink {
    pub snapshot: SinkSnapshot,
    pub lifecycle: SinkLifecycle,
}

/// Implementations retain referenced snapshots through backlog, intents and recovery, including
/// deleted sinks. Retention must be atomic with append/intent reference acquisition; a read
/// followed by uncoordinated GC is insufficient. No credentials are returned or exported.
pub trait SinkRepository: Send + Sync {
    fn current(&self, sink: SinkId) -> BoxFuture<'_, Result<CurrentSink, DomainError>>;
    fn retained(
        &self,
        reference: SinkReference,
    ) -> BoxFuture<'_, Result<SinkSnapshot, DomainError>>;
}

/// Accepted identities of the app's two built-in HTTP columns on its logs destination.
/// Replacing or recreating a Derived Column assigns a fresh identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HttpColumnIds {
    pub method: Uuid,
    pub status: Uuid,
}

impl HttpColumnIds {
    /// Require two distinct nonempty column identities.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.method.is_nil() || self.status.is_nil() || self.method == self.status {
            return Err(DomainError::Invalid);
        }
        Ok(())
    }
}
