//! Containerized PostgreSQL for app tests; PostgresSinkDatabase applies committed migrations.
use std::process::Command;
use std::time::{Duration, Instant};

use tokio::time::{sleep, timeout};
use tokio_postgres::{Client, NoTls};
use uuid::Uuid;

pub(crate) struct Database {
    container_id: String,
    port: String,
}
impl Database {
    pub(crate) async fn start() -> Self {
        let name = format!("o11y-control-test-{}", Uuid::new_v4());
        let output = Command::new("docker")
            .args([
                "run",
                "--detach",
                "--rm",
                "--name",
                &name,
                "--label",
                "build.spiral.o11y.control-test=true",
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
        // Own the exact created object before any fallible port/readiness work.
        let mut db = Self {
            container_id: String::from_utf8_lossy(&output.stdout).trim().to_owned(),
            port: String::new(),
        };
        let output = Command::new("docker")
            .args(["port", &db.container_id, "5432/tcp"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "created PostgreSQL port lookup failed"
        );
        db.port = String::from_utf8(output.stdout)
            .unwrap()
            .trim()
            .rsplit(':')
            .next()
            .unwrap()
            .to_string();
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if let Ok(Ok((client, connection))) = timeout(
                Duration::from_secs(1),
                tokio_postgres::connect(&db.dsn(), NoTls),
            )
            .await
            {
                tokio::spawn(async move {
                    let _ = connection.await;
                });
                drop(client);
                return db;
            }
            sleep(Duration::from_millis(100)).await;
        }
        let logs = Command::new("docker")
            .args(["logs", "--tail", "30", &db.container_id])
            .output()
            .unwrap();
        panic!(
            "isolated PostgreSQL did not start: {}{}",
            String::from_utf8_lossy(&logs.stdout),
            String::from_utf8_lossy(&logs.stderr)
        );
    }
    pub(crate) fn dsn(&self) -> String {
        format!(
            "host=127.0.0.1 port={} user=postgres password=local-only-test dbname=postgres",
            self.port
        )
    }
    pub(crate) async fn client(&self) -> Client {
        let (client, connection) = tokio_postgres::connect(&self.dsn(), NoTls).await.unwrap();
        tokio::spawn(async move {
            let _ = connection.await;
        });
        client
    }
}
impl Drop for Database {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "--force", &self.container_id])
            .output();
    }
}
