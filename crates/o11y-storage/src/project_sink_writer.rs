//! Writes to a Project sink's signal Tables as the one credential that the writer's Project
//! client carries, such as the sink's ingest-only producer Workload.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use arrow_array::RecordBatch;
use arrow_schema::SchemaRef;
use o11y_model::{
    LOGS_SCHEMA_V1, METRICS_PROCESSOR_V1, METRICS_SCHEMA_V1, ProcessingRevision, Signal,
    TRACES_PROCESSOR_V1, TRACES_SCHEMA_V1, mapped_logs_processor_revision,
};
use o11y_telemetry::{Logs, Metrics, Traces};
use spiral::{Project, Table};
use tracing::Instrument as _;

use crate::append_schema::align_batch;
use crate::metrics_projection::project_metrics_with;
use crate::projection::project_log_writes_with;
use crate::provenance::Provenance;
use crate::resource_columns::project_mapped_columns;
use crate::traces_projection::project_traces_with;
use crate::{
    LogWrite, PROJECT_SINK_BRANCH, SignalLayout, StorageError, input_schema, project_sink_table,
    resource_columns, storage_error,
};

/// How long a resolved Table and its schema serve writes before they are resolved again, so a
/// new resource column reaches the writer within this window.
const HELD_TABLE_REUSE: Duration = Duration::from_secs(60);

/// One request's telemetry for a Project sink.
pub enum SinkTelemetry<'a> {
    Logs(&'a Logs),
    Traces(&'a Traces),
    Metrics(&'a Metrics),
}

impl SinkTelemetry<'_> {
    fn signal(&self) -> Signal {
        match self {
            Self::Logs(_) => Signal::Logs,
            Self::Traces(_) => Signal::Traces,
            Self::Metrics(_) => Signal::Metrics,
        }
    }

    fn slot(&self) -> usize {
        match self {
            Self::Logs(_) => 0,
            Self::Traces(_) => 1,
            Self::Metrics(_) => 2,
        }
    }
}

/// A Project sink's `logs`, `traces` and `metrics` Tables on `main`, written through one
/// [`Project`] client and so with exactly its credential. Each write is one ingest segment
/// that is stored before [`write`](Self::write) returns; the sink's fold Automation appends
/// segments to `main`, so the writer submits no Tasks. Writes to one Table wait for each other.
pub struct ProjectSinkWriter {
    project: Project,
    held: [Mutex<Option<HeldSinkTable>>; 3],
}

/// A resolved signal Table, its input schema and, for logs, its resource-column mappings.
#[derive(Clone)]
struct HeldSinkTable {
    table: Table,
    schema: SchemaRef,
    mappings: Vec<(String, String)>,
    resolved_at: Instant,
}

impl ProjectSinkWriter {
    pub fn new(project: Project) -> Self {
        Self {
            project,
            held: Default::default(),
        }
    }

    /// Project `telemetry` into its signal Table's schema and store it as one ingest segment.
    /// A Table whose columns cannot take the rows, such as misconfigured resource columns, is
    /// [`StorageError::Unavailable`]: its owner can fix it, so the sender should retry. A failed
    /// segment write may have been stored; retrying it may duplicate rows.
    pub async fn write(&self, telemetry: SinkTelemetry<'_>) -> Result<(), StorageError> {
        let held = self.held(&telemetry).await?;
        let batch = self.project_rows(&telemetry, &held)?;
        if batch.num_rows() == 0 {
            return Ok(());
        }
        let written = held
            .table
            .ingest((Arc::clone(&held.schema), vec![batch]))
            .instrument(tracing::info_span!(target: "o11y::self_trace", "o11y.logs.sdk_acceptance"))
            .await;
        if let Err(error) = written {
            *self
                .slot(&telemetry)
                .lock()
                .map_err(|_| StorageError::Unavailable)? = None;
            return Err(storage_error(error));
        }
        Ok(())
    }

    fn slot(&self, telemetry: &SinkTelemetry<'_>) -> &Mutex<Option<HeldSinkTable>> {
        &self.held[telemetry.slot()]
    }

    /// The held Table for `telemetry`'s signal, resolved again when absent or expired. A new
    /// handle replaces the held one only for another Table version, so the ingest writer and
    /// its segment numbers carry over between resolutions.
    async fn held(&self, telemetry: &SinkTelemetry<'_>) -> Result<HeldSinkTable, StorageError> {
        let slot = self.slot(telemetry);
        let now = Instant::now();
        if let Some(held) = slot
            .lock()
            .map_err(|_| StorageError::Unavailable)?
            .as_ref()
            .filter(|held| now.saturating_duration_since(held.resolved_at) < HELD_TABLE_REUSE)
        {
            return Ok(held.clone());
        }
        let signal = telemetry.signal();
        let mut resolved = self.resolve(&signal).await?;
        let mut held = slot.lock().map_err(|_| StorageError::Unavailable)?;
        if let Some(previous) = held.as_ref()
            && previous.table.identity() == resolved.table.identity()
        {
            resolved.table = previous.table.clone();
        }
        *held = Some(resolved.clone());
        Ok(resolved)
    }

    async fn resolve(&self, signal: &Signal) -> Result<HeldSinkTable, StorageError> {
        let (table, schema) = async {
            let head = self
                .project
                .branch(PROJECT_SINK_BRANCH)
                .await
                .map_err(storage_error)?;
            let table = head
                .table(project_sink_table(signal)?)
                .await
                .map_err(storage_error)?;
            let schema = input_schema(&table).await.map_err(storage_error)?;
            Ok::<_, StorageError>((table, schema))
        }
        .instrument(tracing::info_span!(target: "o11y::self_trace", "o11y.logs.metadata"))
        .await?;
        if !SignalLayout::new(signal)?.accepts(&schema) {
            return Err(StorageError::Unavailable);
        }
        let mappings = match signal {
            Signal::Logs => resource_columns(&schema).map_err(|_| StorageError::Unavailable)?,
            _ => Vec::new(),
        };
        Ok(HeldSinkTable {
            table,
            schema,
            mappings,
            resolved_at: Instant::now(),
        })
    }

    fn project_rows(
        &self,
        telemetry: &SinkTelemetry<'_>,
        held: &HeldSinkTable,
    ) -> Result<RecordBatch, StorageError> {
        let project_id = self.project.id().as_str();
        let ingested_at = u64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| StorageError::Unavailable)?
                .as_nanos(),
        )
        .map_err(|_| StorageError::Unavailable)?;
        match telemetry {
            SinkTelemetry::Logs(logs) => {
                let mappings = held
                    .mappings
                    .iter()
                    .map(|(column, key)| (column.as_str(), key.as_str()))
                    .collect::<Vec<_>>();
                let provenance = Provenance::project_sink(
                    project_id,
                    ProcessingRevision {
                        schema: LOGS_SCHEMA_V1,
                        processor: mapped_logs_processor_revision(mappings.iter().copied()),
                    },
                );
                let batch = project_log_writes_with(
                    &[LogWrite {
                        logs,
                        accepted_at_unix_nanos: ingested_at,
                    }],
                    &provenance,
                )?;
                project_mapped_columns([*logs], batch, &held.schema, &mappings)
            }
            SinkTelemetry::Traces(traces) => {
                let provenance = Provenance::project_sink(
                    project_id,
                    ProcessingRevision {
                        schema: TRACES_SCHEMA_V1,
                        processor: TRACES_PROCESSOR_V1,
                    },
                );
                let batch = project_traces_with(traces, &provenance, ingested_at)?;
                align_batch(batch, Arc::clone(&held.schema))
            }
            SinkTelemetry::Metrics(metrics) => {
                let provenance = Provenance::project_sink(
                    project_id,
                    ProcessingRevision {
                        schema: METRICS_SCHEMA_V1,
                        processor: METRICS_PROCESSOR_V1,
                    },
                );
                let batch = project_metrics_with(metrics, &provenance, ingested_at)?;
                align_batch(batch, Arc::clone(&held.schema))
            }
        }
    }
}
