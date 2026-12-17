//! Real isolated Docker PostgreSQL qualification; never uses a developer database.
use o11y_model::*;
use o11y_state::{
    IngestOutcome, IngestRequestRecord, LogsBinding, NamedSink, PostgresSinkDatabase,
    PostgresSinkDirectory, PostgresSinkStore, ProjectSinkName, TableFold,
};
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[path = "support/database.rs"]
mod database;
use database::Database;

impl Database {
    async fn store(&self, scope: &InstallationScope) -> PostgresSinkStore {
        PostgresSinkStore::open(self.client().await, scope.clone())
            .await
            .unwrap()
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
        log_resource_columns: vec![],
        traces_binding: None,
        metrics_binding: None,
        name: "production".into(),
        logs_binding: None,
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
            "INSERT INTO o11y_state_migrations (version, checksum) VALUES (1, $1)",
            &[&checksum],
        )
        .await
        .unwrap();
    // Seed the committed v1 schema directly with checked-in v1 persistence fixtures.
    // No current adapter is opened until both historical revisions exist.
    let installation = InstallationScope {
        organization_id: OrgId::from("org_upgrade_fixture"),
        installation_id: ClientId::from("inst_upgrade_fixture"),
    };
    let id = SinkId(Uuid::parse_str("01900000-0000-7000-8000-000000000001").unwrap());
    client
        .execute(
            "INSERT INTO o11y_state_sinks (sink_id, organization_id, installation_id, current_revision)
             VALUES ($1, $2, $3, 2)",
            &[
                &id.0,
                &installation.organization_id.as_str(),
                &installation.installation_id.as_str(),
            ],
        )
        .await
        .unwrap();
    let fixtures = [
        include_str!("fixtures/sink-v1-revision-1.json"),
        include_str!("fixtures/sink-v1-revision-2.json"),
    ];
    for (index, fixture) in fixtures.iter().enumerate() {
        let revision = index as i64 + 1;
        client
            .execute(
                "INSERT INTO o11y_state_sink_revisions (sink_id, revision, codec_version, payload)
                 VALUES ($1, $2, 1, $3)",
                &[&id.0, &revision, &fixture.as_bytes()],
            )
            .await
            .unwrap();
    }
    assert_eq!(
        client
            .query_one("SELECT count(*) FROM o11y_state_migrations", &[])
            .await
            .unwrap()
            .get::<_, i64>(0),
        1
    );
    let store = db.store(&installation).await;
    assert_eq!(
        client
            .query_one("SELECT count(*) FROM o11y_state_migrations", &[])
            .await
            .unwrap()
            .get::<_, i64>(0),
        6
    );
    let current = store.named(id.clone()).await.unwrap();
    assert_eq!(current.name, "after rename");
    assert_eq!(current.logs_binding, None);
    assert_eq!(current.sink.lifecycle, SinkLifecycle::Suspended);
    assert_eq!(
        current.sink.snapshot.reference.revision,
        SinkRevision(2.into())
    );
    for (index, fixture) in fixtures.iter().enumerate() {
        let reference = SinkReference {
            id: id.clone(),
            revision: SinkRevision((index as u64 + 1).into()),
        };
        let retained = store.retained(reference).await.unwrap();
        let expected: serde_json::Value = serde_json::from_str(fixture).unwrap();
        assert_eq!(
            retained.destinations[0].table_id.0.to_string(),
            expected["destinations"][0]["table"].as_str().unwrap()
        );
        assert_eq!(
            retained.destinations[0].processing.schema.to_string(),
            expected["destinations"][0]["schema"].as_str().unwrap()
        );
        assert_eq!(
            retained.destinations[0].processing.processor.to_string(),
            expected["destinations"][0]["processor"].as_str().unwrap()
        );
        assert_eq!(
            retained
                .allowed_producer_ids
                .iter()
                .map(WorkloadId::as_str)
                .collect::<Vec<_>>(),
            expected["producers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|id| id.as_str().unwrap())
                .collect::<Vec<_>>()
        );
    }
    let exported = store.export().await.unwrap();
    let export: serde_json::Value = serde_json::from_slice(&exported).unwrap();
    for (index, fixture) in fixtures.iter().enumerate() {
        let payload: Vec<u8> =
            serde_json::from_value(export["revisions"][index]["payload"].clone()).unwrap();
        assert_eq!(export["revisions"][index]["current"], 2);
        // Includes the historical display name and lifecycle, not just snapshot fields.
        let mut upgraded: serde_json::Value = serde_json::from_str(fixture).unwrap();
        upgraded["version"] = 2.into();
        upgraded["log_resource_columns"] = serde_json::json!([]);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&payload).unwrap(),
            upgraded
        );
        let row = client.query_one("SELECT codec_version, payload FROM o11y_state_sink_revisions WHERE sink_id=$1 AND revision=$2", &[&id.0, &(index as i64 + 1)]).await.unwrap();
        assert_eq!(row.get::<_, i32>(0), 1);
        assert_eq!(row.get::<_, Vec<u8>>(1), fixture.as_bytes());
    }
    drop(store);
    let reopened = db.store(&installation).await;
    assert_eq!(reopened.named(id).await.unwrap(), current);
    assert_eq!(reopened.export().await.unwrap(), exported);
}

#[tokio::test]
async fn rejects_migration_gaps_and_unknown_future_versions() {
    for versions in [vec![2_i32], vec![1, 2, 3, 4, 5, 6, 7]] {
        let db = Database::start().await;
        let client = db.client().await;
        client.batch_execute("CREATE TABLE o11y_state_migrations (version integer PRIMARY KEY, checksum bytea NOT NULL)").await.unwrap();
        for version in versions {
            let checksum = match version {
                1 => Sha256::digest(include_bytes!("../migrations/001_sinks.sql")).to_vec(),
                2 => Sha256::digest(include_bytes!("../migrations/002_installation_lookup.sql"))
                    .to_vec(),
                3 => Sha256::digest(include_bytes!(
                    "../migrations/003_log_resource_columns_codec.sql"
                ))
                .to_vec(),
                4 => Sha256::digest(include_bytes!("../migrations/004_alert_rules.sql")).to_vec(),
                5 => Sha256::digest(include_bytes!("../migrations/005_table_ingest.sql")).to_vec(),
                6 => Sha256::digest(include_bytes!("../migrations/006_project_sinks.sql")).to_vec(),
                _ => vec![0_u8; 32],
            };
            client
                .execute(
                    "INSERT INTO o11y_state_migrations (version, checksum) VALUES ($1, $2)",
                    &[&version, &checksum],
                )
                .await
                .unwrap();
        }
        assert!(matches!(
            PostgresSinkStore::open(db.client().await, scope()).await,
            Err(DomainError::Invalid)
        ));
    }
}

#[tokio::test]
async fn trusted_ingress_directory_routes_installations_and_rejects_corrupt_bindings() {
    let db = Database::start().await;
    assert!(matches!(
        PostgresSinkDirectory::open(db.client().await).await,
        Err(DomainError::Unavailable)
    ));
    let first_scope = scope();
    let second_scope = scope();
    let first_store = db.store(&first_scope).await;
    let second_store = db.store(&second_scope).await;
    let first = sink(&first_scope);
    let second = sink(&second_scope);
    first_store.create(first.clone()).await.unwrap();
    second_store.create(second.clone()).await.unwrap();
    let mut changed = first.clone();
    changed.name = "new revision".into();
    let changed = first_store.replace(changed).await.unwrap();
    let directory = PostgresSinkDirectory::open(db.client().await)
        .await
        .unwrap();
    let first_id = first.sink.snapshot.reference.id.clone();
    let second_id = second.sink.snapshot.reference.id.clone();
    // One app-wide reader can pipeline requests for different installations.
    let (first_result, second_result) = tokio::join!(
        directory.current(first_id.clone()),
        directory.current(second_id.clone())
    );
    assert_eq!(first_result.unwrap(), changed.sink);
    assert_eq!(second_result.unwrap(), second.sink);
    assert_eq!(
        directory
            .retained(first.sink.snapshot.reference.clone())
            .await
            .unwrap(),
        first.sink.snapshot
    );
    assert_eq!(
        directory
            .retained(second.sink.snapshot.reference.clone())
            .await
            .unwrap(),
        second.sink.snapshot
    );
    assert_eq!(
        directory.current(SinkId(Uuid::new_v4())).await,
        Err(DomainError::NotFound)
    );
    assert_eq!(
        directory
            .retained(SinkReference {
                id: first_id.clone(),
                revision: SinkRevision(99.into())
            })
            .await,
        Err(DomainError::NotFound)
    );
    assert_eq!(
        second_store.current(first_id.clone()).await,
        Err(DomainError::NotFound)
    );
    let client = db.client().await;
    for (organization, installation) in [
        ("wrong_org", first_scope.installation_id.as_str()),
        (first_scope.organization_id.as_str(), "wrong_installation"),
    ] {
        client
            .execute(
                "UPDATE o11y_state_sinks
                 SET organization_id=$2, installation_id=$3
                 WHERE sink_id=$1",
                &[&first_id.0, &organization, &installation],
            )
            .await
            .unwrap();
        assert_eq!(
            directory.current(first_id.clone()).await,
            Err(DomainError::Invalid)
        );
        assert_eq!(
            directory
                .retained(first.sink.snapshot.reference.clone())
                .await,
            Err(DomainError::Invalid)
        );
    }
    client
        .execute(
            "UPDATE o11y_state_sinks
             SET organization_id=$2, installation_id=$3
             WHERE sink_id=$1",
            &[
                &first_id.0,
                &first_scope.organization_id.as_str(),
                &first_scope.installation_id.as_str(),
            ],
        )
        .await
        .unwrap();
    let payload: Vec<u8> = client
        .query_one(
            "SELECT payload FROM o11y_state_sink_revisions WHERE sink_id=$1 AND revision=2",
            &[&first_id.0],
        )
        .await
        .unwrap()
        .get(0);
    let original: serde_json::Value = serde_json::from_slice(&payload).unwrap();
    for (field, wrong) in [
        ("sink", serde_json::Value::from(Uuid::new_v4().to_string())),
        ("revision", serde_json::Value::from(99)),
    ] {
        let mut corrupt = original.clone();
        corrupt[field] = wrong;
        let corrupt = serde_json::to_vec(&corrupt).unwrap();
        client
            .execute(
                "UPDATE o11y_state_sink_revisions SET payload=$2 WHERE sink_id=$1 AND revision=2",
                &[&first_id.0, &corrupt],
            )
            .await
            .unwrap();
        assert_eq!(
            directory.current(first_id.clone()).await,
            Err(DomainError::Invalid)
        );
        assert_eq!(
            directory
                .retained(changed.sink.snapshot.reference.clone())
                .await,
            Err(DomainError::Invalid)
        );
    }
    assert_eq!(directory.current(second_id).await.unwrap(), second.sink);
}

#[test]
fn logs_locator_uses_sdk_project_branch_and_address_validation() {
    assert!(LogsBinding::new("project", "main", "telemetry/logs").is_ok());
    for (project, branch, path) in [
        ("", "main", "logs"),
        ("project", "..", "logs"),
        ("project", "main", ""),
        ("project", "main", "logs@other"),
        ("project", "main", "telemetry/../logs"),
    ] {
        assert_eq!(
            LogsBinding::new(project, branch, path),
            Err(DomainError::Invalid)
        );
    }
}

#[tokio::test]
async fn shared_database_scopes_page_locators_and_retained_codec_roundtrip() {
    let db = Database::start().await;
    let database = PostgresSinkDatabase::open(db.client().await).await.unwrap();
    let installation = scope();
    let foreign = scope();
    let store = database.installation(installation.clone());
    let other = database.clone().installation(foreign.clone());
    let directory = database.directory();
    let old_binding = LogsBinding::new("project-fixture", "main", "telemetry/logs").unwrap();
    let mut ids = Vec::new();
    for number in [4_u128, 2, 5, 1, 3] {
        let mut value = sink(&installation);
        value.sink.snapshot.reference.id = SinkId(Uuid::from_u128(number));
        value.logs_binding = Some(old_binding.clone());
        ids.push(value.sink.snapshot.reference.id.clone());
        store.create(value).await.unwrap();
    }
    let foreign_sink = sink(&foreign);
    other.create(foreign_sink.clone()).await.unwrap();
    assert_eq!(
        store.named(foreign_sink.sink.snapshot.reference.id).await,
        Err(DomainError::NotFound)
    );
    ids.sort_by_key(|id| id.0);
    let mut seen = Vec::new();
    let mut after = None;
    loop {
        let page = store.list_page(after, 2).await.unwrap();
        assert!(page.len() <= 2);
        if page.is_empty() {
            break;
        }
        after = Some(page.last().unwrap().sink.snapshot.reference.id.clone());
        seen.extend(
            page.into_iter()
                .map(|value| value.sink.snapshot.reference.id),
        );
    }
    assert_eq!(seen, ids);
    assert_eq!(store.list_page(None, 0).await, Err(DomainError::Invalid));
    assert_eq!(store.list_page(None, 102).await, Err(DomainError::Invalid));
    assert_eq!(store.list_page(None, 101).await.unwrap().len(), 5);
    assert_eq!(other.list_page(None, 101).await.unwrap().len(), 1);
    let id = ids[0].clone();
    let original = directory.named(id.clone()).await.unwrap();
    assert_eq!(original.logs_binding, Some(old_binding));
    let mut changed = original.clone();
    changed.logs_binding =
        Some(LogsBinding::new("project-fixture", "main", "telemetry/renamed").unwrap());
    let changed = database
        .installation(installation.clone())
        .replace(changed)
        .await
        .unwrap();
    assert_eq!(directory.named(id.clone()).await.unwrap(), changed);
    assert_eq!(
        directory
            .retained_named(original.sink.snapshot.reference.clone())
            .await
            .unwrap(),
        original
    );
    assert_eq!(
        store
            .retained(original.sink.snapshot.reference.clone())
            .await
            .unwrap(),
        original.sink.snapshot
    );
    let bytes = store.export().await.unwrap();
    let imported_db = Database::start().await;
    let imported_database = PostgresSinkDatabase::open(imported_db.client().await)
        .await
        .unwrap();
    let imported = imported_database.installation(installation);
    imported.import(&bytes).await.unwrap();
    assert_eq!(imported.export().await.unwrap(), bytes);
    assert_eq!(
        imported_database
            .directory()
            .named(id)
            .await
            .unwrap()
            .logs_binding,
        changed.logs_binding
    );
    // Handle selection stays query/migration-free after startup. Deliberate ledger
    // corruption is detected by a NEW database open, not by each request's scope selection.
    db.client()
        .await
        .execute(
            "UPDATE o11y_state_migrations SET checksum=$1",
            &[&vec![0_u8]],
        )
        .await
        .unwrap();
    assert_eq!(
        database
            .installation(foreign)
            .list_page(None, 1)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(matches!(
        PostgresSinkDatabase::open(db.client().await).await,
        Err(DomainError::Invalid)
    ));
}

#[tokio::test]
async fn signal_bindings_roundtrip_without_changing_historical_locators() {
    let db = Database::start().await;
    let scope = scope();
    let store = db.store(&scope).await;
    let mut original = sink(&scope);
    original.logs_binding = Some(LogsBinding::new("project_trace_state", "main", "logs").unwrap());
    store.create(original.clone()).await.unwrap();
    let mut next = original.clone();
    next.traces_binding = Some(LogsBinding::new("project_trace_state", "main", "spans").unwrap());
    let next = store.replace(next).await.unwrap();
    let restarted = PostgresSinkDatabase::open(db.client().await).await.unwrap();
    assert_eq!(
        restarted
            .installation(scope)
            .named(next.sink.snapshot.reference.id.clone())
            .await
            .unwrap(),
        next
    );
    let historical = restarted
        .directory()
        .retained_named(original.sink.snapshot.reference.clone())
        .await
        .unwrap();
    assert_eq!(historical, original);
    assert!(historical.traces_binding.is_none());
    let mut metrics = next.clone();
    metrics.metrics_binding =
        Some(LogsBinding::new("project_trace_state", "main", "points").unwrap());
    let metrics = store.replace(metrics).await.unwrap();
    assert_eq!(
        restarted
            .directory()
            .retained_named(next.sink.snapshot.reference.clone())
            .await
            .unwrap(),
        next
    );
    assert!(next.metrics_binding.is_none());
    let latest = restarted
        .installation(next.sink.snapshot.installation.clone())
        .named(next.sink.snapshot.reference.id.clone())
        .await
        .unwrap();
    assert_eq!(latest, metrics);
    assert_eq!(latest.binding(&Signal::Metrics).unwrap().path, "points");
    assert_eq!(
        store.replace(next.clone()).await,
        Err(DomainError::Conflict)
    );
    let mut without_metrics = metrics.clone();
    without_metrics
        .sink
        .snapshot
        .destinations
        .retain(|destination| destination.signal != Signal::Metrics);
    assert_eq!(
        store.replace(without_metrics).await,
        Err(DomainError::Invalid)
    );
    let mut invalid = next;
    invalid
        .sink
        .snapshot
        .destinations
        .retain(|d| d.signal != Signal::Traces);
    assert_eq!(store.replace(invalid).await, Err(DomainError::Invalid));
}

#[tokio::test]
async fn promotion_revisions_roundtrip_restart_and_fail_closed_on_discriminator_corruption() {
    let db = Database::start().await;
    let scope = scope();
    let store = PostgresSinkStore::open(db.client().await, scope.clone())
        .await
        .unwrap();
    let original = sink(&scope);
    let id = original.sink.snapshot.reference.id.clone();
    store.create(original.clone()).await.unwrap();
    let mut promoted = original.clone();
    promoted.log_resource_columns = vec![ResourceStringPromotion {
        column_name: "attr_environment".into(),
        attribute_key: " deployment.environment ".into(),
    }];
    promoted
        .sink
        .snapshot
        .destinations
        .iter_mut()
        .find(|d| d.signal == Signal::Logs)
        .unwrap()
        .processing
        .processor = logs_processor_revision(&promoted.log_resource_columns).unwrap();
    let promoted = store.replace(promoted).await.unwrap();
    assert_eq!(promoted.sink.snapshot.reference.revision.0.0, 2);
    let reopened = PostgresSinkStore::open(db.client().await, scope.clone())
        .await
        .unwrap();
    assert_eq!(reopened.named(id.clone()).await.unwrap(), promoted);
    let directory = PostgresSinkDirectory::open(db.client().await)
        .await
        .unwrap();
    assert_eq!(
        directory
            .retained_named(original.sink.snapshot.reference.clone())
            .await
            .unwrap(),
        original
    );
    assert_eq!(
        directory
            .retained_named(promoted.sink.snapshot.reference.clone())
            .await
            .unwrap(),
        promoted
    );
    let exported = reopened.export().await.unwrap();
    let imported_db = Database::start().await;
    let imported = PostgresSinkStore::open(imported_db.client().await, scope)
        .await
        .unwrap();
    imported.import(&exported).await.unwrap();
    assert_eq!(imported.export().await.unwrap(), exported);
    let client = db.client().await;
    client
        .execute(
            "UPDATE o11y_state_sink_revisions SET codec_version=1 WHERE sink_id=$1 AND revision=2",
            &[&id.0],
        )
        .await
        .unwrap();
    assert_eq!(reopened.named(id).await, Err(DomainError::Invalid));
}

#[path = "postgres_rules/mod.rs"]
mod rules;

#[tokio::test]
async fn ingest_requests_record_folds_only_for_proposed_tables_in_scope() {
    let db = Database::start().await;
    let owner = scope();
    let store = db.store(&owner).await;
    let other = db.store(&scope()).await;
    let directory = PostgresSinkDirectory::open(db.client().await)
        .await
        .unwrap();
    let named = sink(&owner);
    store.create(named.clone()).await.unwrap();
    let id = named.sink.snapshot.reference.id.clone();
    let tables: Vec<TableId> = named
        .sink
        .snapshot
        .destinations
        .iter()
        .map(|destination| destination.table_id.clone())
        .collect();
    let request = |tables: &[TableId]| IngestRequestRecord {
        request_id: Uuid::new_v4(),
        sink_id: id.clone(),
        idempotency_key: Uuid::new_v4().to_string(),
        table_ids: tables.to_vec(),
        created_at_ms: 1,
        outcome: None,
    };
    let declined = request(&tables);
    assert!(matches!(
        other.record_ingest_request(&declined).await,
        Err(DomainError::NotFound)
    ));
    store.record_ingest_request(&declined).await.unwrap();
    store.record_ingest_request(&declined).await.unwrap();
    store
        .reject_ingest_request(declined.request_id)
        .await
        .unwrap();
    let mut reversed = tables.clone();
    reversed.reverse();
    assert_eq!(
        store
            .rejected_ingest_requests(&id, &reversed)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        store
            .rejected_ingest_requests(&id, &tables[..1])
            .await
            .unwrap(),
        0
    );

    let approved = IngestRequestRecord {
        created_at_ms: 2,
        ..request(&tables[..2])
    };
    store.record_ingest_request(&approved).await.unwrap();
    assert_eq!(
        store
            .latest_ingest_request(&id)
            .await
            .unwrap()
            .unwrap()
            .request_id,
        approved.request_id
    );
    let fold = |table: &TableId| TableFold {
        table_id: table.clone(),
        request_id: approved.request_id,
        fold_trigger_id: Uuid::new_v4(),
        maintenance_trigger_id: Uuid::new_v4(),
        recorded_at_ms: 3,
    };
    // The third Table was not proposed by this request.
    assert!(matches!(
        store
            .complete_ingest_request(approved.request_id, &[fold(&tables[2])])
            .await,
        Err(DomainError::Invalid)
    ));
    assert!(matches!(
        other
            .complete_ingest_request(approved.request_id, &[fold(&tables[0])])
            .await,
        Err(DomainError::NotFound)
    ));
    let folds = [fold(&tables[0]), fold(&tables[1])];
    store
        .complete_ingest_request(approved.request_id, &folds)
        .await
        .unwrap();
    store
        .complete_ingest_request(approved.request_id, &folds)
        .await
        .unwrap();
    assert_eq!(
        store
            .ingest_request(approved.request_id)
            .await
            .unwrap()
            .outcome,
        Some(IngestOutcome::Completed)
    );
    let mut recorded = store.table_folds(&id).await.unwrap();
    recorded.sort_by_key(|fold| fold.table_id.0);
    let mut expected = folds.to_vec();
    expected.sort_by_key(|fold| fold.table_id.0);
    assert_eq!(recorded, expected);
    assert!(other.table_folds(&id).await.unwrap().is_empty());
    for (table, has_fold) in [(&tables[0], true), (&tables[1], true), (&tables[2], false)] {
        assert_eq!(directory.has_table_fold(table).await.unwrap(), has_fold);
    }
}

#[tokio::test]
async fn project_sinks_keep_their_first_name_until_renamed_within_their_installation() {
    let db = Database::start().await;
    let store = db.store(&scope()).await;
    let other = db.store(&scope()).await;
    let sink = |project: &str, tag: &str, name: &str| ProjectSinkName {
        project_id: project.into(),
        tag: tag.parse().unwrap(),
        name: name.into(),
    };
    let first = [
        sink("proj_a", "a1b2", "brisk-heron"),
        sink("proj_a", "c3d4", "calm-otter"),
    ];
    assert_eq!(store.name_project_sinks(&first, 1).await.unwrap(), first);
    // Another candidate name never replaces a recorded one, and results keep request order.
    let again = [
        sink("proj_a", "c3d4", "late-lark"),
        sink("proj_a", "a1b2", "other-name"),
    ];
    assert_eq!(
        store.name_project_sinks(&again, 2).await.unwrap(),
        [first[1].clone(), first[0].clone()]
    );
    store
        .rename_project_sink(&sink("proj_a", "a1b2", "Production"), 3)
        .await
        .unwrap();
    assert_eq!(
        store.name_project_sinks(&again[1..], 4).await.unwrap(),
        [sink("proj_a", "a1b2", "Production")]
    );
    // Another installation names the same Project sink on its own.
    assert_eq!(
        other.name_project_sinks(&again[1..], 5).await.unwrap(),
        [again[1].clone()]
    );
    for invalid in ["", "  padded  ", "tab\tname", &"x".repeat(257)] {
        assert!(matches!(
            store
                .rename_project_sink(&sink("proj_a", "a1b2", invalid), 6)
                .await,
            Err(DomainError::Invalid)
        ));
    }
    assert_eq!(
        o11y_state::project_sink_name("  Production  ").unwrap(),
        "Production"
    );
}
