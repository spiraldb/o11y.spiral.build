use futures::future::BoxFuture;
use o11y_model::{
    ClientId, CurrentSink, DomainError, InstallationScope, OrgId, SinkId, SinkReference,
    SinkRepository, SinkSnapshot,
};
use sha2::{Digest, Sha256};
use tokio_postgres::{Client, Row};

use crate::session::{Connections, Policy, configure};
use crate::{MIGRATIONS, NamedSink, database_error, decode_row};

/// Read-only, app-wide directory for trusted producer ingress and internal replay routing.
///
/// This directory is NOT authorization. A producer authenticator must independently verify
/// the signed credential's installation, Organization, exact audience, allowed producer and
/// current installation admission. Browser reads require delegated user ∩ installation checks
/// and the scoped store; never expose this directory as an anonymous API.
///
/// Can share the migrated database's connections, or use a separate SELECT-only connection.
/// No configuration writes, exports, tenant creation or migrations are available here.
#[derive(Clone)]
pub struct PostgresSinkDirectory {
    pub(crate) connections: Connections,
}

impl PostgresSinkDirectory {
    /// Check the exact committed migration versions/checksums without applying migrations.
    /// Applies the ordinary 1500ms statement/500ms lock session limits before reading.
    /// Missing/unreadable schema returns Unavailable; an incomplete, changed or future
    /// migration ledger returns Invalid. An installation-scoped store must migrate first.
    pub async fn open(client: Client) -> Result<Self, DomainError> {
        configure(&client, Policy::Operation).await?;
        verify_migrations(&client).await?;
        Ok(Self {
            connections: Connections::single(client),
        })
    }
    pub(crate) fn from_shared(connections: Connections) -> Self {
        Self { connections }
    }

    /// Trusted app-wide named lookup. It is not user/resource authorization.
    pub async fn named(&self, sink: SinkId) -> Result<NamedSink, DomainError> {
        let client = self.connections.checkout().await?;
        let row = client
            .query_opt(
                "SELECT r.revision, r.codec_version, r.payload,
                    s.organization_id, s.installation_id
             FROM o11y_state_sinks s
             JOIN o11y_state_sink_revisions r
               ON r.sink_id=s.sink_id AND r.revision=s.current_revision
             WHERE s.sink_id=$1",
                &[&sink.0],
            )
            .await
            .map_err(database_error)?
            .ok_or(DomainError::NotFound)?;
        decode_directory_row(&row, &sink)
    }
    /// Read the exact retained named revision, including its historical logs locator.
    /// Does not consult the current pointer or imply current installation authority.
    pub async fn retained_named(&self, reference: SinkReference) -> Result<NamedSink, DomainError> {
        let revision = i64::try_from(reference.revision.0.0).map_err(|_| DomainError::Invalid)?;
        let client = self.connections.checkout().await?;
        let row = client
            .query_opt(
                "SELECT r.revision, r.codec_version, r.payload,
                        s.organization_id, s.installation_id
                 FROM o11y_state_sinks s
                 JOIN o11y_state_sink_revisions r USING(sink_id)
                 WHERE s.sink_id=$1 AND r.revision=$2",
                &[&reference.id.0, &revision],
            )
            .await
            .map_err(database_error)?
            .ok_or(DomainError::NotFound)?;
        decode_directory_row(&row, &reference.id)
    }
}

pub(super) async fn verify_migrations(client: &Client) -> Result<(), DomainError> {
    let rows = client
        .query(
            "SELECT version, checksum FROM o11y_state_migrations ORDER BY version",
            &[],
        )
        .await
        .map_err(database_error)?;
    if rows.len() != MIGRATIONS.len() {
        return Err(DomainError::Invalid);
    }
    for (row, (version, sql)) in rows.iter().zip(MIGRATIONS) {
        if row.get::<_, i32>(0) != *version
            || row.get::<_, Vec<u8>>(1) != Sha256::digest(sql.as_bytes()).as_slice()
        {
            return Err(DomainError::Invalid);
        }
    }
    Ok(())
}

fn decode_directory_row(row: &Row, id: &SinkId) -> Result<NamedSink, DomainError> {
    let scope = InstallationScope {
        organization_id: OrgId::from(row.get::<_, String>(3)),
        installation_id: ClientId::from(row.get::<_, String>(4)),
    };
    // Relational sink/revision and tenant keys must agree with the retained payload.
    decode_row(row, id, &scope)
}

impl SinkRepository for PostgresSinkDirectory {
    fn current(&self, sink: SinkId) -> BoxFuture<'_, Result<CurrentSink, DomainError>> {
        Box::pin(async move { Ok(self.named(sink).await?.sink) })
    }

    fn retained(
        &self,
        reference: SinkReference,
    ) -> BoxFuture<'_, Result<SinkSnapshot, DomainError>> {
        Box::pin(async move { Ok(self.retained_named(reference).await?.sink.snapshot) })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::timeout;

    use crate::PostgresSinkDatabase;
    use crate::test_database::Database;

    use super::*;

    #[tokio::test]
    async fn independent_directory_has_operation_limits_before_ledger_read() {
        let db = Database::start().await;
        PostgresSinkDatabase::open(db.client().await).await.unwrap();
        let mut blocker = db.client().await;
        let tx = blocker.transaction().await.unwrap();
        tx.batch_execute("LOCK TABLE o11y_state_migrations IN ACCESS EXCLUSIVE MODE")
            .await
            .unwrap();
        let blocked = timeout(
            Duration::from_secs(3),
            PostgresSinkDirectory::open(db.client().await),
        )
        .await
        .expect("independent directory ledger read must have a server lock limit");
        assert!(matches!(blocked, Err(DomainError::Unavailable)));
        tx.rollback().await.unwrap();
        let directory = PostgresSinkDirectory::open(db.client().await)
            .await
            .unwrap();
        let client = directory.connections.checkout().await.unwrap();
        for (setting, expected) in [("statement_timeout", "1500ms"), ("lock_timeout", "500ms")] {
            let row = client
                .query_one("SELECT current_setting($1)", &[&setting])
                .await
                .unwrap();
            assert_eq!(row.get::<_, String>(0), expected);
        }
    }
}
