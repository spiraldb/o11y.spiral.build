//! Durable segment acceptance or synchronous metrics points publication. No metric aggregation, index or deduplication.
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use o11y_model::{InstallationScope, Signal, SinkSnapshot, TableId};
use o11y_telemetry::Metrics;
use spiral::{Project, PublishError};

use crate::{
    IngestBinding, IngestTable, StorageError, WriteSize, align_append, project_metrics,
    storage_error,
};

/// Host-resolved authorized metrics points target. The host supplies current installation credentials
/// and a freshly authenticated sink snapshot; this type does not confer authorization.
pub struct SpiralMetricsWriter {
    ingest: Option<Arc<IngestTable>>,
    project: Project,
    branch: String,
    path: String,
    installation: InstallationScope,
    table_id: TableId,
}
impl SpiralMetricsWriter {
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
            project,
            branch,
            path,
            installation,
            table_id,
        })
    }
    /// Accept durable segments only for the exact main-branch destination with a fold.
    pub fn with_ingest_table(mut self, table: Arc<IngestTable>) -> Result<Self, StorageError> {
        if !table.matches(&self.table_id, &self.branch) {
            return Err(StorageError::Invalid);
        }
        self.ingest = Some(table);
        Ok(self)
    }

    pub fn validate_snapshot(&self, snapshot: &SinkSnapshot) -> Result<(), StorageError> {
        snapshot.validate().map_err(|_| StorageError::Invalid)?;
        let destination = snapshot
            .destinations
            .iter()
            .find(|v| v.signal == Signal::Metrics)
            .ok_or(StorageError::Invalid)?;
        if snapshot.installation != self.installation || destination.table_id != self.table_id {
            return Err(StorageError::NotFound);
        }
        Ok(())
    }
    /// Await durable segment acceptance or Catalog publication before reporting success. The
    /// host bounds concurrency/deadline; an ambiguous response and retry can duplicate metrics points.
    pub async fn publish(
        &self,
        snapshot: &SinkSnapshot,
        metrics: &Metrics,
    ) -> Result<(), StorageError> {
        self.validate_snapshot(snapshot)?;
        let ingested_at = u64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| StorageError::Unavailable)?
                .as_nanos(),
        )
        .map_err(|_| StorageError::Unavailable)?;
        let batch = project_metrics(metrics, snapshot, ingested_at)?;
        if batch.num_rows() == 0 {
            return Ok(());
        }
        if let Some(ingest) = &self.ingest {
            let size = WriteSize {
                raw_bytes: metrics.raw().len(),
                rows: batch.num_rows(),
                projected_bytes: batch.get_array_memory_size(),
            };
            return ingest
                .write(
                    &self.project,
                    IngestBinding {
                        installation: self.installation.clone(),
                        project_id: self.project.id().as_str().to_owned(),
                        branch: self.branch.clone(),
                        path: self.path.clone(),
                    },
                    None,
                    batch,
                    size,
                    |batch, schema| crate::append_schema::align_batch(batch, Arc::clone(schema)),
                )
                .await;
        }
        let head = self
            .project
            .branch(&self.branch)
            .await
            .map_err(storage_error)?;
        let table = head.table(&self.path).await.map_err(storage_error)?;
        if table.identity().resource_id != self.table_id.0 {
            return Err(StorageError::NotFound);
        }
        let batch = align_append(&table, batch).await?;
        let next = table.append(batch).await.map_err(storage_error)?;
        let mut commit = head.commit();
        commit
            .update_table(&next)
            .map_err(|_| StorageError::Unavailable)?;
        commit.publish().await.map_err(|error| match error {
            PublishError::Unknown { .. } => StorageError::Ambiguous,
            PublishError::Failed(error) => storage_error(error),
            _ => StorageError::Unavailable,
        })?;
        Ok(())
    }
}
