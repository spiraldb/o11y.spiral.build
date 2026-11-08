//! Real isolated Docker PostgreSQL qualification; never uses a developer database.
use std::process::Command;
use std::time::Duration;

use o11y_model::*;
use o11y_state::{NamedSink, PostgresSinkStore};
use sha2::{Digest, Sha256};
use tokio_postgres::{Client, NoTls};
use uuid::Uuid;

struct Database {
    name: String,
    port: String,
}
impl Database {
    async fn start() -> Self {
        let name = format!("o11y-state-test-{}", Uuid::new_v4());
        let output = Command::new("docker")
            .args([
                "run",
                "--detach",
                "--rm",
                "--name",
                &name,
                "--label",
                "build.spiral.o11y.state-test=true",
                "-e",
                "POSTGRES_PASSWORD=local-only-test",
                "-p",
                "127.0.0.1::5432",
                "postgres:17.6-alpine",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "Docker PostgreSQL must be available"
        );
        let output = Command::new("docker")
            .args(["port", &name, "5432/tcp"])
            .output()
            .unwrap();
        let port = String::from_utf8(output.stdout)
            .unwrap()
            .trim()
            .rsplit(':')
            .next()
            .unwrap()
            .to_string();
        let db = Self { name, port };
        for _ in 0..100 {
            if let Ok((client, connection)) = tokio_postgres::connect(&db.dsn(), NoTls).await {
                tokio::spawn(async move {
                    let _ = connection.await;
                });
                drop(client);
                return db;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("isolated PostgreSQL did not start");
    }
    fn dsn(&self) -> String {
        format!(
            "host=127.0.0.1 port={} user=postgres password=local-only-test dbname=postgres",
            self.port
        )
    }
    async fn client(&self) -> Client {
        let (client, connection) = tokio_postgres::connect(&self.dsn(), NoTls).await.unwrap();
        tokio::spawn(async move {
            let _ = connection.await;
        });
        client
    }
    async fn store(&self, scope: &InstallationScope) -> PostgresSinkStore {
        PostgresSinkStore::open(self.client().await, scope.clone())
            .await
            .unwrap()
    }
}
impl Drop for Database {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "--force", &self.name])
            .output();
    }
}
fn scope() -> InstallationScope {
    InstallationScope {
        organization_id: OrgId::from(Uuid::new_v4().to_string()),
        installation_id: ClientId::from(Uuid::new_v4().to_string()),
    }
}
fn sink(scope: &InstallationScope) -> NamedSink {
    NamedSink {
        name: "production".into(),
        sink: CurrentSink {
            lifecycle: SinkLifecycle::Active,
            snapshot: SinkSnapshot {
                version: ContractVersion::V1,
                reference: SinkReference {
                    id: SinkId(Uuid::new_v4()),
                    revision: SinkRevision(1.into()),
                },
                installation: scope.clone(),
                destinations: [Signal::Logs, Signal::Metrics, Signal::Traces]
                    .into_iter()
                    .map(|signal| SignalDestination {
                        signal,
                        table_id: TableId(Uuid::new_v4()),
                        processing: ProcessingRevision {
                            schema: Uuid::new_v4(),
                            processor: Uuid::new_v4(),
                        },
                    })
                    .collect(),
                allowed_producer_ids: vec![WorkloadId::from(Uuid::new_v4().to_string())],
            },
        },
    }
}

#[tokio::test]
async fn postgres_revision_scope_cas_lifecycle_export_restart_and_corruption() {
    let db = Database::start().await;
    let installation = scope();
    let other_installation = scope();
    let store = db.store(&installation).await;
    let other = db.store(&other_installation).await;
    let original = sink(&installation);
    let second = sink(&other_installation);
    let mut invalid = original.clone();
    invalid
        .sink
        .snapshot
        .allowed_producer_ids
        .push(invalid.sink.snapshot.allowed_producer_ids[0].clone());
    assert_eq!(store.create(invalid).await, Err(DomainError::Invalid));
    let mut invalid = original.clone();
    invalid
        .sink
        .snapshot
        .destinations
        .push(invalid.sink.snapshot.destinations[0].clone());
    assert_eq!(store.create(invalid).await, Err(DomainError::Invalid));
    store.create(original.clone()).await.unwrap();
    other.create(second.clone()).await.unwrap();
    let mut collision = original.clone();
    collision.sink.snapshot.installation = other_installation.clone();
    assert_eq!(other.create(collision).await, Err(DomainError::NotFound));
    let id = original.sink.snapshot.reference.id.clone();
    assert_eq!(other.current(id.clone()).await, Err(DomainError::NotFound));
    assert_eq!(
        other
            .retained(original.sink.snapshot.reference.clone())
            .await,
        Err(DomainError::NotFound)
    );
    assert_eq!(
        other.replace(original.clone()).await,
        Err(DomainError::NotFound)
    );
    let mut changed = original.clone();
    changed.name = "renamed".into();
    changed.sink.snapshot.destinations[0].table_id = TableId(Uuid::new_v4());
    let competitor = db.store(&installation).await;
    let (left, right) = tokio::join!(store.replace(changed.clone()), competitor.replace(changed));
    assert_eq!(usize::from(left.is_ok()) + usize::from(right.is_ok()), 1);
    assert!(left == Err(DomainError::Conflict) || right == Err(DomainError::Conflict));
    assert_eq!(
        store
            .retained(original.sink.snapshot.reference.clone())
            .await
            .unwrap(),
        original.sink.snapshot
    );
    let mut current = store.named(id.clone()).await.unwrap();
    for lifecycle in [
        SinkLifecycle::Suspended,
        SinkLifecycle::Active,
        SinkLifecycle::Deleted,
        SinkLifecycle::Uninstalled,
    ] {
        current = store
            .set_lifecycle(current.sink.snapshot.reference.clone(), lifecycle)
            .await
            .unwrap();
        assert_eq!(current.sink.lifecycle, lifecycle);
    }
    let bytes = store.export().await.unwrap();
    drop(store);
    let reopened = db.store(&installation).await;
    assert_eq!(reopened.named(id.clone()).await.unwrap(), current);
    assert_eq!(reopened.export().await.unwrap(), bytes);
    assert_eq!(reopened.import(&bytes).await, Err(DomainError::Conflict));
    let imported_db = Database::start().await;
    let imported = imported_db.store(&installation).await;
    imported.import(&bytes).await.unwrap();
    assert_eq!(imported.export().await.unwrap(), bytes);
    assert_eq!(
        imported
            .retained(original.sink.snapshot.reference.clone())
            .await
            .unwrap(),
        original.sink.snapshot
    );
    let mut export: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    export["version"] = 77.into();
    assert_eq!(
        imported.import(&serde_json::to_vec(&export).unwrap()).await,
        Err(DomainError::Invalid)
    );
    export["version"] = 1.into();
    let duplicate = export["revisions"][0].clone();
    export["revisions"].as_array_mut().unwrap().push(duplicate);
    assert_eq!(
        imported.import(&serde_json::to_vec(&export).unwrap()).await,
        Err(DomainError::Invalid)
    );
    db.client()
        .await
        .execute(
            "UPDATE o11y_state_sink_revisions SET payload=$1 WHERE sink_id=$2 AND revision=1",
            &[&b"corrupt".to_vec(), &id.0],
        )
        .await
        .unwrap();
    assert_eq!(
        reopened.retained(original.sink.snapshot.reference).await,
        Err(DomainError::Invalid)
    );
    db.client()
        .await
        .execute(
            "UPDATE o11y_state_migrations SET checksum=$1",
            &[&vec![0_u8]],
        )
        .await
        .unwrap();
    assert!(matches!(
        PostgresSinkStore::open(db.client().await, installation).await,
        Err(DomainError::Invalid)
    ));
    assert_eq!(
        other
            .named(second.sink.snapshot.reference.id.clone())
            .await
            .unwrap(),
        second
    );
}

#[tokio::test]
async fn upgrades_existing_v1_database_without_losing_history() {
    let db = Database::start().await;
    let client = db.client().await;
    let sql = include_str!("../migrations/001_sinks.sql");
    client.batch_execute(sql).await.unwrap();
    client.batch_execute("CREATE TABLE o11y_state_migrations (version integer PRIMARY KEY, checksum bytea NOT NULL)").await.unwrap();
    let checksum = Sha256::digest(sql.as_bytes()).to_vec();
    client
        .execute(
            "INSERT INTO o11y_state_migrations VALUES (1,$1)",
            &[&checksum],
        )
        .await
        .unwrap();
    let installation = scope();
    let store = db.store(&installation).await;
    store.create(sink(&installation)).await.unwrap();
    assert_eq!(
        client
            .query_one("SELECT count(*) FROM o11y_state_migrations", &[])
            .await
            .unwrap()
            .get::<_, i64>(0),
        2
    );
    assert_eq!(store.list().await.unwrap().len(), 1);
    drop(store);
    assert_eq!(db.store(&installation).await.list().await.unwrap().len(), 1);
}
