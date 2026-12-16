//! Version 1 internal domain contracts for installed observability.
//!
//! These interfaces are not HTTP DTOs and provide no persistence, token verification or
//! Spiral publication implementation. See `docs/domain-contracts.md` for adapter obligations.
//! Credentials must remain in adapter-owned providers, never these persisted values.

mod authority;
mod buffer;
mod project_sink;
mod promotions;
mod publication;
mod query;
mod sink;

pub use authority::*;
pub use buffer::*;
pub use o11y_api::objects::{Signal, SinkId, SinkReference, SinkRevision};
pub use project_sink::*;
pub use promotions::*;
pub use publication::*;
pub use query::*;
pub use sink::*;
pub use spiral::api::catalog::objects::VersionId;
pub use spiral::api::tables::objects::TableId;
pub use spiral::catalog_types::ProjectCommitId;
pub use spiral::ids::{ClientId, OrgId, UserId, WorkloadId};

/// The persisted internal format. Unknown versions fail closed rather than reinterpret bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContractVersion {
    V1,
}

/// An adapter failure with no credential-bearing upstream error text.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum DomainError {
    #[error("resource not found or not authorized")]
    NotFound,
    #[error("adapter temporarily unavailable")]
    Unavailable,
    #[error("concurrent state changed; reload before retry")]
    Conflict,
    #[error("persisted or supplied invariant is invalid")]
    Invalid,
    #[error("public API capability has not been qualified")]
    Unsupported,
    #[error("query execution deadline exceeded")]
    DeadlineExceeded,
}

#[cfg(test)]
mod tests;
