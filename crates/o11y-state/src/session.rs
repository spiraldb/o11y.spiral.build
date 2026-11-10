//! Server-side liveness limits apply even after a caller drops its query future.
use std::num::NonZeroUsize;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use std::time::Duration;

use deadpool_postgres::{Hook, HookError, Manager, Object, Pool};
use o11y_model::DomainError;
use tokio::sync::{Mutex, MutexGuard};
use tokio::time::timeout;
use tokio_postgres::{Client, Transaction};

use crate::database_error;

const CHECKOUT_TIMEOUT: Duration = Duration::from_secs(2);
const OPERATION_SETTINGS: &str = "SET statement_timeout = '1500ms'; SET lock_timeout = '500ms'";

#[derive(Clone)]
pub(super) enum Connections {
    Single(Arc<Mutex<Client>>),
    Pool(Pool),
}

impl Connections {
    pub(super) fn single(client: Client) -> Self {
        Self::Single(Arc::new(Mutex::new(client)))
    }

    pub(super) fn pool(
        manager: Manager,
        max_connections: NonZeroUsize,
    ) -> Result<Self, DomainError> {
        Pool::builder(manager)
            .max_size(max_connections.get())
            .post_create(Hook::async_fn(|client, _| {
                Box::pin(async move {
                    client
                        .batch_execute(OPERATION_SETTINGS)
                        .await
                        .map_err(HookError::Backend)
                })
            }))
            .build()
            .map(Self::Pool)
            .map_err(|_| DomainError::Unavailable)
    }

    pub(super) async fn checkout(&self) -> Result<Connection<'_>, DomainError> {
        match self {
            Self::Single(client) => Ok(Connection::Single(client.lock().await)),
            Self::Pool(pool) => timeout(CHECKOUT_TIMEOUT, pool.get())
                .await
                .map_err(|_| DomainError::Unavailable)?
                .map(|client| Connection::Pool(Box::new(client)))
                .map_err(|_| DomainError::Unavailable),
        }
    }
}

pub(super) enum Connection<'a> {
    Single(MutexGuard<'a, Client>),
    Pool(Box<Object>),
}

impl Deref for Connection<'_> {
    type Target = Client;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Single(client) => client,
            Self::Pool(client) => client,
        }
    }
}

impl DerefMut for Connection<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Self::Single(client) => client,
            Self::Pool(client) => client,
        }
    }
}

pub(super) enum Policy {
    Migration,
    Operation,
}
/// Apply before any ledger/lock work. These settings belong to the adapter-owned session,
/// including nontransactional reads; transaction-local synchronous_commit does not reset them.
pub(super) async fn configure(client: &Client, policy: Policy) -> Result<(), DomainError> {
    let settings = match policy {
        Policy::Migration => "SET statement_timeout = '20s'; SET lock_timeout = '5s'",
        Policy::Operation => OPERATION_SETTINGS,
    };
    client.batch_execute(settings).await.map_err(database_error)
}

/// Keep state transitions durable even when the database defaults to asynchronous commits.
pub(super) async fn durable_transaction(
    client: &mut Client,
) -> Result<Transaction<'_>, DomainError> {
    let tx = client.transaction().await.map_err(database_error)?;
    tx.batch_execute("SET LOCAL synchronous_commit = on")
        .await
        .map_err(database_error)?;
    Ok(tx)
}

#[cfg(test)]
mod tests;
