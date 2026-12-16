//! Scoped PostgreSQL configuration storage. Persistence is never authorization.
//!
//! Callers must check current delegated user ∩ installation authority for human reads and
//! writes, and resolve Table ownership/grants through the public SDK before writing.
//! All immutable revisions are retained indefinitely; lifecycle changes never delete Tables.
mod codec;
mod directory;
mod ingest;
mod project_sinks;
mod rules;
mod session;

#[cfg(test)]
#[path = "../tests/support/database.rs"]
mod test_database;

pub use directory::PostgresSinkDirectory;
pub use ingest::{IngestOutcome, IngestRequestRecord, TableFold};
pub use project_sinks::{ProjectSinkName, project_sink_name};
pub use rules::{PostgresRuleDirectory, PostgresRuleStore, RuleClaim, RuleStatus};

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::time::Duration;

use deadpool_postgres::Manager;
use futures::future::BoxFuture;
use o11y_model::{
    CurrentSink, DomainError, InstallationScope, ResourceStringPromotion, Signal, SinkId,
    SinkLifecycle, SinkReference, SinkRepository, SinkRevision, SinkSnapshot,
};
use serde::{Deserialize, Serialize};
use session::{Connections, Policy, configure};
use sha2::{Digest, Sha256};
use spiral::ResourceAddress;
use spiral::catalog_types::{ProjectBranchName, ProjectId};
use tokio::time::timeout;
use tokio_postgres::{Client, Row, Transaction};

/// Display name and lifecycle accompanying a retained immutable configuration revision.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NamedSink {
    pub name: String,
    pub logs_binding: Option<TableBinding>,
    pub traces_binding: Option<TableBinding>,
    pub metrics_binding: Option<TableBinding>,
    pub log_resource_columns: Vec<ResourceStringPromotion>,
    pub sink: CurrentSink,
}

impl NamedSink {
    /// Return the operational locator for a signal. The snapshot's expected Table ID and
    /// current platform authorization must still be checked by the host.
    pub fn binding(&self, signal: &Signal) -> Option<&TableBinding> {
        match signal {
            Signal::Logs => self.logs_binding.as_ref(),
            Signal::Traces => self.traces_binding.as_ref(),
            Signal::Metrics => self.metrics_binding.as_ref(),
            _ => None,
        }
    }
}

/// Operational namespace locator. The snapshot's signal Table ID is the separate expected
/// identity; callers must resolve this locator and verify that exact ID with the SDK.
/// This is never an authorization claim or a caller-supplied parent used for permission.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TableBinding {
    pub project_id: String,
    pub branch: String,
    pub path: String,
}
/// Compatibility name for existing logs-only hosts.
pub type LogsBinding = TableBinding;

impl TableBinding {
    pub fn new(
        project_id: impl Into<String>,
        branch: impl Into<String>,
        path: impl Into<String>,
    ) -> Result<Self, DomainError> {
        let binding = Self {
            project_id: project_id.into(),
            branch: branch.into(),
            path: path.into(),
        };
        binding.validate()?;
        Ok(binding)
    }
    pub fn validate(&self) -> Result<(), DomainError> {
        ProjectId::new(&self.project_id).map_err(|_| DomainError::Invalid)?;
        ProjectBranchName::new(&self.branch).map_err(|_| DomainError::Invalid)?;
        let address = self
            .path
            .parse::<ResourceAddress>()
            .map_err(|_| DomainError::Invalid)?;
        if address.reference().is_some() {
            return Err(DomainError::Invalid);
        }
        Ok(())
    }
}

/// Migrated database shared by cheap installation-scoped handles.
/// A single host-owned client serializes operations. A pool checks out one connection
/// per operation and replaces failed connections for later operations.
/// Session statement/lock limits are 20s/5s during migration and 1500ms/500ms for operations.
/// These server limits let queued work recover when a caller drops a blocked query future;
/// they do not replace the host's whole-operation deadline.
#[derive(Clone)]
pub struct PostgresSinkDatabase {
    connections: Connections,
}

/// One installation-scoped store. The host supplies the PostgreSQL transport.
#[derive(Clone)]
pub struct PostgresSinkStore {
    connections: Connections,
    scope: InstallationScope,
}

const MIGRATIONS: &[(i32, &str)] = &[
    // Forward compatibility of the revision discriminator; historical rows are unchanged.
    (1, include_str!("../migrations/001_sinks.sql")),
    (2, include_str!("../migrations/002_installation_lookup.sql")),
    (
        3,
        include_str!("../migrations/003_log_resource_columns_codec.sql"),
    ),
    (4, include_str!("../migrations/004_alert_rules.sql")),
    (5, include_str!("../migrations/005_table_ingest.sql")),
    (6, include_str!("../migrations/006_project_sinks.sql")),
];

fn database_error(error: tokio_postgres::Error) -> DomainError {
    if error.code().is_some_and(|code| code.code() == "23505") {
        DomainError::Conflict
    } else {
        DomainError::Unavailable
    }
}

impl PostgresSinkDatabase {
    /// Run checksum-verified committed migrations under a transaction advisory lock.
    /// A database role must have schema privileges on first installation/upgrade.
    pub async fn open(client: Client) -> Result<Self, DomainError> {
        Self::open_connections(Connections::single(client)).await
    }

    /// Open a bounded pool and run the same startup migrations as [`Self::open`].
    /// Configure the manager for the same database and verified connection recycling.
    /// A two-second checkout limit includes queueing, connection setup, and verification.
    /// Only checkout can replace a connection. Failed operations are returned to the caller.
    pub async fn open_pool(
        manager: Manager,
        max_connections: NonZeroUsize,
    ) -> Result<Self, DomainError> {
        Self::open_connections(Connections::pool(manager, max_connections)?).await
    }

    /// Open a bounded pool after verifying the complete migration ledger without changing it.
    pub async fn open_migrated_pool(
        manager: Manager,
        max_connections: NonZeroUsize,
    ) -> Result<Self, DomainError> {
        let connections = Connections::pool(manager, max_connections)?;
        {
            let client = connections.checkout().await?;
            directory::verify_migrations(&client).await?;
        }
        Ok(Self { connections })
    }

    async fn open_connections(connections: Connections) -> Result<Self, DomainError> {
        let mut client = connections.checkout().await?;
        configure(&client, Policy::Migration).await?;
        let tx = client.transaction().await.map_err(database_error)?;
        tx.batch_execute("SET LOCAL synchronous_commit = on")
            .await
            .map_err(database_error)?;
        tx.batch_execute(
            "SELECT pg_advisory_xact_lock(661146814531);
             CREATE TABLE IF NOT EXISTS o11y_state_migrations (
                 version integer PRIMARY KEY,
                 checksum bytea NOT NULL
             )",
        )
        .await
        .map_err(database_error)?;
        let migrations = MIGRATIONS;
        let rows = tx
            .query(
                "SELECT version, checksum FROM o11y_state_migrations ORDER BY version",
                &[],
            )
            .await
            .map_err(database_error)?;
        for (index, row) in rows.iter().enumerate() {
            let version: i32 = row.get(0);
            if version != index as i32 + 1 {
                return Err(DomainError::Invalid);
            }
            let Some((_, sql)) = migrations.iter().find(|(v, _)| *v == version) else {
                return Err(DomainError::Invalid);
            };
            let checksum: Vec<u8> = row.get(1);
            if checksum != Sha256::digest(sql.as_bytes()).as_slice() {
                return Err(DomainError::Invalid);
            }
        }
        for &(version, sql) in migrations {
            if !rows.iter().any(|r| r.get::<_, i32>(0) == version) {
                tx.batch_execute(sql).await.map_err(database_error)?;
                let checksum = Sha256::digest(sql.as_bytes()).to_vec();
                tx.execute(
                    "INSERT INTO o11y_state_migrations (version, checksum) VALUES ($1, $2)",
                    &[&version, &checksum],
                )
                .await
                .map_err(database_error)?;
            }
        }
        tx.commit().await.map_err(database_error)?;
        configure(&client, Policy::Operation).await?;
        drop(client);
        Ok(Self { connections })
    }

    /// Check access to the PostgreSQL migration ledger without reading rows or applying migrations.
    /// The two-second deadline covers both connection checkout and the query.
    pub async fn check_readiness(&self) -> Result<(), DomainError> {
        timeout(Duration::from_secs(2), async {
            let client = self.connections.checkout().await?;
            client
                .batch_execute("SELECT 1 FROM o11y_state_migrations LIMIT 0")
                .await
                .map_err(|_| DomainError::Unavailable)
        })
        .await
        .map_err(|_| DomainError::Unavailable)?
    }

    /// Select a scope without opening a connection, querying, or rerunning migrations.
    pub fn installation(&self, scope: InstallationScope) -> PostgresSinkStore {
        PostgresSinkStore {
            connections: self.connections.clone(),
            scope,
        }
    }

    /// Trusted global scheduler directory. This handle is not user authorization.
    pub fn rule_directory(&self) -> PostgresRuleDirectory {
        PostgresRuleDirectory::from_shared(self.connections.clone())
    }

    /// Trusted global ingress lookup on the same migrated database, not tenant authority.
    pub fn directory(&self) -> PostgresSinkDirectory {
        PostgresSinkDirectory::from_shared(self.connections.clone())
    }
}

impl PostgresSinkStore {
    /// Cheap rule store sharing this database and actual-parent installation scope.
    /// Persistence never substitutes for current delegated authorization at the host.
    pub fn rules(&self) -> PostgresRuleStore {
        PostgresRuleStore::from_shared(self.connections.clone(), self.scope.clone())
    }

    /// Compatibility wrapper for a host that owns one connection for this scope.
    pub async fn open(client: Client, scope: InstallationScope) -> Result<Self, DomainError> {
        Ok(PostgresSinkDatabase::open(client)
            .await?
            .installation(scope))
    }

    fn require_scope(&self, value: &NamedSink) -> Result<(), DomainError> {
        codec::validate(value)?;
        if value.sink.snapshot.installation != self.scope {
            return Err(DomainError::NotFound);
        }
        Ok(())
    }

    /// Create a globally unique sink at revision 1. Foreign-scope ID collisions are concealed.
    pub async fn create(&self, value: NamedSink) -> Result<(), DomainError> {
        self.require_scope(&value)?;
        if value.sink.snapshot.reference.revision.0.0 != 1 {
            return Err(DomainError::Invalid);
        }
        let mut client = self.connections.checkout().await?;
        let tx = client.transaction().await.map_err(database_error)?;
        tx.batch_execute("SET LOCAL synchronous_commit = on")
            .await
            .map_err(database_error)?;
        self.insert(&tx, &value).await?;
        tx.commit().await.map_err(database_error)
    }

    async fn insert(&self, tx: &Transaction<'_>, value: &NamedSink) -> Result<(), DomainError> {
        let reference = &value.sink.snapshot.reference;
        let revision = reference.revision.0.0 as i64;
        let inserted = tx
            .execute(
                "INSERT INTO o11y_state_sinks (sink_id, organization_id, installation_id, current_revision)
                 VALUES ($1, $2, $3, $4)
                 ON CONFLICT DO NOTHING",
                &[
                    &reference.id.0,
                    &self.scope.organization_id.as_str(),
                    &self.scope.installation_id.as_str(),
                    &revision,
                ],
            )
            .await
            .map_err(database_error)?;
        if inserted == 0 {
            let existing = tx
                .query_opt(
                    "SELECT sink_id
                     FROM o11y_state_sinks
                     WHERE sink_id=$1
                     AND organization_id=$2
                     AND installation_id=$3",
                    &[
                        &reference.id.0,
                        &self.scope.organization_id.as_str(),
                        &self.scope.installation_id.as_str(),
                    ],
                )
                .await
                .map_err(database_error)?;
            return Err(if existing.is_some() {
                DomainError::Conflict
            } else {
                DomainError::NotFound
            });
        }
        append(tx, value).await
    }

    /// Atomically replace configuration/name/lifecycle, retaining the prior revision.
    /// The supplied reference names the expected current revision; this method assigns +1.
    pub async fn replace(&self, mut value: NamedSink) -> Result<NamedSink, DomainError> {
        self.require_scope(&value)?;
        let reference = &value.sink.snapshot.reference;
        let expected = reference.revision.0.0 as i64;
        let next = expected.checked_add(1).ok_or(DomainError::Invalid)?;
        let mut client = self.connections.checkout().await?;
        let tx = client.transaction().await.map_err(database_error)?;
        tx.batch_execute("SET LOCAL synchronous_commit = on")
            .await
            .map_err(database_error)?;
        let row = tx
            .query_opt(
                "SELECT current_revision
                 FROM o11y_state_sinks
                 WHERE sink_id=$1
                 AND organization_id=$2
                 AND installation_id=$3
                 FOR UPDATE",
                &[
                    &reference.id.0,
                    &self.scope.organization_id.as_str(),
                    &self.scope.installation_id.as_str(),
                ],
            )
            .await
            .map_err(database_error)?
            .ok_or(DomainError::NotFound)?;
        if row.get::<_, i64>(0) != expected {
            return Err(DomainError::Conflict);
        }
        value.sink.snapshot.reference.revision = SinkRevision((next as u64).into());
        append(&tx, &value).await?;
        tx.execute(
            "UPDATE o11y_state_sinks SET current_revision=$2 WHERE sink_id=$1",
            &[&value.sink.snapshot.reference.id.0, &next],
        )
        .await
        .map_err(database_error)?;
        tx.commit().await.map_err(database_error)?;
        Ok(value)
    }

    /// Disable with Suspended, or mark deletion/uninstall. No customer data or backlog is erased.
    pub async fn set_lifecycle(
        &self,
        reference: SinkReference,
        lifecycle: SinkLifecycle,
    ) -> Result<NamedSink, DomainError> {
        let mut value = self.named(reference.id.clone()).await?;
        if value.sink.snapshot.reference != reference {
            return Err(DomainError::Conflict);
        }
        value.sink.lifecycle = lifecycle;
        self.replace(value).await
    }

    /// List current configurations in this installation, including inactive sinks.
    pub async fn list(&self) -> Result<Vec<NamedSink>, DomainError> {
        let client = self.connections.checkout().await?;
        let rows = client
            .query(
                "SELECT s.sink_id, r.revision, r.codec_version, r.payload
                 FROM o11y_state_sinks s
                 JOIN o11y_state_sink_revisions r
                 ON r.sink_id=s.sink_id
                 AND r.revision=s.current_revision
                 WHERE s.organization_id=$1
                 AND s.installation_id=$2
                 ORDER BY s.sink_id",
                &[
                    &self.scope.organization_id.as_str(),
                    &self.scope.installation_id.as_str(),
                ],
            )
            .await
            .map_err(database_error)?;
        rows.iter()
            .map(|row| decode_list_row(row, &self.scope))
            .collect()
    }

    /// Read at most 101 scoped rows after an exclusive UUID cursor. The host owns HTTP
    /// cursor encoding and resource authorization; this database page is not an auth filter.
    pub async fn list_page(
        &self,
        after: Option<SinkId>,
        limit: u32,
    ) -> Result<Vec<NamedSink>, DomainError> {
        if !(1..=101).contains(&limit) {
            return Err(DomainError::Invalid);
        }
        let after = after.map(|id| id.0);
        let limit = i64::from(limit);
        let client = self.connections.checkout().await?;
        let rows = client
            .query(
                "SELECT s.sink_id, r.revision, r.codec_version, r.payload
             FROM o11y_state_sinks s
             JOIN o11y_state_sink_revisions r
               ON r.sink_id=s.sink_id AND r.revision=s.current_revision
             WHERE s.organization_id=$1 AND s.installation_id=$2
               AND ($3::uuid IS NULL OR s.sink_id > $3)
             ORDER BY s.sink_id LIMIT $4",
                &[
                    &self.scope.organization_id.as_str(),
                    &self.scope.installation_id.as_str(),
                    &after,
                    &limit,
                ],
            )
            .await
            .map_err(database_error)?;
        rows.iter()
            .map(|row| decode_list_row(row, &self.scope))
            .collect()
    }

    /// Read the current named configuration within this installation.
    pub async fn named(&self, id: SinkId) -> Result<NamedSink, DomainError> {
        let client = self.connections.checkout().await?;
        let row = client
            .query_opt(
                "SELECT r.revision, r.codec_version, r.payload
                 FROM o11y_state_sinks s
                 JOIN o11y_state_sink_revisions r
                 ON r.sink_id=s.sink_id
                 AND r.revision=s.current_revision
                 WHERE s.sink_id=$1
                 AND s.organization_id=$2
                 AND s.installation_id=$3",
                &[
                    &id.0,
                    &self.scope.organization_id.as_str(),
                    &self.scope.installation_id.as_str(),
                ],
            )
            .await
            .map_err(database_error)?
            .ok_or(DomainError::NotFound)?;
        decode_row(&row, &id, &self.scope)
    }

    /// Export every retained revision and current pointers in one consistent database snapshot.
    pub async fn export(&self) -> Result<Vec<u8>, DomainError> {
        let client = self.connections.checkout().await?;
        let rows = client
            .query(
                "SELECT s.sink_id, s.current_revision, r.revision, r.codec_version, r.payload
                 FROM o11y_state_sinks s
                 JOIN o11y_state_sink_revisions r USING(sink_id)
                 WHERE s.organization_id=$1
                 AND s.installation_id=$2
                 ORDER BY s.sink_id, r.revision",
                &[
                    &self.scope.organization_id.as_str(),
                    &self.scope.installation_id.as_str(),
                ],
            )
            .await
            .map_err(database_error)?;
        let mut revisions = Vec::new();
        for row in rows {
            let id = SinkId(row.get(0));
            let revision_row = codec::decode_versioned(&row.get::<_, Vec<u8>>(4), row.get(3))?;
            self.require_scope(&revision_row)?;
            if revision_row.sink.snapshot.reference.id != id
                || revision_row.sink.snapshot.reference.revision.0.0 != row.get::<_, i64>(2) as u64
            {
                return Err(DomainError::Invalid);
            }
            revisions.push(ExportRevision {
                current: row.get::<_, i64>(1) as u64,
                payload: codec::encode(&revision_row)?,
            });
        }
        serde_json::to_vec(&Export {
            version: 1,
            revisions,
        })
        .map_err(|_| DomainError::Invalid)
    }

    /// Import a complete installation export atomically into unused sink IDs. No overwrite.
    pub async fn import(&self, bytes: &[u8]) -> Result<(), DomainError> {
        codec::require_version(bytes)?;
        let export: Export = serde_json::from_slice(bytes).map_err(|_| DomainError::Invalid)?;
        if export.version != 1 {
            return Err(DomainError::Invalid);
        }
        let mut groups = BTreeMap::new();
        for revision in export.revisions {
            let value = codec::decode(&revision.payload)?;
            self.require_scope(&value)?;
            let group = groups
                .entry(value.sink.snapshot.reference.id.0)
                .or_insert_with(|| (revision.current, BTreeMap::new()));
            if group.0 != revision.current
                || group
                    .1
                    .insert(value.sink.snapshot.reference.revision.0.0, value)
                    .is_some()
            {
                return Err(DomainError::Invalid);
            }
        }
        for (current, revisions) in groups.values() {
            if *current == 0
                || revisions.len() as u64 != *current
                || revisions.keys().copied().ne(1..=*current)
            {
                return Err(DomainError::Invalid);
            }
        }
        let mut client = self.connections.checkout().await?;
        let tx = client.transaction().await.map_err(database_error)?;
        tx.batch_execute("SET LOCAL synchronous_commit = on")
            .await
            .map_err(database_error)?;
        for (_, (current, revisions)) in groups {
            let value = revisions.get(&current).ok_or(DomainError::Invalid)?;
            self.insert(&tx, value).await?;
            for (revision, value) in revisions {
                if revision != current {
                    append(&tx, &value).await?;
                }
            }
        }
        tx.commit().await.map_err(database_error)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Export {
    version: u32,
    revisions: Vec<ExportRevision>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportRevision {
    current: u64,
    payload: Vec<u8>,
}

async fn append(tx: &Transaction<'_>, value: &NamedSink) -> Result<(), DomainError> {
    let payload = codec::encode(value)?;
    let reference = &value.sink.snapshot.reference;
    let revision = reference.revision.0.0 as i64;
    tx.execute(
        "INSERT INTO o11y_state_sink_revisions (sink_id, revision, codec_version, payload)
         VALUES ($1, $2, 2, $3)",
        &[&reference.id.0, &revision, &payload],
    )
    .await
    .map_err(database_error)?;
    Ok(())
}
fn decode_list_row(row: &Row, scope: &InstallationScope) -> Result<NamedSink, DomainError> {
    let id = SinkId(row.get(0));
    let value = codec::decode_versioned(&row.get::<_, Vec<u8>>(3), row.get(2))?;
    if value.sink.snapshot.reference.id != id
        || value.sink.snapshot.installation != *scope
        || value.sink.snapshot.reference.revision.0.0 != row.get::<_, i64>(1) as u64
    {
        return Err(DomainError::Invalid);
    }
    Ok(value)
}
fn decode_row(row: &Row, id: &SinkId, scope: &InstallationScope) -> Result<NamedSink, DomainError> {
    let value = codec::decode_versioned(&row.get::<_, Vec<u8>>(2), row.get(1))?;
    if value.sink.snapshot.reference.id != *id
        || value.sink.snapshot.installation != *scope
        || value.sink.snapshot.reference.revision.0.0 != row.get::<_, i64>(0) as u64
    {
        return Err(DomainError::Invalid);
    }
    Ok(value)
}
impl SinkRepository for PostgresSinkStore {
    fn current(&self, sink: SinkId) -> BoxFuture<'_, Result<CurrentSink, DomainError>> {
        Box::pin(async move { Ok(self.named(sink).await?.sink) })
    }
    fn retained(
        &self,
        reference: SinkReference,
    ) -> BoxFuture<'_, Result<SinkSnapshot, DomainError>> {
        Box::pin(async move {
            let revision =
                i64::try_from(reference.revision.0.0).map_err(|_| DomainError::Invalid)?;
            let client = self.connections.checkout().await?;
            let row = client
                .query_opt(
                    "SELECT r.revision, r.codec_version, r.payload
                     FROM o11y_state_sinks s
                     JOIN o11y_state_sink_revisions r USING(sink_id)
                     WHERE s.sink_id=$1
                     AND s.organization_id=$2
                     AND s.installation_id=$3
                     AND r.revision=$4",
                    &[
                        &reference.id.0,
                        &self.scope.organization_id.as_str(),
                        &self.scope.installation_id.as_str(),
                        &revision,
                    ],
                )
                .await
                .map_err(database_error)?
                .ok_or(DomainError::NotFound)?;
            Ok(decode_row(&row, &reference.id, &self.scope)?.sink.snapshot)
        })
    }
}
