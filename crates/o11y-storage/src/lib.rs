//! Bounded, conventional at-least-once logs storage through public Spiral APIs.
//!
//! A host supplies an authorized target and an immutable sink snapshot. For nonempty writes,
//! success means Catalog publication or durable segment acceptance on a fold-enabled Table. Ambiguous failures
//! may produce duplicate logs when the caller retries. The host owns admission and retries.

mod append_schema;
mod expression;
use append_schema::align_append;
use tracing::Instrument as _;

mod metrics;
mod metrics_discovery;
pub use metrics_discovery::*;
mod metrics_input;
pub use metrics_input::*;
mod metrics_projection;
mod metrics_query;
pub use metrics::SpiralMetricsWriter;
pub use metrics_projection::{MetricFamily, metrics_schema, project_metrics};
pub use metrics_query::*;

mod resource_columns;
pub use resource_columns::{
    project_logs_for_schema, resource_string_column, validate_log_resource_columns,
};
use resource_columns::{project_resource_columns, validate_promotion_processor};

mod log_write;
mod projection;
mod query;
mod traces;
mod traces_projection;
mod traces_query;
pub use log_write::{LogWrite, LogWriteSize, MAX_LOG_WRITES, log_write_size};
use projection::project_log_writes;
pub use projection::{logs_schema, project_logs};
pub use query::*;
pub use traces::SpiralTracesWriter;
pub use traces_projection::{project_traces, traces_schema};
pub use traces_query::*;

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use o11y_model::{
    InstallationScope, ResourceStringPromotion, Signal, SinkSnapshot, TableId,
    validate_resource_string_promotions,
};
use o11y_telemetry::Logs;
use spiral::api::scandal::objects::ScandalError;
use spiral::{Error as SdkError, Project, PublishError, Table};
use spiral_contract::call::CallError;

/// Opaque failures safe for an intake adapter to map without logging upstream payloads.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum StorageError {
    #[error("invalid or oversized telemetry batch")]
    Invalid,
    #[error("resource not found or not authorized")]
    NotFound,
    #[error("storage temporarily unavailable")]
    Unavailable,
    #[error("publication outcome unknown; retry may duplicate telemetry")]
    Ambiguous,
}

/// One main-branch Table with an operator-configured fold. Keep its SDK writer across
/// requests to the same immutable version under the same installation authority.
pub struct LogsIngestTable {
    id: TableId,
    handle: std::sync::Mutex<Option<(InstallationScope, Table)>>,
}

impl LogsIngestTable {
    pub fn new(id: TableId) -> Self {
        Self {
            id,
            handle: Default::default(),
        }
    }

    pub fn matches(&self, id: &TableId, branch: &str) -> bool {
        self.id == *id && branch == "main"
    }

    fn handle(
        &self,
        installation: &InstallationScope,
        table: Table,
    ) -> Result<Table, StorageError> {
        let mut cached = self.handle.lock().map_err(|_| StorageError::Unavailable)?;
        if let Some((scope, previous)) = cached.as_ref()
            && scope == installation
            && previous.identity() == table.identity()
        {
            return Ok(previous.clone());
        }
        *cached = Some((installation.clone(), table.clone()));
        Ok(table)
    }
}

/// Host-resolved destination, never a request DTO or authorization grant.
///
/// The trusted host resolves real Project/branch/path ownership with public APIs and current
/// installation credentials. No caller-provided Project ID is trusted beside a Table ID.
/// The writer reopens the branch/path and verifies the stable Table ID on every publish.
/// Configure the Project's client with remote ScanDAL and renewable installation credentials;
/// this adapter never initializes an embedded runtime or desktop disk cache.
pub struct SpiralLogsWriter {
    ingest: Option<Arc<LogsIngestTable>>,
    resource_promotions: Vec<ResourceStringPromotion>,
    project: Project,
    branch: String,
    path: String,
    installation: InstallationScope,
    table_id: TableId,
}

impl SpiralLogsWriter {
    pub fn new(
        project: Project,
        branch: String,
        path: String,
        installation: InstallationScope,
        table_id: TableId,
    ) -> Result<Self, StorageError> {
        if branch.is_empty() || path.is_empty() {
            return Err(StorageError::Invalid);
        }
        Ok(Self {
            ingest: None,
            resource_promotions: vec![],
            project,
            branch,
            path,
            installation,
            table_id,
        })
    }

    /// Accept durable segments only for the exact main-branch destination with a fold.
    pub fn with_ingest_table(mut self, table: Arc<LogsIngestTable>) -> Result<Self, StorageError> {
        if !table.matches(&self.table_id, &self.branch) {
            return Err(StorageError::Invalid);
        }
        self.ingest = Some(table);
        Ok(self)
    }

    /// Configure definitions from the same retained immutable sink revision as the snapshot.
    /// This is processing configuration, not authorization or an asynchronous replay guarantee.
    pub fn with_resource_promotions(
        mut self,
        values: Vec<ResourceStringPromotion>,
    ) -> Result<Self, StorageError> {
        validate_resource_string_promotions(&values).map_err(|_| StorageError::Invalid)?;
        self.resource_promotions = values;
        Ok(self)
    }

    /// Validate the authenticated snapshot against the host-resolved target before any I/O.
    /// This does not authenticate a producer or check current platform installation grants.
    pub fn validate_snapshot(&self, snapshot: &SinkSnapshot) -> Result<(), StorageError> {
        snapshot.validate().map_err(|_| StorageError::Invalid)?;
        let destination = snapshot
            .destinations
            .iter()
            .find(|d| d.signal == Signal::Logs)
            .ok_or(StorageError::Invalid)?;
        if snapshot.installation != self.installation || destination.table_id != self.table_id {
            return Err(StorageError::NotFound);
        }
        validate_promotion_processor(snapshot, &self.resource_promotions)?;
        Ok(())
    }

    /// Await durable segment acceptance or Catalog publication within the host's request deadline.
    pub async fn publish(&self, snapshot: &SinkSnapshot, logs: &Logs) -> Result<(), StorageError> {
        let ingested_at = u64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| StorageError::Unavailable)?
                .as_nanos(),
        )
        .map_err(|_| StorageError::Unavailable)?;
        self.publish_batch(
            snapshot,
            &[LogWrite {
                logs,
                accepted_at_unix_nanos: ingested_at,
            }],
        )
        .await
    }

    /// Write a bounded group from one immutable sink snapshot as a single segment or commit.
    /// The host groups requests that were accepted with this snapshot.
    /// Retrying after an unknown publication outcome may duplicate already published rows.
    pub async fn publish_batch(
        &self,
        snapshot: &SinkSnapshot,
        writes: &[LogWrite<'_>],
    ) -> Result<(), StorageError> {
        self.validate_snapshot(snapshot)?;
        let batch = tracing::info_span!(target: "o11y::self_trace", "o11y.logs.batch")
            .in_scope(|| project_log_writes(writes, snapshot))?;
        if batch.num_rows() == 0 {
            return Ok(());
        }
        let head = self
            .project
            .branch(&self.branch)
            .instrument(tracing::info_span!(target: "o11y::self_trace", "o11y.logs.branch"))
            .await
            .map_err(storage_error)?;
        let table = head
            .table(&self.path)
            .instrument(tracing::info_span!(target: "o11y::self_trace", "o11y.logs.table"))
            .await
            .map_err(storage_error)?;
        if table.identity().resource_id != self.table_id.0 {
            return Err(StorageError::NotFound);
        }
        let target_schema = table
            .schema()
            .instrument(tracing::info_span!(target: "o11y::self_trace", "o11y.logs.schema"))
            .await
            .map_err(storage_error)?;
        let batch = tracing::info_span!(target: "o11y::self_trace", "o11y.logs.align_columns")
            .in_scope(|| {
                project_resource_columns(
                    writes.iter().map(|write| write.logs),
                    batch,
                    &target_schema,
                    &self.resource_promotions,
                )
            })?;
        if let Some(ingest) = &self.ingest {
            let table = ingest.handle(&self.installation, table)?;
            table
                .ingest(batch)
                .instrument(
                    tracing::info_span!(target: "o11y::self_trace", "o11y.logs.sdk_acceptance"),
                )
                .await
                .map_err(storage_error)?;
            return Ok(());
        }
        let next = table
            .append(batch)
            .instrument(tracing::info_span!(target: "o11y::self_trace", "o11y.logs.sdk_acceptance"))
            .await
            .map_err(storage_error)?;
        let mut commit = head.commit();
        commit
            .update_table(&next)
            .map_err(|_| StorageError::Unavailable)?;
        commit
            .publish()
            .instrument(
                tracing::info_span!(target: "o11y::self_trace", "o11y.logs.catalog_publish"),
            )
            .await
            .map_err(|error| match error {
                PublishError::Unknown { .. } => StorageError::Ambiguous,
                PublishError::Failed(error) => storage_error(error),
                _ => StorageError::Unavailable,
            })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;

fn call_error<E>(error: &CallError<E>) -> StorageError {
    let status = match error {
        CallError::Service(failure) => Some(failure.status()),
        CallError::UnknownRemote(failure) => Some(failure.status()),
        _ => None,
    };
    if matches!(status, Some(401 | 403 | 404)) {
        StorageError::NotFound
    } else {
        StorageError::Unavailable
    }
}

fn storage_error(error: SdkError) -> StorageError {
    match error {
        SdkError::NotFound(_) => StorageError::NotFound,
        SdkError::Rejected { status, .. } if matches!(status.as_u16(), 401 | 403 | 404) => {
            StorageError::NotFound
        }
        SdkError::Arbor(error) => call_error(&error),
        SdkError::Catalog(error) => call_error(&error),
        SdkError::Project(error) => call_error(&error),
        SdkError::Scandal(
            ScandalError::NotFound { .. }
            | ScandalError::PermissionDenied { .. }
            | ScandalError::Unauthenticated { .. },
        ) => StorageError::NotFound,
        _ => StorageError::Unavailable,
    }
}
