//! Server-side liveness limits apply even after a caller drops its query future.
use o11y_model::DomainError;
use tokio_postgres::Client;

use crate::database_error;

pub(super) enum Policy {
    Migration,
    Operation,
}
/// Apply before any ledger/lock work. These settings belong to the adapter-owned session,
/// including nontransactional reads; transaction-local synchronous_commit does not reset them.
pub(super) async fn configure(client: &Client, policy: Policy) -> Result<(), DomainError> {
    let settings = match policy {
        Policy::Migration => "SET statement_timeout = '20s'; SET lock_timeout = '5s'",
        Policy::Operation => "SET statement_timeout = '1500ms'; SET lock_timeout = '500ms'",
    };
    client.batch_execute(settings).await.map_err(database_error)
}

#[cfg(test)]
mod tests;
