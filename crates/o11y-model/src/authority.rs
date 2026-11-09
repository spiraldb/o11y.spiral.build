use futures::future::BoxFuture;
use std::num::NonZeroU64;
use uuid::Uuid;

use crate::{
    DomainError, InstallationScope, SinkReference, SinkSnapshot, TableId, UserId, WorkloadId,
};

/// Non-secret identity for exact producer audience verification. No query conversion exists.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProducerAudience {
    pub installation: InstallationScope,
    pub sink_id: crate::SinkId,
    pub producer_id: WorkloadId,
}

/// Adapter verification must check signature/issuer/exact audience/expiry, current active
/// installation and allowed producer before admission. Raw credentials stay in the adapter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedProducer {
    audience: ProducerAudience,
    expires_at_unix_nanos: u64,
}
impl VerifiedProducer {
    /// Trusted verifier boundary; this constructor does not verify a token itself.
    pub fn from_verified_claims(audience: ProducerAudience, expires_at_unix_nanos: u64) -> Self {
        Self {
            audience,
            expires_at_unix_nanos,
        }
    }
    pub fn audience(&self) -> &ProducerAudience {
        &self.audience
    }
    pub fn expires_at_unix_nanos(&self) -> u64 {
        self.expires_at_unix_nanos
    }
}

/// Current authority for an old frozen destination. Historical permission is never sufficient.
/// Keep this short-lived and recheck immediately before dispatch/recovery. Revocation during
/// external I/O follows platform semantics; this object does not fence an in-flight commit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReplayPermit {
    pub reference: SinkReference,
    pub installation: InstallationScope,
    pub table_id: TableId,
    pub expires_at_unix_nanos: u64,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReplayAuthority {
    Publish(ReplayPermit),
    Paused(ReplayPause),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplayPause {
    Suspended,
    Uninstalled,
    DestinationDenied,
    MissingRetainedRevision,
}

/// Resolves renewable installation authority for the retained destination and CURRENT grants.
/// Producer expiry after acceptance is not replay authority, and does not delete backlog.
pub trait ReplayAuthorizer: Send + Sync {
    fn authorize(
        &self,
        snapshot: SinkSnapshot,
        table: TableId,
    ) -> BoxFuture<'_, Result<ReplayAuthority, DomainError>>;
}

/// Effective delegated identity used for cache/cursor isolation, not an installation credential.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QueryIdentity {
    pub installation: InstallationScope,
    pub user_id: UserId,
    /// Changes when effective permissions/session changes; never a token or token hash.
    pub authority_revision: Uuid,
}

/// Query-only authority. Construction is an auth adapter boundary, requiring the delegated
/// user's authority intersected with the installation. No producer/background-token fallback.
/// Credentials remain in a request-scoped adapter/provider, outside this value and Debug.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthorizedQueryContext {
    identity: QueryIdentity,
    expires_at_unix_nanos: u64,
    resource_tables: Vec<TableId>,
    budget: QueryBudget,
}
impl AuthorizedQueryContext {
    /// Trusted verifier boundary after CURRENT user ∩ installation authorization.
    pub fn from_delegated_verification(
        identity: QueryIdentity,
        expires_at_unix_nanos: u64,
        resource_tables: Vec<TableId>,
        budget: QueryBudget,
    ) -> Result<Self, DomainError> {
        if resource_tables.is_empty() {
            return Err(DomainError::NotFound);
        }
        Ok(Self {
            identity,
            expires_at_unix_nanos,
            resource_tables,
            budget,
        })
    }
    pub fn budget(&self) -> &QueryBudget {
        &self.budget
    }
    pub fn identity(&self) -> &QueryIdentity {
        &self.identity
    }
    /// Recheck on every request, cached result, cursor continuation and enrichment read.
    pub fn require_table(&self, table: &TableId, now_unix_nanos: u64) -> Result<(), DomainError> {
        if now_unix_nanos >= self.budget.deadline_unix_nanos {
            return Err(DomainError::DeadlineExceeded);
        }
        if now_unix_nanos >= self.expires_at_unix_nanos || !self.resource_tables.contains(table) {
            return Err(DomainError::NotFound);
        }
        Ok(())
    }
}

/// Limits enforced during execution, before unbounded result materialization. Cancellation
/// and timeout propagation into SDK transports belong to the query adapter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QueryBudget {
    pub max_result_rows: NonZeroU64,
    pub max_scan_bytes: NonZeroU64,
    pub deadline_unix_nanos: u64,
}
