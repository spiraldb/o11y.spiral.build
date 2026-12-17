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

// App-owned identities for the fixed V1 signal schemas and initial OTLP projections. Change
// deliberately when those definitions change, not on each sink or retry.
pub const LOGS_SCHEMA_V1: Uuid = Uuid::from_u128(0x914b1e43_7696_4dbb_9b65_6137b10f753c);
pub const TRACES_SCHEMA_V1: Uuid = Uuid::from_u128(0x5033820e_b9a8_41f6_a061_4ee5183b1782);
pub const TRACES_PROCESSOR_V1: Uuid = Uuid::from_u128(0x72b875f0_0d89_4340_8f86_8675d8ebc39b);
pub const METRICS_SCHEMA_V1: Uuid = Uuid::from_u128(0xad721eff_bf34_4ae2_9c0b_1d073219a0e9);
pub const METRICS_PROCESSOR_V1: Uuid = Uuid::from_u128(0x9f20d645_588c_4fd7_81f9_d63a7cba2795);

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
