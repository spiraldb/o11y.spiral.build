//! Bounded, conventional at-least-once telemetry storage through public Spiral APIs.
//!
//! A host supplies an authorized target and an immutable sink snapshot. For nonempty writes,
//! success means Catalog publication or durable segment acceptance on a fold-enabled Table. Ambiguous failures
//! may produce duplicate telemetry when the caller retries. The host owns admission and retries.

mod append_schema;
mod expression;
use append_schema::align_append;
pub use append_schema::input_schema;
use tracing::Instrument as _;

mod metrics;
mod metrics_discovery;
pub use metrics_discovery::*;
mod metrics_input;
pub use metrics_input::*;
mod metrics_projection;
mod metrics_query;
mod metrics_timeseries;
pub use metrics::SpiralMetricsWriter;
pub use metrics_projection::{MetricFamily, metrics_schema, project_metrics};
pub use metrics_query::*;
pub use metrics_timeseries::*;

mod resource_columns;
pub use resource_columns::{
    project_logs_for_schema, resource_string_column, validate_log_resource_columns,
};
use resource_columns::{project_resource_columns, validate_promotion_processor};

mod group_commit;
use group_commit::{GroupCommit, SegmentWrite};

mod log_write;
mod project_sink;
mod project_sink_writer;
pub use project_sink::{
    MAX_RESOURCE_COLUMNS, MisconfiguredResourceColumn, PROJECT_SINK_BRANCH, PROJECT_SINK_SIGNALS,
    RESOURCE_COLUMN_PREFIX, ResourceColumnFault, project_sink_logs_tag, project_sink_table,
    resource_column, resource_columns,
};
pub use project_sink_writer::{ProjectSinkWriter, SinkTelemetry};
mod projection;
mod provenance;
mod query;
mod traces;
mod traces_projection;
mod traces_query;
use log_write::log_writes_size;
pub use log_write::{LogWrite, LogWriteSize, MAX_LOG_WRITES, WriteSize, log_write_size};
use projection::project_log_writes;
pub use projection::{
    LOG_TIMESTAMP_COLUMN, TIMESTAMP_COLUMN, log_timestamp, log_timestamp_field, logs_schema,
    project_logs, timestamp_type as log_timestamp_type,
};
pub use query::*;
pub use traces::SpiralTracesWriter;
pub use traces_projection::{project_traces, traces_schema};
pub use traces_query::*;

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use arrow_array::RecordBatch;
use arrow_schema::{Field, SchemaRef};
use o11y_model::{
    InstallationScope, ResourceStringPromotion, Signal, SinkSnapshot, TableId,
    validate_resource_string_promotions,
};
use o11y_telemetry::Logs;
use spiral::api::scandal::objects::ScandalError;
use spiral::{
    BranchHead, Error as SdkError, PartitionColumn, Project, PublishError, SchemaChange,
    SortColumn, Table,
};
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
    /// The destination Table's layout, schema or resource columns differ from what o11y writes.
    /// Retrying cannot help until the Table is fixed.
    #[error("the sink's Table does not match what o11y writes")]
    Mismatched,
}

/// The initial schema and physical layout shared by sink creation and fold qualification.
pub struct SignalLayout {
    pub suffix: &'static str,
    pub schema: SchemaRef,
    /// Each fragment belongs to one UTC day of the timestamp, or the null partition.
    pub partitioning: Vec<PartitionColumn>,
    /// Ascending, most significant column first.
    pub ordering: Vec<SortColumn>,
}

impl SignalLayout {
    pub fn new(signal: &Signal) -> Result<Self, StorageError> {
        let (suffix, schema, keys): (_, _, &[&str]) = match signal {
            Signal::Logs => ("logs", logs_schema(), &[TIMESTAMP_COLUMN]),
            Signal::Metrics => (
                "points",
                metrics_schema(),
                &["metric_name", "series_key", TIMESTAMP_COLUMN],
            ),
            Signal::Traces => ("spans", traces_schema(), &["trace_id", TIMESTAMP_COLUMN]),
            _ => return Err(StorageError::Invalid),
        };
        Ok(Self {
            suffix,
            schema,
            partitioning: vec![PartitionColumn::day(TIMESTAMP_COLUMN)],
            ordering: keys.iter().copied().map(SortColumn::ascending).collect(),
        })
    }

    /// Apply the layout to an empty Table before the caller publishes it to Catalog.
    #[expect(
        clippy::result_large_err,
        reason = "preserve the SDK error for the caller's delegated status mapping"
    )]
    pub async fn write_empty(self, project: &Project) -> Result<Table, SdkError> {
        project
            .write_table(RecordBatch::new_empty(self.schema))
            .await?
            .alter_schema([
                SchemaChange::SetPartitioning {
                    partitioning: self.partitioning,
                },
                SchemaChange::SetOrdering {
                    ordering: self.ordering,
                },
            ])
            .await
    }
}

/// How long a resolved ingest Table and its schema serve writes before they are resolved again,
/// so a schema change or a re-pointed path reaches the writer within this window.
const HELD_TABLE_REUSE: Duration = Duration::from_secs(60);

/// Compatibility name for callers that previously configured logs only.
pub type LogsIngestTable = IngestTable;

/// One main-branch Table with a recorded fold. It holds the Table one sink binding
/// resolved and that Table's schema for [`HELD_TABLE_REUSE`], so a segment write in between
/// costs only the SDK's storage binding and the write itself. Requests that arrive while a
/// segment is being written are written together as the next segment.
pub struct IngestTable {
    id: TableId,
    held: std::sync::Mutex<Option<HeldTable>>,
    segments: Arc<GroupCommit>,
}

/// Everything [`SpiralLogsWriter::resolve`] checks, so a held Table serves only writers whose
/// own binding resolved it.
#[derive(Clone, Eq, PartialEq)]
struct IngestBinding {
    installation: InstallationScope,
    project_id: String,
    branch: String,
    path: String,
}

/// A resolved ingest Table and its schema. An expired or stale entry is resolved again before
/// the next write, keeping the SDK handle while the version is the same, so a failed segment is
/// retried under its writer and number.
struct HeldTable {
    binding: IngestBinding,
    table: Table,
    schema: SchemaRef,
    resolved_at: Instant,
    is_stale: bool,
}

/// Targeted stderr diagnostics avoid feeding trace-intake timings into their own exporter.
fn ingest_diagnostics(table: &TableId) -> bool {
    static TARGET: std::sync::OnceLock<Option<TableId>> = std::sync::OnceLock::new();
    TARGET
        .get_or_init(|| {
            std::env::var("O11Y_INGEST_DIAGNOSTIC_TABLE_ID")
                .ok()
                .and_then(|value| serde_json::from_value(serde_json::Value::String(value)).ok())
        })
        .as_ref()
        .is_some_and(|target| target == table)
}

impl IngestTable {
    pub fn new(id: TableId) -> Self {
        Self {
            id,
            held: Default::default(),
            segments: Arc::new(GroupCommit::new(Box::new(ingest_segment))),
        }
    }

    pub fn matches(&self, id: &TableId, branch: &str) -> bool {
        self.id == *id && branch == "main"
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Option<HeldTable>>, StorageError> {
        self.held.lock().map_err(|_| StorageError::Unavailable)
    }

    /// Resolve a binding, align its batch and await durable grouped segment acceptance. A
    /// Table that lacks `added` gains it first.
    async fn write(
        &self,
        project: &Project,
        binding: IngestBinding,
        added: Option<&Field>,
        batch: RecordBatch,
        size: WriteSize,
        project_batch: impl FnOnce(RecordBatch, &SchemaRef) -> Result<RecordBatch, StorageError>,
    ) -> Result<(), StorageError> {
        let resolved_started = Instant::now();
        let (table, schema) = match self.fresh(&binding, Instant::now())? {
            Some(held) => held,
            None => {
                let (_, table, schema) =
                    resolve_table(project, &binding.branch, &binding.path, &self.id, added).await?;
                let table =
                    self.hold(binding.clone(), table, Arc::clone(&schema), Instant::now())?;
                (table, schema)
            }
        };
        if ingest_diagnostics(&self.id) {
            eprintln!(
                "{{\"event\":\"o11y.ingest.resolve\",\"table_id\":\"{}\",\"resolve_ms\":{}}}",
                self.id.0,
                resolved_started.elapsed().as_millis()
            );
        }
        let written = async {
            let batch = project_batch(batch, &schema)?;
            self.segments
                .write(binding, table, batch, size)
                .instrument(
                    tracing::info_span!(target: "o11y::self_trace", "o11y.logs.sdk_acceptance"),
                )
                .await
        }
        .await;
        if written.is_err() {
            self.mark_stale()?;
        }
        written
    }

    /// The Table and schema held for `binding`, unless stale or resolved too long before `now`.
    fn fresh(
        &self,
        binding: &IngestBinding,
        now: Instant,
    ) -> Result<Option<(Table, SchemaRef)>, StorageError> {
        Ok(self.lock()?.as_ref().and_then(|held| {
            (!held.is_stale
                && held.binding == *binding
                && now.saturating_duration_since(held.resolved_at) < HELD_TABLE_REUSE)
                .then(|| (held.table.clone(), Arc::clone(&held.schema)))
        }))
    }

    /// Hold `table` and `schema` as `binding` resolved them at `now`, keeping the held SDK
    /// handle when it names the same version under the same installation.
    fn hold(
        &self,
        binding: IngestBinding,
        table: Table,
        schema: SchemaRef,
        now: Instant,
    ) -> Result<Table, StorageError> {
        let mut held = self.lock()?;
        let table = match held.take() {
            Some(previous)
                if previous.binding.installation == binding.installation
                    && previous.table.identity() == table.identity() =>
            {
                previous.table
            }
            _ => table,
        };
        *held = Some(HeldTable {
            binding,
            table: table.clone(),
            schema,
            resolved_at: now,
            is_stale: false,
        });
        Ok(table)
    }

    /// Resolve the Table and its schema again before the next write.
    fn mark_stale(&self) -> Result<(), StorageError> {
        if let Some(held) = self.lock()?.as_mut() {
            held.is_stale = true;
        }
        Ok(())
    }
}

/// Host-resolved destination, never a request DTO or authorization grant.
///
/// The trusted host resolves real Project/branch/path ownership with public APIs and current
/// installation credentials. No caller-provided Project ID is trusted beside a Table ID.
/// The writer reopens the branch/path and verifies the stable Table ID on every Catalog
/// publication, and whenever an ingest Table is resolved: at least once a minute and after a
/// failed write.
/// Configure the Project's client with remote ScanDAL and renewable installation credentials;
/// this adapter never initializes an embedded runtime or desktop disk cache.
pub struct SpiralLogsWriter {
    ingest: Option<Arc<IngestTable>>,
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
    pub fn with_ingest_table(mut self, table: Arc<IngestTable>) -> Result<Self, StorageError> {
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
        if let Some(ingest) = &self.ingest {
            return self.ingest_batch(ingest, writes, batch).await;
        }
        let (head, table, target_schema) = resolve_table(
            &self.project,
            &self.branch,
            &self.path,
            &self.table_id,
            Some(&log_timestamp_field()),
        )
        .await?;
        let batch = self.project_resources(writes, batch, &target_schema)?;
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

    /// Store `batch` in a segment of the held ingest Table, resolving the Table and its schema
    /// first when none is held for this writer's binding or the held ones have expired. A failed
    /// write may come from a stale Table or schema, so the next write resolves them again.
    async fn ingest_batch(
        &self,
        ingest: &IngestTable,
        writes: &[LogWrite<'_>],
        batch: RecordBatch,
    ) -> Result<(), StorageError> {
        ingest
            .write(
                &self.project,
                self.ingest_binding(),
                Some(&log_timestamp_field()),
                batch,
                log_writes_size(writes)?,
                |batch, schema| self.project_resources(writes, batch, schema),
            )
            .await
    }

    fn ingest_binding(&self) -> IngestBinding {
        IngestBinding {
            installation: self.installation.clone(),
            project_id: self.project.id().as_str().to_owned(),
            branch: self.branch.clone(),
            path: self.path.clone(),
        }
    }

    fn project_resources(
        &self,
        writes: &[LogWrite<'_>],
        batch: RecordBatch,
        schema: &SchemaRef,
    ) -> Result<RecordBatch, StorageError> {
        project_resource_columns(
            writes.iter().map(|write| write.logs),
            batch,
            schema,
            &self.resource_promotions,
        )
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

/// The branch head, the Table at `path` on it and the Table's input schema, once its stable ID
/// matches `id`. A Table that lacks `added`, such as a log Table created before
/// [`LOG_TIMESTAMP_COLUMN`] existed, gains it first, null in its earlier rows. When writers
/// race to add it, the losers read the winner's. A writer that cannot add it, such as an
/// installation without Catalog write authority, keeps writing without it.
async fn resolve_table(
    project: &Project,
    branch: &str,
    path: &str,
    id: &TableId,
    added: Option<&Field>,
) -> Result<(BranchHead, Table, SchemaRef), StorageError> {
    let resolve = || async {
        let resolved = async {
            let head = project.branch(branch).await.map_err(storage_error)?;
            let table = head.table(path).await.map_err(storage_error)?;
            if table.identity().resource_id != id.0 {
                return Err(StorageError::NotFound);
            }
            Ok((head, table))
        }
        .instrument(tracing::info_span!(target: "o11y::self_trace", "o11y.logs.metadata"))
        .await?;
        let schema = input_schema(&resolved.1)
            .instrument(tracing::info_span!(target: "o11y::self_trace", "o11y.logs.schema"))
            .await
            .map_err(storage_error)?;
        Ok::<_, StorageError>((resolved.0, resolved.1, schema))
    };
    let (head, table, schema) = resolve().await?;
    let Some(added) = added.filter(|field| schema.field_with_name(field.name()).is_err()) else {
        return Ok((head, table, schema));
    };
    let altered = table
        .alter_schema([SchemaChange::AddColumn {
            field: Arc::new(added.clone()),
            after: None,
        }])
        .await;
    let next = match altered {
        Ok(next) => next,
        Err(error) => {
            tracing::warn!(%error, column = added.name(), "could not add a column before writing");
            return Ok((head, table, schema));
        }
    };
    let mut commit = head.commit();
    if commit.update_table(&next).is_err() {
        return Ok((head, table, schema));
    }
    // A failed or ambiguous publication may be another writer's addition winning, so the
    // Table read afterwards decides which schema this write uses.
    if let Err(error) = commit.publish().await {
        tracing::warn!(%error, column = added.name(), "could not publish an added column");
    }
    resolve().await
}

/// Store `batches`, which share one schema, as the next segment of `table`'s ingest writer.
fn ingest_segment(table: Table, batches: Vec<RecordBatch>) -> SegmentWrite {
    Box::pin(async move {
        let schema = batches[0].schema();
        table
            .ingest((schema, batches))
            .await
            .map_err(storage_error)?;
        Ok(())
    })
}
