//! Generated app clients, committed PostgreSQL migrations and public SDK service fixtures.
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use o11y_model::{ResourceStringPromotion, logs_processor_revision};
use spiral::api::catalog::objects::{
    CatalogError, OperationReceipt, Publication, PublishOperationRequest, PublishOperationResponse,
};
use spiral::api::scandal::objects::{
    ArrowSchema, DescribeTableRequest, FinalizeWriteRequest, PlanScanRequest, PreparedWriteReceipt,
    ScanInfo, ScanPlan, SchemaChange as WireSchemaChange, WriteBase,
};
use spiral::api::tables::objects::{
    CreateVersionResponse, SecretToken, SignedAccess, StorageAccess, StorageBinding, StorageMode,
};
use spiral::arrow_schema::{DataType, Field, Schema, SchemaRef};

use wiremock::matchers::body_string_contains;

use super::*;

fn request(revision: u64) -> ConfigureLogResourceColumnRequest {
    ConfigureLogResourceColumnRequest {
        expected_revision: SinkRevision(revision.into()),
        attribute_key: "deployment.environment.name".into(),
    }
}
fn column_schema() -> SchemaRef {
    let mut fields = logs_schema().fields().to_vec();
    fields.push(Arc::new(Field::new(
        "attr_environment",
        DataType::Utf8,
        true,
    )));
    Arc::new(Schema::new(fields))
}
pub(super) async fn schemas(
    fixture: &Fixture,
    original: SchemaRef,
    next: Option<(Uuid, SchemaRef)>,
) {
    // The public SDK narrows the same caller into a ScanDAL capability. This is not an
    // installation credential and the control-plane requests retain the original bearer.
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("subject_token=delegate-a&"))
        .and(body_string_contains(
            "resource=https%3A%2F%2Fscandal.spiraldb.dev&resource=",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "inert-delegate-a-scandal", "token_type": "Bearer", "expires_in": 900,
        })))
        .mount(&fixture.platform)
        .await;
    let table = fixture.named[1].sink.snapshot.destinations[0].table_id.0;
    let base = fixture.versions[1];
    Mock::given(method("POST"))
        .and(path(format!("/api/tables/{table}/storage-binding")))
        .respond_with(ResponseTemplate::new(200).set_body_json(StorageBinding {
            root_uri: "s3://fixture/root".into(),
            mode: StorageMode::ReadWrite,
            expires_at: u64::MAX.into(),
            access: StorageAccess::Signed(SignedAccess {
                endpoint: String::new(),
                token: SecretToken("inert-column-fixture-capability".into()),
                direct_read: None,
            }),
        }))
        .mount(&fixture.platform)
        .await;
    let original_description = original.clone();
    let next_description = next.clone();
    Mock::given(method("POST"))
        .and(path("/tables/describe"))
        .respond_with(move |request: &MockRequest| {
            let request: DescribeTableRequest = serde_json::from_slice(&request.body).unwrap();
            let schema = if request.table.version_id == base {
                &original_description
            } else {
                let (version, schema) = next_description
                    .as_ref()
                    .expect("unexpected version description");
                assert_eq!(request.table.version_id, *version);
                schema
            };
            ResponseTemplate::new(200)
                .set_body_json(crate::schema_fixture::table_description(schema, &[]))
        })
        .with_priority(2)
        .mount(&fixture.platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/scans/plan"))
        .respond_with(move |request: &MockRequest| {
            let request: PlanScanRequest = serde_json::from_slice(&request.body).unwrap();
            let schema = if request.scan.table.version_id == base {
                &original
            } else {
                let (version, schema) = next.as_ref().expect("unexpected version scan");
                assert_eq!(request.scan.table.version_id, *version);
                schema
            };
            ResponseTemplate::new(200).set_body_json(ScanPlan {
                scan_id: None,
                info: ScanInfo {
                    filter_clauses: vec![],
                    final_schema: None,
                    schema: ArrowSchema::from_schema(schema).unwrap(),
                    source_fields: None,
                    statistics: None,
                    write_layout: None,
                },
                metrics: None,
                splits: vec![],
            })
        })
        .with_priority(2)
        .mount(&fixture.platform)
        .await;
}
async fn schema_publication(fixture: &Fixture, next: Uuid, publish_ok: bool) {
    Mock::given(method("POST"))
        .and(path(format!("/api/catalog/projects/{PROJECT}/initialize")))
        .respond_with(ResponseTemplate::new(200).set_body_json(Branch {
            branch_id: fixture.branch,
            created_at_micros: 1_i64.into(),
            deleted_at_micros: None,
            head_commit_id: fixture.commit,
            last_branch_event_id: BranchEventId(Uuid::now_v7()),
            name: BranchName("main".into()),
        }))
        .mount(&fixture.platform)
        .await;
    let table = fixture.named[1].sink.snapshot.destinations[0].table_id.0;
    let base = fixture.versions[1];
    Mock::given(method("GET"))
        .and(path(format!("/api/tables/{table}/versions/{next}")))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(ReadVersionResponse {
                state: None,
                parent_version_id: Some(base),
                project_id: PROJECT.into(),
                root_uri: "s3://fixture/root".into(),
                seq_no: 2_u64.into(),
            }),
        )
        .mount(&fixture.platform)
        .await;
    Mock::given(method("POST"))
        .and(path("/writes/finalize"))
        .respond_with(move |request: &MockRequest| {
            let request: FinalizeWriteRequest = serde_json::from_slice(&request.body).unwrap();
            let WriteBase::Edit(edit) = request.base else {
                panic!("expected schema edit")
            };
            assert_eq!(edit.version_id, base);
            let changes = edit.schema_changes.unwrap();
            let [WireSchemaChange::AddColumn(add)] = changes.as_slice() else {
                panic!("expected one nullable column addition")
            };
            let field = add.field.to_field().unwrap();
            assert_eq!(field, Field::new("attr_environment", DataType::Utf8, true));
            assert!(
                request.receipts.is_empty(),
                "schema edit writes no row payload"
            );
            ResponseTemplate::new(200).set_body_json(PreparedWriteReceipt {
                base_version: Some(base),
                resource_id: table,
                sequence: 2_u64.into(),
                version_id: next,
            })
        })
        .mount(&fixture.platform)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/api/tables/{table}/versions")))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(CreateVersionResponse {
                parent_version_id: Some(base),
                seq_no: 2_u64.into(),
                version_id: next,
            }),
        )
        .mount(&fixture.platform)
        .await;
    Mock::given(method("POST"))
        .and(path(format!(
            "/api/catalog/projects/{PROJECT}/operations/publish"
        )))
        .respond_with(move |request: &MockRequest| {
            if !publish_ok {
                return ResponseTemplate::new(400).set_body_json(
                    CatalogError::InvalidArgument {
                        reason: "inert fixture failure".into(),
                    }
                    .envelope(Uuid::new_v4().to_string()),
                );
            }
            let request: PublishOperationRequest = serde_json::from_slice(&request.body).unwrap();
            ResponseTemplate::new(200).set_body_json(PublishOperationResponse::Published(
                OperationReceipt {
                    operation: request.operation,
                    publication: Publication {
                        commit_id: CommitId(Uuid::now_v7()),
                        parent_commit_id: request.publication.base_commit_id,
                    },
                },
            ))
        })
        .mount(&fixture.platform)
        .await;
}
fn writes(requests: &[MockRequest]) -> usize {
    requests
        .iter()
        .filter(|r| {
            r.url.path().starts_with("/writes/") || r.url.path().ends_with("/operations/publish")
        })
        .count()
}

#[tokio::test]
async fn add_column_publishes_schema_then_retains_configuration_and_old_revision() {
    let fixture = Fixture::new_with_remote_scandal().await;
    let original = fixture.named[1].clone();
    let id = original.sink.snapshot.reference.id.clone();
    let next = Uuid::now_v7();
    schemas(&fixture, logs_schema(), Some((next, column_schema()))).await;
    schema_publication(&fixture, next, true).await;
    let result = fixture
        .client
        .configure_log_resource_column(
            auth("delegate-a"),
            id.clone(),
            "attr_environment".into(),
            request(1),
        )
        .await;
    assert!(
        result.is_ok(),
        "column request failed; upstream paths: {:?}",
        fixture
            .platform
            .received_requests()
            .await
            .unwrap()
            .iter()
            .map(|r| (r.method.as_str(), r.url.path()))
            .collect::<Vec<_>>()
    );
    let result = result.unwrap();
    assert_eq!(result.sink_revision, SinkRevision(2.into()));
    assert_eq!(result.version_id, next);
    assert_eq!(result.columns.len(), 1);
    let saved = fixture.db.installation(scope()).named(id).await.unwrap();
    assert_eq!(
        saved.log_resource_columns,
        vec![ResourceStringPromotion {
            column_name: "attr_environment".into(),
            attribute_key: request(1).attribute_key
        }]
    );
    assert_eq!(
        saved.sink.snapshot.destinations[0].processing.processor,
        logs_processor_revision(&saved.log_resource_columns).unwrap()
    );
    assert_eq!(
        fixture
            .db
            .directory()
            .retained_named(original.sink.snapshot.reference.clone())
            .await
            .unwrap(),
        original
    );
    let requests = fixture.platform.received_requests().await.unwrap();
    assert_eq!(writes(&requests), 2);
    for request in requests.iter().filter(|r| {
        r.url.path().starts_with("/scans/")
            || r.url.path().starts_with("/writes/")
            || r.url.path().contains("/api/catalog/")
    }) {
        let expected = if request.url.path().starts_with("/scans/")
            || request.url.path().starts_with("/writes/")
        {
            "Bearer inert-delegate-a-scandal"
        } else {
            "Bearer delegate-a"
        };
        assert_eq!(
            request
                .headers
                .get("authorization")
                .unwrap()
                .to_str()
                .unwrap(),
            expected
        );
    }
}

#[tokio::test]
async fn compatible_column_adoption_and_exact_retry_do_not_publish_or_redefine_history() {
    let fixture = Fixture::new_with_remote_scandal().await;
    let id = fixture.named[1].sink.snapshot.reference.id.clone();
    schemas(&fixture, column_schema(), None).await;
    let first = fixture
        .client
        .configure_log_resource_column(
            auth("delegate-a"),
            id.clone(),
            "attr_environment".into(),
            request(1),
        )
        .await
        .unwrap();
    let retry = fixture
        .client
        .configure_log_resource_column(
            auth("delegate-a"),
            id.clone(),
            "attr_environment".into(),
            request(1),
        )
        .await
        .unwrap();
    assert_eq!(first, retry);
    let list = fixture
        .client
        .list_log_resource_columns(auth("delegate-a"), id.clone())
        .await
        .unwrap();
    assert_eq!(list, first);
    let mut changed = request(2);
    changed.attribute_key = "other.key".into();
    assert_eq!(
        error_status(
            fixture
                .client
                .configure_log_resource_column(
                    auth("delegate-a"),
                    id.clone(),
                    "attr_environment".into(),
                    changed
                )
                .await
        ),
        409
    );
    assert_eq!(
        error_status(
            fixture
                .client
                .configure_log_resource_column(
                    auth("delegate-a"),
                    id.clone(),
                    "attr_other".into(),
                    request(2)
                )
                .await
        ),
        409
    );
    assert_eq!(
        writes(&fixture.platform.received_requests().await.unwrap()),
        0
    );
    assert_eq!(
        fixture
            .db
            .installation(scope())
            .named(id)
            .await
            .unwrap()
            .sink
            .snapshot
            .reference
            .revision,
        SinkRevision(2.into())
    );
}

#[tokio::test]
async fn derived_column_name_cannot_be_adopted_or_redeclared_as_stored() {
    let fixture = Fixture::new_with_remote_scandal().await;
    schemas(&fixture, column_schema(), None).await;
    Mock::given(method("POST"))
        .and(path("/tables/describe"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            crate::schema_fixture::table_description(&column_schema(), &["attr_environment"]),
        ))
        .with_priority(1)
        .mount(&fixture.platform)
        .await;
    let id = fixture.named[1].sink.snapshot.reference.id.clone();
    assert_eq!(
        error_status(
            fixture
                .client
                .configure_log_resource_column(
                    auth("delegate-a"),
                    id.clone(),
                    "attr_environment".into(),
                    request(1),
                )
                .await
        ),
        409
    );
    assert_eq!(
        writes(&fixture.platform.received_requests().await.unwrap()),
        0
    );
    assert_eq!(
        fixture.db.installation(scope()).named(id).await.unwrap(),
        fixture.named[1]
    );
}

#[tokio::test]
async fn column_requests_conceal_missing_foreign_readable_but_not_writable_resources() {
    let fixture = Fixture::new_with_remote_scandal().await;
    let visible = fixture.named[2].sink.snapshot.reference.id.clone();
    for (token, id) in [
        (
            "delegate-a",
            fixture.named[0].sink.snapshot.reference.id.clone(),
        ),
        ("delegate-a", SinkId(Uuid::new_v4())),
        ("delegate-c", visible.clone()),
        ("delegate-b", visible.clone()),
    ] {
        assert_eq!(
            error_status(
                fixture
                    .client
                    .configure_log_resource_column(
                        auth(token),
                        id,
                        "attr_environment".into(),
                        request(1)
                    )
                    .await
            ),
            404
        );
    }
    assert_eq!(
        error_status(
            fixture
                .client
                .list_log_resource_columns(
                    auth("delegate-a"),
                    fixture.named[0].sink.snapshot.reference.id.clone()
                )
                .await
        ),
        404
    );
    assert_eq!(
        error_status(
            fixture
                .client
                .configure_log_resource_column(
                    auth("delegate-a"),
                    visible,
                    "severity_number".into(),
                    request(1)
                )
                .await
        ),
        400
    );
    assert_eq!(
        writes(&fixture.platform.received_requests().await.unwrap()),
        0
    );
    assert!(
        fixture
            .platform
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|r| r.url.path() != "/scans/plan")
    );
}

#[tokio::test]
async fn publication_failure_or_schema_conflict_never_advances_the_app_revision() {
    let fixture = Fixture::new_with_remote_scandal().await;
    let id = fixture.named[1].sink.snapshot.reference.id.clone();
    let next = Uuid::now_v7();
    schemas(&fixture, logs_schema(), Some((next, column_schema()))).await;
    schema_publication(&fixture, next, false).await;
    assert_eq!(
        error_status(
            fixture
                .client
                .configure_log_resource_column(
                    auth("delegate-a"),
                    id.clone(),
                    "attr_environment".into(),
                    request(1)
                )
                .await
        ),
        503
    );
    let unchanged = fixture
        .db
        .installation(scope())
        .named(id.clone())
        .await
        .unwrap();
    assert_eq!(unchanged, fixture.named[1]);
    drop(fixture);
    for (field, status) in [
        (Field::new("attr_environment", DataType::UInt64, true), 409),
        (
            Field::new("attr_environment", DataType::Utf8, true).with_metadata(HashMap::from([(
                "ARROW:extension:name".into(),
                "foreign.resource-string".into(),
            )])),
            503,
        ),
    ] {
        let fixture = Fixture::new_with_remote_scandal().await;
        let id = fixture.named[1].sink.snapshot.reference.id.clone();
        let unchanged = fixture.named[1].clone();
        let mut fields = logs_schema().fields().to_vec();
        fields.push(Arc::new(field));
        schemas(&fixture, Arc::new(Schema::new(fields)), None).await;
        assert_eq!(
            error_status(
                fixture
                    .client
                    .configure_log_resource_column(
                        auth("delegate-a"),
                        id.clone(),
                        "attr_environment".into(),
                        request(1)
                    )
                    .await
            ),
            status
        );
        assert_eq!(
            fixture.db.installation(scope()).named(id).await.unwrap(),
            unchanged
        );
    }
}

#[tokio::test]
async fn exact_definition_retry_rechecks_revoked_write_authority() {
    let fixture = Fixture::new_with_remote_scandal().await;
    let id = fixture.named[1].sink.snapshot.reference.id.clone();
    schemas(&fixture, column_schema(), None).await;
    fixture
        .client
        .configure_log_resource_column(
            auth("delegate-a"),
            id.clone(),
            "attr_environment".into(),
            request(1),
        )
        .await
        .unwrap();
    Mock::given(method("PUT"))
        .and(path("/api/authorization/permissions/check"))
        .and(header("authorization", "Bearer delegate-a"))
        .respond_with(ResponseTemplate::new(200).set_body_json(PermissionBatch {
            caller: VerifiedCaller::User(identity("delegate-a")),
            decisions: vec![PermissionDecision { allowed: false }],
        }))
        .with_priority(1)
        .mount(&fixture.platform)
        .await;
    assert_eq!(
        error_status(
            fixture
                .client
                .configure_log_resource_column(
                    auth("delegate-a"),
                    id.clone(),
                    "attr_environment".into(),
                    request(1)
                )
                .await
        ),
        404
    );
    assert_eq!(
        fixture
            .db
            .installation(scope())
            .named(id)
            .await
            .unwrap()
            .sink
            .snapshot
            .reference
            .revision,
        SinkRevision(2.into())
    );
    assert_eq!(
        writes(&fixture.platform.received_requests().await.unwrap()),
        0
    );
}

#[tokio::test]
async fn published_schema_then_state_cas_conflict_can_be_adopted_at_fresh_revision() {
    let fixture = Fixture::new_with_remote_scandal().await;
    let original = fixture.named[1].clone();
    let id = original.sink.snapshot.reference.id.clone();
    let table = original.sink.snapshot.destinations[0].table_id.0;
    let next = Uuid::now_v7();
    let published = CommitId(Uuid::now_v7());
    schemas(&fixture, logs_schema(), Some((next, column_schema()))).await;
    schema_publication(&fixture, next, true).await;
    let entered = Arc::new(Notify::new());
    let publish_entered = Arc::clone(&entered);
    Mock::given(method("POST"))
        .and(path(format!(
            "/api/catalog/projects/{PROJECT}/operations/publish"
        )))
        .respond_with(move |request: &MockRequest| {
            let request: PublishOperationRequest = serde_json::from_slice(&request.body).unwrap();
            publish_entered.notify_one();
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(500))
                .set_body_json(PublishOperationResponse::Published(OperationReceipt {
                    operation: request.operation,
                    publication: Publication {
                        commit_id: published,
                        parent_commit_id: request.publication.base_commit_id,
                    },
                }))
        })
        .with_priority(1)
        .mount(&fixture.platform)
        .await;
    let client = fixture.client.clone();
    let called_id = id.clone();
    let configure = tokio::spawn(async move {
        client
            .configure_log_resource_column(
                auth("delegate-a"),
                called_id,
                "attr_environment".into(),
                request(1),
            )
            .await
    });
    timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    let mut edited = original.clone();
    edited.name = "concurrent edit".into();
    let edited = fixture
        .db
        .installation(scope())
        .replace(edited)
        .await
        .unwrap();
    assert_eq!(error_status(configure.await.unwrap()), 409);
    assert_eq!(
        fixture
            .db
            .installation(scope())
            .named(id.clone())
            .await
            .unwrap(),
        edited
    );
    assert!(edited.log_resource_columns.is_empty());
    // The next request resolves the actual schema successor at a fresh published head.
    Mock::given(method("GET"))
        .and(path(format!(
            "/api/catalog/projects/{PROJECT}/branches/by-name"
        )))
        .respond_with(ResponseTemplate::new(200).set_body_json(Branch {
            branch_id: fixture.branch,
            created_at_micros: 1_i64.into(),
            deleted_at_micros: None,
            head_commit_id: published,
            last_branch_event_id: BranchEventId(Uuid::now_v7()),
            name: BranchName("main".into()),
        }))
        .with_priority(1)
        .mount(&fixture.platform)
        .await;
    Mock::given(method("POST"))
        .and(path(format!(
            "/api/catalog/projects/{PROJECT}/commits/{published}/namespace/resolve"
        )))
        .and(body_json(ResolvePathRequest {
            path: NamespacePath(vec![NamespaceSegment(
                original.logs_binding.as_ref().unwrap().path.clone(),
            )]),
        }))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(ResolvePathResponse {
                commit_id: published,
                resource: Some(ResourceState {
                    descriptor: ResourceDescriptor {
                        kind: ResourceKind("table".into()),
                        namespace_managed: false,
                        namespace_root: None,
                        resource_id: ResourceId(table),
                        service: ResourceServiceId("arbor".into()),
                    },
                    version_id: VersionId(next),
                }),
            }),
        )
        .mount(&fixture.platform)
        .await;
    let retried = fixture
        .client
        .configure_log_resource_column(
            auth("delegate-a"),
            id.clone(),
            "attr_environment".into(),
            request(2),
        )
        .await
        .unwrap();
    assert_eq!(retried.sink_revision, SinkRevision(3.into()));
    assert_eq!(retried.version_id, next);
    assert_eq!(
        fixture
            .db
            .installation(scope())
            .named(id)
            .await
            .unwrap()
            .name,
        "concurrent edit"
    );
    assert_eq!(
        writes(&fixture.platform.received_requests().await.unwrap()),
        2,
        "retry adopts schema without a second write"
    );
    assert_eq!(
        fixture
            .db
            .directory()
            .retained_named(original.sink.snapshot.reference)
            .await
            .unwrap()
            .log_resource_columns,
        vec![]
    );
}

#[tokio::test]
async fn same_sink_search_reaches_scandal_with_eight_searches_in_flight() {
    let fixture = Fixture::new_with_remote_scandal().await;
    schemas(&fixture, logs_schema(), None).await;
    let sink = &fixture.named[1].sink.snapshot;
    let table = &sink.destinations[0].table_id;
    // Hold the first eight searches inside the SDK scan, after sink visibility checks.
    let pending_scans = Mock::given(method("POST"))
        .and(path(format!("/api/tables/{table}/storage-binding")))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(60)))
        .with_priority(1)
        .up_to_n_times(8)
        .expect(8)
        .mount_as_scoped(&fixture.platform)
        .await;
    let search = || {
        fixture
            .client
            .search_logs(auth("delegate-a"), sink.reference.id.clone(), log_search())
    };
    let pending = futures::future::join_all((0..8).map(|_| search()));
    tokio::pin!(pending);
    tokio::select! {
        _ = &mut pending => panic!("searches returned before reaching the storage binding"),
        result = timeout(Duration::from_secs(5), pending_scans.wait_until_satisfied()) => {
            result.expect("eight searches should reach the storage binding concurrently");
        }
    }

    let result = search().await.unwrap();
    assert_eq!(result.table_id, table.0);
    assert_eq!(result.version_id, fixture.versions[1]);
    for id in [sink.reference.id.clone(), SinkId(Uuid::new_v4())] {
        assert_eq!(
            error_status(
                fixture
                    .client
                    .search_logs(auth("delegate-b"), id, log_search())
                    .await
            ),
            404
        );
    }
}

#[tokio::test]
async fn log_search_returns_retained_mapping_with_one_metadata_request_and_one_data_scan() {
    let fixture = Fixture::new_with_remote_scandal().await;
    schemas(&fixture, column_schema(), None).await;
    let id = fixture.named[1].sink.snapshot.reference.id.clone();
    let configured = fixture
        .client
        .configure_log_resource_column(
            auth("delegate-a"),
            id.clone(),
            "attr_environment".into(),
            request(1),
        )
        .await
        .unwrap();
    let before = fixture.platform.received_requests().await.unwrap().len();
    let mut search = log_search();
    search.resource_filters = Some(vec![LogResourceFilter {
        column_name: "attr_environment".into(),
        value: String::new(),
    }]);
    let result = fixture
        .client
        .search_logs(auth("delegate-a"), id, search)
        .await
        .unwrap();
    assert_eq!(result.sink_revision, configured.sink_revision);
    assert_eq!(result.resource_columns, configured.columns);
    assert_eq!(result.table_id, configured.table_id);
    assert_eq!(result.version_id, configured.version_id);
    assert!(result.rows.is_empty() && result.truncation.is_none());
    let requests = fixture.platform.received_requests().await.unwrap();
    let plans: Vec<_> = requests[before..]
        .iter()
        .filter(|r| r.url.path() == "/scans/plan")
        .collect();
    assert_eq!(plans.len(), 1, "one data scan after a schema description");
    let descriptions: Vec<_> = requests[before..]
        .iter()
        .filter(|r| r.url.path() == "/tables/describe")
        .collect();
    assert_eq!(descriptions.len(), 1);
    let metadata: DescribeTableRequest = serde_json::from_slice(&descriptions[0].body).unwrap();
    assert_eq!(metadata.table.version_id, fixture.versions[1]);
    let plan: PlanScanRequest = serde_json::from_slice(&plans[0].body).unwrap();
    assert_eq!(plan.scan.limit.map(u64::from), Some(2));
    assert!(
        plan.scan
            .columns
            .unwrap()
            .contains(&"attr_environment".into())
    );
    assert!(!result.http_columns_available);
}

#[tokio::test]
async fn log_search_refuses_missing_or_incompatible_configured_fields_even_without_rows() {
    for schema in [
        logs_schema(),
        {
            let mut fields = logs_schema().fields().to_vec();
            fields.push(Arc::new(Field::new(
                "attr_environment",
                DataType::UInt64,
                true,
            )));
            Arc::new(Schema::new(fields))
        },
        {
            let mut fields = logs_schema().fields().to_vec();
            fields.push(Arc::new(
                Field::new("attr_environment", DataType::Utf8, true).with_metadata(HashMap::from(
                    [(
                        "ARROW:extension:name".into(),
                        "foreign.resource-string".into(),
                    )],
                )),
            ));
            Arc::new(Schema::new(fields))
        },
    ] {
        let fixture = Fixture::new_with_remote_scandal().await;
        let mut named = fixture.named[1].clone();
        let id = named.sink.snapshot.reference.id.clone();
        named.log_resource_columns = vec![ResourceStringPromotion {
            column_name: "attr_environment".into(),
            attribute_key: request(1).attribute_key,
        }];
        named.sink.snapshot.destinations[0].processing.processor =
            logs_processor_revision(&named.log_resource_columns).unwrap();
        fixture
            .db
            .installation(scope())
            .replace(named)
            .await
            .unwrap();
        schemas(&fixture, schema, None).await;
        let mut search = log_search();
        search.resource_filters = Some(vec![LogResourceFilter {
            column_name: "attr_environment".into(),
            value: "prod".into(),
        }]);
        assert_eq!(
            error_status(
                fixture
                    .client
                    .search_logs(auth("delegate-a"), id, search)
                    .await
            ),
            503
        );
        let requests = fixture.platform.received_requests().await.unwrap();
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.url.path() == "/scans/plan")
                .count(),
            0
        );
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.url.path() == "/tables/describe")
                .count(),
            1
        );
        assert_eq!(writes(&requests), 0);
        let before_summary = requests.len();
        assert_eq!(
            error_status(
                fixture
                    .client
                    .summarize_logs(
                        auth("delegate-a"),
                        fixture.named[1].sink.snapshot.reference.id.clone(),
                        SummarizeLogsRequest {
                            start_time_unix_nano: 1_u64.into(),
                            end_time_unix_nano: 10_u64.into(),
                            service_name: None,
                            http_method: None,
                            http_status_code: None,
                            minimum_severity: None,
                            body_contains: None,
                            resource_filters: None,
                            attribute_filters: None,
                            trace_id: None,
                            span_id: None,
                            bucket_count: None,
                            exclude_own_facet_filter: None,
                        }
                    )
                    .await
            ),
            503
        );
        let requests = fixture.platform.received_requests().await.unwrap();
        let plans = requests[before_summary..]
            .iter()
            .filter(|request| request.url.path() == "/scans/plan")
            .collect::<Vec<_>>();
        assert_eq!(
            plans.len(),
            0,
            "invalid configuration must not plan summary data scans"
        );
        assert_eq!(
            requests[before_summary..]
                .iter()
                .filter(|r| r.url.path() == "/tables/describe")
                .count(),
            1
        );
        assert_eq!(writes(&requests), 0);
    }
}
