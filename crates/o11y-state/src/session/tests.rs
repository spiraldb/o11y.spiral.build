use std::net::{Ipv4Addr, TcpListener};
use std::num::NonZeroUsize;
use std::process::Command;
use std::time::Duration;

use deadpool_postgres::{Manager, ManagerConfig, RecyclingMethod};
use o11y_model::DomainError;
use tokio::time::{sleep, timeout};
use tokio_postgres::error::SqlState;
use tokio_postgres::{Client, NoTls};

use crate::PostgresSinkDatabase;
use crate::codec::decode;
use crate::test_database::Database;

use super::{Policy, configure};

async fn setting(client: &Client, name: &str) -> String {
    client
        .query_one("SELECT current_setting($1)", &[&name])
        .await
        .unwrap()
        .get(0)
}

async fn backend_pid(client: &Client) -> i32 {
    client
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap()
        .get(0)
}

async fn server_start(client: &Client) -> String {
    client
        .query_one("SELECT pg_postmaster_start_time()::text", &[])
        .await
        .unwrap()
        .get(0)
}

#[tokio::test]
async fn migration_and_operation_settings_bound_sql_and_connection_recovers() {
    let db = Database::start().await;
    let client = db.client().await;
    configure(&client, Policy::Migration).await.unwrap();
    assert_eq!(setting(&client, "statement_timeout").await, "20s");
    assert_eq!(setting(&client, "lock_timeout").await, "5s");
    let database = PostgresSinkDatabase::open(client).await.unwrap();
    let client = database.connections.checkout().await.unwrap();
    assert_eq!(setting(&client, "statement_timeout").await, "1500ms");
    assert_eq!(setting(&client, "lock_timeout").await, "500ms");
    let error = timeout(
        Duration::from_secs(5),
        client.simple_query("SELECT pg_sleep(30)"),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert_eq!(error.code(), Some(&SqlState::QUERY_CANCELED));
    assert_eq!(
        client
            .query_one("SELECT 1::integer", &[])
            .await
            .unwrap()
            .get::<_, i32>(0),
        1
    );
}

#[tokio::test]
async fn cancelled_replace_does_not_monopolize_shared_connection_or_advance_revision() {
    let db = Database::start().await;
    let client = db.client().await;
    let pid = backend_pid(&client).await;
    let database = PostgresSinkDatabase::open(client).await.unwrap();
    let original = decode(include_bytes!(
        "../../tests/fixtures/sink-v1-revision-1.json"
    ))
    .unwrap();
    let store = database.installation(original.sink.snapshot.installation.clone());
    store.create(original.clone()).await.unwrap();
    let mut blocker = db.client().await;
    let tx = blocker.transaction().await.unwrap();
    tx.query_one(
        "SELECT sink_id FROM o11y_state_sinks WHERE sink_id=$1 FOR UPDATE",
        &[&original.sink.snapshot.reference.id.0],
    )
    .await
    .unwrap();
    let mut changed = original.clone();
    changed.name = "must not commit".into();
    let writer = store.clone();
    let task = tokio::spawn(async move { writer.replace(changed).await });
    let observer = db.client().await;
    timeout(Duration::from_secs(2), async {
        loop {
            let row = observer
                .query_one(
                    "SELECT wait_event_type FROM pg_stat_activity WHERE pid=$1",
                    &[&pid],
                )
                .await
                .unwrap();
            if row.get::<_, Option<String>>(0).as_deref() == Some("Lock") {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("replace must actually reach the server row-lock wait");
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    // Keep the independent blocker held. A queued ROLLBACK cannot overtake the SQL;
    // only the server-side timeout can release this same adapter connection now.
    let read = timeout(
        Duration::from_secs(3),
        store.named(original.sink.snapshot.reference.id.clone()),
    )
    .await
    .expect("server lock timeout must unblock the shared connection")
    .unwrap();
    assert_eq!(read, original);
    tx.rollback().await.unwrap();
    assert_eq!(
        store
            .named(original.sink.snapshot.reference.id.clone())
            .await
            .unwrap(),
        original
    );
}

#[tokio::test]
async fn pool_bounds_checkouts_and_recovers_after_postgres_restart() {
    // Docker can change a randomly published port on restart. Keep the DSN stable.
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let db = Database::start_with_binding(&format!("127.0.0.1:{port}:5432")).await;
    let manager = || {
        Manager::from_config(
            db.dsn().parse().unwrap(),
            NoTls,
            ManagerConfig {
                recycling_method: RecyclingMethod::Verified,
            },
        )
    };
    let database = PostgresSinkDatabase::open_pool(manager(), NonZeroUsize::new(2).unwrap())
        .await
        .unwrap();
    let original = decode(include_bytes!(
        "../../tests/fixtures/sink-v1-revision-1.json"
    ))
    .unwrap();
    let reference = original.sink.snapshot.reference.clone();
    let store = database.installation(original.sink.snapshot.installation.clone());
    store.create(original.clone()).await.unwrap();
    database.check_readiness().await.unwrap();

    let first = database.connections.checkout().await.unwrap();
    let second = database.connections.checkout().await.unwrap();
    assert_ne!(backend_pid(&first).await, backend_pid(&second).await);
    let original_start = server_start(&first).await;
    let directory = database.directory();
    let (result, readiness) = timeout(Duration::from_secs(4), async {
        tokio::join!(
            directory.named(reference.id.clone()),
            database.check_readiness(),
        )
    })
    .await
    .expect("a saturated pool must bound the entire checkout");
    assert_eq!(result, Err(DomainError::Unavailable));
    assert_eq!(readiness, Err(DomainError::Unavailable));

    let restarted = Command::new("docker")
        .args(["restart", "--time", "5", db.container_id()])
        .output()
        .unwrap();
    assert!(
        restarted.status.success(),
        "isolated PostgreSQL restart failed: {}",
        String::from_utf8_lossy(&restarted.stderr)
    );
    drop((first, second));

    let first = timeout(Duration::from_secs(10), async {
        loop {
            match database.connections.checkout().await {
                Ok(client) => break client,
                Err(DomainError::Unavailable) => sleep(Duration::from_millis(100)).await,
                Err(error) => panic!("unexpected checkout failure after restart: {error:?}"),
            }
        }
    })
    .await
    .expect("the original pool must recover after PostgreSQL restarts");
    let second = database.connections.checkout().await.unwrap();
    assert_ne!(backend_pid(&first).await, backend_pid(&second).await);
    for client in [&first, &second] {
        assert_ne!(server_start(client).await, original_start);
        assert_eq!(setting(client, "statement_timeout").await, "1500ms");
        assert_eq!(setting(client, "lock_timeout").await, "500ms");
    }
    drop((first, second));
    database.check_readiness().await.unwrap();
    assert_eq!(
        directory.named(reference.id.clone()).await.unwrap(),
        original
    );

    let mut left = original.clone();
    left.name = "left".into();
    let mut right = original.clone();
    right.name = "right".into();
    let other = PostgresSinkDatabase::open_pool(manager(), NonZeroUsize::MIN)
        .await
        .unwrap();
    let competitor = other.installation(original.sink.snapshot.installation.clone());
    let winner = match tokio::join!(store.replace(left), competitor.replace(right)) {
        (Ok(winner), Err(DomainError::Conflict)) | (Err(DomainError::Conflict), Ok(winner)) => {
            winner
        }
        outcome => panic!("expected exactly one committed replacement: {outcome:?}"),
    };
    assert_eq!(winner.sink.snapshot.reference.revision.0.0, 2);
    assert_eq!(store.named(reference.id.clone()).await.unwrap(), winner);
    assert_eq!(directory.retained_named(reference).await.unwrap(), original);
}

#[tokio::test]
async fn migration_lock_wait_is_bounded_before_any_ledger_work() {
    let db = Database::start().await;
    let blocker = db.client().await;
    blocker
        .simple_query("SELECT pg_advisory_lock(661146814531)")
        .await
        .unwrap();
    let result = timeout(
        Duration::from_secs(8),
        PostgresSinkDatabase::open(db.client().await),
    )
    .await
    .expect("migration server lock timeout must bound startup");
    assert!(matches!(result, Err(DomainError::Unavailable)));
    // No ledger was created past the still-held migration lock.
    let row = blocker
        .query_one("SELECT to_regclass('o11y_state_migrations')::text", &[])
        .await
        .unwrap();
    assert_eq!(row.get::<_, Option<String>>(0), None);
    blocker
        .simple_query("SELECT pg_advisory_unlock(661146814531)")
        .await
        .unwrap();
    PostgresSinkDatabase::open(db.client().await).await.unwrap();
}
