use uuid::Uuid;

use crate::{AuthorizedQueryContext, ContractVersion, DomainError, TableId, VersionId};

/// Pinned immutable Table version (not a Project Catalog commit) used for direct reads, cursors, caches and enrichment alignment.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceFrontier {
    pub table_id: TableId,
    pub table_version_id: VersionId,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Incompleteness {
    Complete,
    Limited { returned_rows: u64 },
    SourceUnavailable,
    PartialCoverage,
}

/// Common boundary around a signal-specific result. `T` is the typed domain batch supplied
/// by each query implementation, not untyped endpoint JSON. Filters must precede any limit,
/// top-k and aggregation. Values and metadata must describe the same pinned read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QueryResult<T> {
    pub version: ContractVersion,
    pub source: Vec<SourceFrontier>,
    pub visibility: TailVisibility,
    /// Latest observed publication time, informational only. Late events can arrive later;
    /// this is neither an event-time completeness watermark nor an intake frontier.
    pub latest_publication_at_unix_nanos: Option<u64>,
    pub evaluated_at_unix_nanos: u64,
    pub completeness: Incompleteness,
    pub data: T,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TailVisibility {
    Committed,
    /// Reserved for a future buffer result/cursor contract (Task #10). Unsupported in
    /// QueryResult: an accepted buffer record has no committed Table-version provenance.
    Accepted,
}
impl<T> QueryResult<T> {
    /// Authorization of every raw/derived source is required even for cached results. Current
    /// grants must first be refreshed by the adapter; an old context is not a revocation cache.
    pub fn authorize(&self, context: &AuthorizedQueryContext, now: u64) -> Result<(), DomainError> {
        if self.visibility == TailVisibility::Accepted {
            return Err(DomainError::Unsupported);
        }
        if self.source.is_empty() {
            return Err(DomainError::Invalid);
        }
        for source in &self.source {
            context.require_table(&source.table_id, now)?;
        }
        Ok(())
    }
}

/// Additional-Table enrichment binds to the EXACT source snapshot and definition version.
/// Source rows retain identity/cardinality. Aggregate rollups use a different representation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EnrichmentBinding {
    pub version: ContractVersion,
    pub source: SourceFrontier,
    pub enrichment: SourceFrontier,
    pub definition_revision: Uuid,
    pub alignment: Alignment,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Alignment {
    /// Proposed app/adapter proof reference, not a verified public API identifier.
    /// Aligned access remains unsupported until its public API/service pair is qualified.
    pub id: Uuid,
    pub source_rows: u64,
    pub enrichment_rows: u64,
}
impl EnrichmentBinding {
    /// Cardinality alone does not prove alignment: adapter must verify native row identity.
    /// A generic join is not this contract. Missing public support must return Unsupported.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.source.table_id == self.enrichment.table_id
            || self.alignment.source_rows != self.alignment.enrichment_rows
        {
            return Err(DomainError::Invalid);
        }
        Ok(())
    }
}

/// Missing/stale/unavailable cannot be treated as a negative predicate match. A fresh null is
/// a known producer result, distinct from an unfilled column. Maintenance preserves existing
/// values and alignment; it must not rerun expensive producers or rewrite raw columns.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EnrichmentValue<T> {
    Fresh(T),
    FreshNull,
    Missing,
    Stale { observed_definition: Uuid },
    Unavailable,
}
