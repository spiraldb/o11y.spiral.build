//! Spiral Action requests that propose sink Tables' fold and maintenance Automations, and the
//! folds approved requests reported. Persistence is not authorization: the host checks the
//! delegated user's sink authority before reading or recording, and records only outputs that
//! Spiral returned for a request this store holds.
use o11y_model::{DomainError, SinkId, TableId};
use tokio_postgres::Row;
use uuid::Uuid;

use crate::{PostgresSinkDirectory, PostgresSinkStore, database_error};

/// A proposed Action request for some of one sink's Tables.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IngestRequestRecord {
    pub request_id: Uuid,
    pub sink_id: SinkId,
    /// The key the request was proposed under; re-proposing with it returns the same request.
    pub idempotency_key: String,
    /// The proposed Tables, sorted.
    pub table_ids: Vec<TableId>,
    pub created_at_ms: i64,
    /// `None` while the request has no terminal outcome.
    pub outcome: Option<IngestOutcome>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IngestOutcome {
    Completed,
    Rejected,
}

/// A Table's fold and maintenance Automations, as an approved request reported them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TableFold {
    pub table_id: TableId,
    pub request_id: Uuid,
    pub fold_trigger_id: Uuid,
    pub maintenance_trigger_id: Uuid,
    pub recorded_at_ms: i64,
}

const REQUEST_COLUMNS: &str =
    "r.request_id, r.sink_id, r.idempotency_key, r.table_ids, r.created_at_ms, r.outcome";

fn request_row(row: &Row) -> Result<IngestRequestRecord, DomainError> {
    let outcome = match row.get::<_, Option<String>>(5).as_deref() {
        None => None,
        Some("completed") => Some(IngestOutcome::Completed),
        Some("rejected") => Some(IngestOutcome::Rejected),
        Some(_) => return Err(DomainError::Invalid),
    };
    Ok(IngestRequestRecord {
        request_id: row.get(0),
        sink_id: SinkId(row.get(1)),
        idempotency_key: row.get(2),
        table_ids: row
            .get::<_, Vec<Uuid>>(3)
            .into_iter()
            .map(TableId)
            .collect(),
        created_at_ms: row.get(4),
        outcome,
    })
}

fn sorted_ids(tables: &[TableId]) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = tables.iter().map(|table| table.0).collect();
    ids.sort();
    ids.dedup();
    ids
}

impl PostgresSinkStore {
    /// Record a proposed request for a sink in this installation. Recording the same request
    /// again is a no-op; the same request ID for another sink or key conflicts.
    pub async fn record_ingest_request(
        &self,
        record: &IngestRequestRecord,
    ) -> Result<(), DomainError> {
        let tables = sorted_ids(&record.table_ids);
        if tables.is_empty() || record.outcome.is_some() || record.created_at_ms < 0 {
            return Err(DomainError::Invalid);
        }
        let client = self.connections.checkout().await?;
        let inserted = client
            .execute(
                "INSERT INTO o11y_state_ingest_requests
                     (request_id, sink_id, idempotency_key, table_ids, created_at_ms)
                 SELECT $1, s.sink_id, $3, $4, $5
                 FROM o11y_state_sinks s
                 WHERE s.sink_id=$2 AND s.organization_id=$6 AND s.installation_id=$7
                 ON CONFLICT (request_id) DO NOTHING",
                &[
                    &record.request_id,
                    &record.sink_id.0,
                    &record.idempotency_key,
                    &tables,
                    &record.created_at_ms,
                    &self.scope.organization_id.as_str(),
                    &self.scope.installation_id.as_str(),
                ],
            )
            .await
            .map_err(database_error)?;
        // A single-connection store serves one operation at a time.
        drop(client);
        if inserted == 1 {
            return Ok(());
        }
        match self.ingest_request(record.request_id).await {
            Ok(existing)
                if existing.sink_id == record.sink_id
                    && existing.idempotency_key == record.idempotency_key
                    && sorted_ids(&existing.table_ids) == tables =>
            {
                Ok(())
            }
            Ok(_) => Err(DomainError::Conflict),
            Err(error) => Err(error),
        }
    }

    /// Read one request of a sink in this installation.
    pub async fn ingest_request(
        &self,
        request_id: Uuid,
    ) -> Result<IngestRequestRecord, DomainError> {
        let client = self.connections.checkout().await?;
        let row = client
            .query_opt(
                &format!(
                    "SELECT {REQUEST_COLUMNS}
                     FROM o11y_state_ingest_requests r
                     JOIN o11y_state_sinks s USING (sink_id)
                     WHERE r.request_id=$1 AND s.organization_id=$2 AND s.installation_id=$3"
                ),
                &[
                    &request_id,
                    &self.scope.organization_id.as_str(),
                    &self.scope.installation_id.as_str(),
                ],
            )
            .await
            .map_err(database_error)?
            .ok_or(DomainError::NotFound)?;
        request_row(&row)
    }

    /// The sink's most recently proposed request, if any.
    pub async fn latest_ingest_request(
        &self,
        sink: &SinkId,
    ) -> Result<Option<IngestRequestRecord>, DomainError> {
        let client = self.connections.checkout().await?;
        let row = client
            .query_opt(
                &format!(
                    "SELECT {REQUEST_COLUMNS}
                     FROM o11y_state_ingest_requests r
                     JOIN o11y_state_sinks s USING (sink_id)
                     WHERE r.sink_id=$1 AND s.organization_id=$2 AND s.installation_id=$3
                     ORDER BY r.created_at_ms DESC, r.request_id
                     LIMIT 1"
                ),
                &[
                    &sink.0,
                    &self.scope.organization_id.as_str(),
                    &self.scope.installation_id.as_str(),
                ],
            )
            .await
            .map_err(database_error)?;
        row.as_ref().map(request_row).transpose()
    }

    /// How many requests for exactly these Tables of the sink were rejected.
    pub async fn rejected_ingest_requests(
        &self,
        sink: &SinkId,
        tables: &[TableId],
    ) -> Result<u64, DomainError> {
        let client = self.connections.checkout().await?;
        let row = client
            .query_one(
                "SELECT count(*)
                 FROM o11y_state_ingest_requests r
                 JOIN o11y_state_sinks s USING (sink_id)
                 WHERE r.sink_id=$1 AND s.organization_id=$2 AND s.installation_id=$3
                 AND r.outcome='rejected' AND r.table_ids=$4",
                &[
                    &sink.0,
                    &self.scope.organization_id.as_str(),
                    &self.scope.installation_id.as_str(),
                    &sorted_ids(tables),
                ],
            )
            .await
            .map_err(database_error)?;
        Ok(row.get::<_, i64>(0) as u64)
    }

    /// Mark a request without a terminal outcome as rejected.
    pub async fn reject_ingest_request(&self, request_id: Uuid) -> Result<(), DomainError> {
        let client = self.connections.checkout().await?;
        client
            .execute(
                "UPDATE o11y_state_ingest_requests r SET outcome='rejected'
                 FROM o11y_state_sinks s
                 WHERE r.sink_id=s.sink_id AND r.request_id=$1 AND r.outcome IS NULL
                 AND s.organization_id=$2 AND s.installation_id=$3",
                &[
                    &request_id,
                    &self.scope.organization_id.as_str(),
                    &self.scope.installation_id.as_str(),
                ],
            )
            .await
            .map_err(database_error)?;
        Ok(())
    }

    /// Mark a request completed and record the folds it reported, atomically. Each fold must
    /// name a Table the request proposed. A Table's existing fold takes the newer trigger IDs,
    /// since approving a Table again reports the Automations Spiral now holds for it.
    pub async fn complete_ingest_request(
        &self,
        request_id: Uuid,
        folds: &[TableFold],
    ) -> Result<(), DomainError> {
        let request = self.ingest_request(request_id).await?;
        let proposed = sorted_ids(&request.table_ids);
        if folds
            .iter()
            .any(|fold| fold.request_id != request_id || !proposed.contains(&fold.table_id.0))
        {
            return Err(DomainError::Invalid);
        }
        let mut client = self.connections.checkout().await?;
        let tx = client.transaction().await.map_err(database_error)?;
        tx.batch_execute("SET LOCAL synchronous_commit = on")
            .await
            .map_err(database_error)?;
        tx.execute(
            "UPDATE o11y_state_ingest_requests SET outcome='completed' WHERE request_id=$1",
            &[&request_id],
        )
        .await
        .map_err(database_error)?;
        for fold in folds {
            tx.execute(
                "INSERT INTO o11y_state_table_folds
                     (table_id, sink_id, request_id, fold_trigger_id, maintenance_trigger_id, recorded_at_ms)
                 VALUES ($1, $2, $3, $4, $5, $6)
                 ON CONFLICT (table_id) DO UPDATE SET
                     request_id=EXCLUDED.request_id,
                     fold_trigger_id=EXCLUDED.fold_trigger_id,
                     maintenance_trigger_id=EXCLUDED.maintenance_trigger_id,
                     recorded_at_ms=EXCLUDED.recorded_at_ms
                 WHERE o11y_state_table_folds.sink_id=EXCLUDED.sink_id
                 AND o11y_state_table_folds.request_id<>EXCLUDED.request_id",
                &[
                    &fold.table_id.0,
                    &request.sink_id.0,
                    &request_id,
                    &fold.fold_trigger_id,
                    &fold.maintenance_trigger_id,
                    &fold.recorded_at_ms,
                ],
            )
            .await
            .map_err(database_error)?;
        }
        tx.commit().await.map_err(database_error)
    }

    /// The recorded folds of a sink's Tables.
    pub async fn table_folds(&self, sink: &SinkId) -> Result<Vec<TableFold>, DomainError> {
        let client = self.connections.checkout().await?;
        let rows = client
            .query(
                "SELECT f.table_id, f.request_id, f.fold_trigger_id, f.maintenance_trigger_id,
                        f.recorded_at_ms
                 FROM o11y_state_table_folds f
                 JOIN o11y_state_sinks s USING (sink_id)
                 WHERE f.sink_id=$1 AND s.organization_id=$2 AND s.installation_id=$3
                 ORDER BY f.table_id",
                &[
                    &sink.0,
                    &self.scope.organization_id.as_str(),
                    &self.scope.installation_id.as_str(),
                ],
            )
            .await
            .map_err(database_error)?;
        Ok(rows
            .iter()
            .map(|row| TableFold {
                table_id: TableId(row.get(0)),
                request_id: row.get(1),
                fold_trigger_id: row.get(2),
                maintenance_trigger_id: row.get(3),
                recorded_at_ms: row.get(4),
            })
            .collect())
    }
}

impl PostgresSinkDirectory {
    /// Whether a fold is recorded for the Table. Trusted intake routing, not authorization.
    pub async fn has_table_fold(&self, table: &TableId) -> Result<bool, DomainError> {
        let client = self.connections.checkout().await?;
        let row = client
            .query_opt(
                "SELECT 1 FROM o11y_state_table_folds WHERE table_id=$1",
                &[&table.0],
            )
            .await
            .map_err(database_error)?;
        Ok(row.is_some())
    }
}
