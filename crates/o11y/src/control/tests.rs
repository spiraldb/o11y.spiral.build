use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use o11y_api::objects::LogResourceFilter;
use o11y_api::{O11yClient, server};
use o11y_model::{ClientId, HttpColumnIds, InstallationScope, OrgId};
use spiral::TableSchema;
use spiral::api::apps::objects::{InstallationStatus, InstallationSummary, UserInstallation};
use spiral::api::authorization::objects::{
    CallerUserIdentity, DelegatedUserInfo, PermissionBatch, PermissionBatchRequest,
    PermissionDecision, VerifiedCaller, VerifiedCredentialInfo,
};
use spiral::api::catalog::objects::{
    Branch, BranchEventId, BranchId, BranchName, CommitId, NamespacePath, NamespaceSegment,
    ResolvePathRequest, ResolvePathResponse, ResourceDescriptor, ResourceId, ResourceKind,
    ResourceServiceId, ResourceState,
};
use spiral::api::scandal::objects::{
    ArrowSchema, FinalizeWriteRequest, PreparedWriteReceipt, ScanInfo, ScanPlan, ScandalError,
    SchemaChange, WriteBase,
};
use spiral::api::tables::objects::{
    ReadVersionResponse, SecretToken, SignedAccess, StorageAccess, StorageBinding, StorageMode,
};
use spiral::arrow_schema::{DataType, Field, Schema};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use url::Url;
use wiremock::{
    Mock, MockServer, Request as MockRequest, ResponseTemplate,
    matchers::{body_json, body_string_contains, header, method, path},
};

use super::*;
use crate::testing::Database;

const PROJECT: &str = "project_control";
fn scope() -> InstallationScope {
    InstallationScope {
        organization_id: OrgId::from("org_control"),
        installation_id: ClientId::from("inst_control"),
    }
}
fn identity(token: &str) -> CallerUserIdentity {
    CallerUserIdentity {
        user_id: format!("user_{token}"),
        organization_id: "org_control".into(),
    }
}
fn auth(token: &str) -> AuthHeader {
    AuthHeader::new(format!("Bearer {token}"))
}
fn error_status<T>(result: ApiResult<T>) -> u16 {
    match result {
        Err(CallError::Service(value)) => value.status(),
        _ => panic!("expected generated service error"),
    }
}

struct Fixture {
    _database: Database,
    platform: MockServer,
    db: PostgresSinkDatabase,
    backend: Arc<ControlPlane>,
    client: O11yClient,
    server: JoinHandle<()>,
    named: Vec<NamedSink>,
    versions: Vec<Uuid>,
    commit: CommitId,
    branch: BranchId,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}
impl Fixture {
    async fn new() -> Self {
        Self::with_remote_scandal(false).await
    }
    async fn new_with_remote_scandal() -> Self {
        Self::with_remote_scandal(true).await
    }
    async fn with_http_columns() -> Self {
        let mut fields = logs_schema().fields().to_vec();
        fields.extend([
            Arc::new(Field::new(HTTP_METHOD_COLUMN, DataType::Utf8, true)),
            Arc::new(Field::new(HTTP_STATUS_COLUMN, DataType::Int64, true)),
        ]);
        let schema = Schema::new(fields);
        let description = crate::schema_fixture::table_description(
            &schema,
            &[HTTP_METHOD_COLUMN, HTTP_STATUS_COLUMN],
        );
        let accepted =
            http_log_column_ids(&TableSchema::from_description(description.clone()).unwrap())
                .unwrap();
        let fixture = Self::with_options(true, Some(accepted)).await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .and(body_string_contains("subject_token=delegate-a&"))
            .and(body_string_contains("resource=https%3A%2F%2Fscandal.spiraldb.dev&resource="))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token": "inert-delegate-a-scandal", "token_type": "Bearer", "expires_in": 900,
            })))
            .mount(&fixture.platform)
            .await;
        Mock::given(method("POST"))
            .and(path("/tables/describe"))
            .respond_with(ResponseTemplate::new(200).set_body_json(description))
            .mount(&fixture.platform)
            .await;
        Mock::given(method("POST"))
            .and(path("/writes/finalize"))
            .respond_with(|request: &wiremock::Request| {
                let request: FinalizeWriteRequest = serde_json::from_slice(&request.body).unwrap();
                let WriteBase::Edit(edit) = request.base else {
                    panic!("expected edit")
                };
                ResponseTemplate::new(200).set_body_json(PreparedWriteReceipt {
                    resource_id: request.table.table_id,
                    base_version: Some(edit.version_id),
                    version_id: edit.version_id,
                    sequence: 1_u64.into(),
                })
            })
            .mount(&fixture.platform)
            .await;
        Mock::given(method("POST"))
            .and(path("/scans/plan"))
            .respond_with(ResponseTemplate::new(200).set_body_json(ScanPlan {
                info: ScanInfo {
                    schema: ArrowSchema::from_schema(&schema).unwrap(),
                    final_schema: None,
                    source_fields: None,
                    filter_clauses: vec![],
                    write_layout: None,
                    statistics: None,
                },
                splits: vec![],
                metrics: None,
            }))
            .mount(&fixture.platform)
            .await;
        for named in &fixture.named {
            let table = &named.sink.snapshot.destinations[0].table_id;
            Mock::given(method("POST"))
                .and(path(format!("/api/tables/{table}/storage-binding")))
                .respond_with(ResponseTemplate::new(200).set_body_json(StorageBinding {
                    root_uri: "spfsu://fixture/".into(),
                    mode: StorageMode::ReadWrite,
                    expires_at: u64::MAX.into(),
                    access: StorageAccess::Signed(SignedAccess {
                        endpoint: String::new(),
                        token: SecretToken("inert-fixture-capability".into()),
                        direct_read: None,
                    }),
                }))
                .mount(&fixture.platform)
                .await;
        }
        fixture
    }
    async fn with_remote_scandal(remote_scandal: bool) -> Self {
        Self::with_options(remote_scandal, None).await
    }
    async fn with_options(remote_scandal: bool, http_column_ids: Option<HttpColumnIds>) -> Self {
        let database = Database::start().await;
        let db = PostgresSinkDatabase::open(database.client().await)
            .await
            .unwrap();
        let platform = MockServer::start().await;
        for token in ["delegate-a", "delegate-b", "delegate-c"] {
            Mock::given(method("PUT"))
                .and(path("/api/authorization/credential/verify"))
                .and(header("authorization", format!("Bearer {token}")))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(VerifiedCredentialInfo {
                        browser_origins: vec![],
                        caller: VerifiedCaller::User(identity(token)),
                        delegation: Some(DelegatedUserInfo {
                            actor: None,
                            client_id: "client_control".into(),
                            scopes: "catalog:read tables:read tables:write".into(),
                            user: identity(token),
                        }),
                        expires_at: (SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .unwrap()
                            .as_secs()
                            + 300)
                            .into(),
                        restricted: true,
                    }),
                )
                .mount(&platform)
                .await;
            Mock::given(method("GET"))
                .and(path("/api/apps/user/installation"))
                .and(header("authorization", format!("Bearer {token}")))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(UserInstallation {
                        configuration_url: None,
                        installation: Some(InstallationSummary {
                            api_url: platform.uri(),
                            application_id: "client_control".into(),
                            approved_all_projects: Some(false),
                            approved_scopes: vec!["tables:read".into(), "tables:write".into()],
                            id: if token == "delegate-c" {
                                "inst_other"
                            } else {
                                "inst_control"
                            }
                            .into(),
                            organization_id: "org_control".into(),
                            requested_scopes: vec![],
                            status: InstallationStatus::Active,
                        }),
                    }),
                )
                .mount(&platform)
                .await;
            Mock::given(method("PUT"))
                .and(path("/api/authorization/permissions/check"))
                .and(header("authorization", format!("Bearer {token}")))
                .and(body_json(PermissionBatchRequest {
                    permission: "table:write".into(),
                    resource_ids: vec![PROJECT.into()],
                }))
                .respond_with(ResponseTemplate::new(200).set_body_json(PermissionBatch {
                    caller: VerifiedCaller::User(identity(token)),
                    decisions: vec![PermissionDecision {
                        allowed: token == "delegate-a",
                    }],
                }))
                .mount(&platform)
                .await;
        }
        let commit = CommitId(Uuid::now_v7());
        let branch = BranchId(Uuid::now_v7());
        Mock::given(method("GET"))
            .and(path(format!(
                "/api/catalog/projects/{PROJECT}/branches/by-name"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(Branch {
                branch_id: branch,
                created_at_micros: 1_i64.into(),
                deleted_at_micros: None,
                head_commit_id: commit,
                last_branch_event_id: BranchEventId(Uuid::now_v7()),
                name: BranchName("main".into()),
            }))
            .mount(&platform)
            .await;
        let mut named = Vec::new();
        let mut versions = Vec::new();
        for index in 1..=3_u128 {
            let id = SinkId(Uuid::from_u128(index));
            let table = TableId(Uuid::new_v4());
            let version = Uuid::new_v4();
            let locator = format!("logs_{index}");
            let value = NamedSink {
                http_column_ids,
                log_resource_columns: vec![],
                traces_binding: None,
                metrics_binding: None,
                name: format!("sink-{index}"),
                logs_binding: Some(LogsBinding::new(PROJECT, "main", locator.clone()).unwrap()),
                sink: CurrentSink {
                    lifecycle: SinkLifecycle::Active,
                    snapshot: SinkSnapshot {
                        version: ContractVersion::V1,
                        reference: SinkReference {
                            id: id.clone(),
                            revision: SinkRevision(1.into()),
                        },
                        installation: scope(),
                        destinations: vec![SignalDestination {
                            signal: Signal::Logs,
                            table_id: table.clone(),
                            processing: ProcessingRevision {
                                schema: Uuid::new_v4(),
                                processor: Uuid::new_v4(),
                            },
                        }],
                        allowed_producer_ids: vec![],
                    },
                },
            };
            db.installation(scope())
                .create(value.clone())
                .await
                .unwrap();
            Mock::given(method("POST"))
                .and(path(format!(
                    "/api/catalog/projects/{PROJECT}/commits/{commit}/namespace/resolve"
                )))
                .and(body_json(ResolvePathRequest {
                    path: NamespacePath(vec![NamespaceSegment(locator)]),
                }))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(ResolvePathResponse {
                        commit_id: commit,
                        resource: Some(ResourceState {
                            descriptor: ResourceDescriptor {
                                kind: ResourceKind("table".into()),
                                namespace_managed: false,
                                namespace_root: None,
                                resource_id: ResourceId(table.0),
                                service: ResourceServiceId("arbor".into()),
                            },
                            version_id: VersionId(version),
                        }),
                    }),
                )
                .mount(&platform)
                .await;
            for token in ["delegate-a", "delegate-b"] {
                let visible = if token == "delegate-a" {
                    index != 1
                } else {
                    index != 2
                };
                let response = if visible {
                    ResponseTemplate::new(200).set_body_json(ReadVersionResponse {
                        parent_version_id: None,
                        project_id: PROJECT.into(),
                        root_uri: "s3://fixture/root".into(),
                        seq_no: 1_u64.into(),
                    })
                } else {
                    ResponseTemplate::new(404)
                };
                Mock::given(method("GET"))
                    .and(path(format!("/api/tables/{table}/versions/{version}")))
                    .and(header("authorization", format!("Bearer {token}")))
                    .respond_with(response)
                    .mount(&platform)
                    .await;
            }
            named.push(value);
            versions.push(version);
        }
        let authenticator = DelegatedAuthenticator::new(
            ClientId::from("client_control"),
            Url::parse(&platform.uri()).unwrap(),
            Url::parse(&platform.uri()).unwrap(),
            remote_scandal.then(|| Url::parse(&platform.uri()).unwrap()),
        )
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let backend = Arc::new(ControlPlane::new(authenticator, db.clone()));
        let service = backend.clone();
        let server = tokio::spawn(async move {
            axum::serve(listener, server::router(service))
                .await
                .unwrap()
        });
        Self {
            _database: database,
            platform,
            db,
            backend,
            client: O11yClient::new(&format!("http://{address}")).unwrap(),
            server,
            named,
            versions,
            commit,
            branch,
        }
    }
}

#[tokio::test]
async fn generated_clients_filter_authority_before_pagination_and_conceal_hidden_resources() {
    let fixture = Fixture::new().await;
    let first = fixture
        .client
        .list_sinks(
            auth("delegate-a"),
            ListSinksRequest {
                page_size: Some(1),
                page_token: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        first.sinks.iter().map(|v| v.id.clone()).collect::<Vec<_>>(),
        [fixture.named[1].sink.snapshot.reference.id.clone()]
    );
    assert_eq!(first.next_page_token, Some(first.sinks[0].id.to_string()));
    let second = fixture
        .client
        .list_sinks(
            auth("delegate-a"),
            ListSinksRequest {
                page_size: Some(1),
                page_token: first.next_page_token,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        second.sinks[0].id,
        fixture.named[2].sink.snapshot.reference.id
    );
    assert!(second.next_page_token.is_none());
    let other = fixture
        .client
        .list_sinks(
            auth("delegate-b"),
            ListSinksRequest {
                page_size: Some(100),
                page_token: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        other
            .sinks
            .iter()
            .map(|v| v.name.as_str())
            .collect::<Vec<_>>(),
        ["sink-1", "sink-3"]
    );
    assert_eq!(
        error_status(
            fixture
                .client
                .get_sink(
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
                .get_sink(auth("delegate-a"), SinkId(Uuid::new_v4()))
                .await
        ),
        404
    );
    assert_eq!(
        error_status(
            fixture
                .client
                .list_sinks(
                    auth("delegate-a"),
                    ListSinksRequest {
                        page_size: Some(1),
                        page_token: Some(fixture.named[0].sink.snapshot.reference.id.to_string())
                    }
                )
                .await
        ),
        404
    );
    let requests = fixture.platform.received_requests().await.unwrap();
    assert!(
        requests
            .iter()
            .all(|request| request
                .headers
                .get("authorization")
                .is_some_and(|header| matches!(
                    header.to_str().unwrap(),
                    "Bearer delegate-a" | "Bearer delegate-b"
                )))
    );
}

#[tokio::test]
async fn updates_check_old_destination_then_cas_and_retain_old_configuration() {
    let fixture = Fixture::with_http_columns().await;
    let original = fixture.named[1].clone();
    let id = original.sink.snapshot.reference.id.clone();
    let update = |name: &str| UpdateSinkRequest {
        expected_revision: SinkRevision(1.into()),
        name: name.into(),
        allowed_producer_ids: vec!["work_collector".into()],
        lifecycle: EditableSinkLifecycle::Suspended,
    };
    let (one, two) = tokio::join!(
        fixture
            .client
            .update_sink(auth("delegate-a"), id.clone(), update("first")),
        fixture
            .client
            .update_sink(auth("delegate-a"), id.clone(), update("second"))
    );
    assert_eq!(
        usize::from(one.is_ok()) + usize::from(two.is_ok()),
        1,
        "one={one:?}, two={two:?}, paths={:?}",
        fixture
            .platform
            .received_requests()
            .await
            .unwrap()
            .iter()
            .map(|request| request.url.path())
            .collect::<Vec<_>>()
    );
    assert_eq!(error_status(if one.is_err() { one } else { two }), 409);
    let requests = fixture.platform.received_requests().await.unwrap();
    let plans = requests
        .iter()
        .filter(|request| request.url.path() == "/writes/finalize")
        .collect::<Vec<_>>();
    assert!(!plans.is_empty());
    let metadata_request_count = plans.len();
    for request in plans {
        assert_eq!(
            request.headers.get("authorization").unwrap(),
            "Bearer inert-delegate-a-scandal"
        );
        let request: FinalizeWriteRequest = serde_json::from_slice(&request.body).unwrap();
        let WriteBase::Edit(edit) = request.base else {
            panic!("expected edit")
        };
        let expected = edit
            .schema_changes
            .unwrap()
            .into_iter()
            .map(|change| match change {
                SchemaChange::AddDerivedColumn(value) => value,
                _ => panic!("expected canonical declaration"),
            })
            .collect::<Vec<_>>();
        assert_eq!(
            expected
                .iter()
                .map(|value| value.name.as_str())
                .collect::<Vec<_>>(),
            [HTTP_METHOD_COLUMN, HTTP_STATUS_COLUMN]
        );
    }
    assert!(
        !requests
            .iter()
            .any(|request| request.url.path() == "/writes/append"
                || request.url.path().ends_with("/operations/publish")),
        "an unchanged declaration must not publish a new Table version"
    );
    let current = fixture
        .db
        .installation(scope())
        .named(id.clone())
        .await
        .unwrap();
    assert_eq!(
        current.sink.snapshot.reference.revision,
        SinkRevision(2.into())
    );
    assert_eq!(current.sink.lifecycle, SinkLifecycle::Suspended);
    assert_eq!(current.logs_binding, original.logs_binding);
    assert_eq!(current.http_column_ids, original.http_column_ids);
    assert_eq!(
        current.sink.snapshot.destinations,
        original.sink.snapshot.destinations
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
    let denied = fixture
        .client
        .update_sink(
            auth("delegate-b"),
            fixture.named[2].sink.snapshot.reference.id.clone(),
            update("denied"),
        )
        .await;
    assert_eq!(error_status(denied), 404);
    assert_eq!(
        fixture
            .platform
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|request| request.url.path() == "/writes/finalize")
            .count(),
        metadata_request_count,
        "a denied update must not inspect the Table schema"
    );
    assert_eq!(
        fixture
            .db
            .installation(scope())
            .named(fixture.named[2].sink.snapshot.reference.id.clone())
            .await
            .unwrap()
            .sink
            .snapshot
            .reference
            .revision,
        SinkRevision(1.into())
    );
    fixture
        .db
        .installation(scope())
        .set_lifecycle(current.sink.snapshot.reference, SinkLifecycle::Deleted)
        .await
        .unwrap();
    assert_eq!(
        error_status(fixture.client.get_sink(auth("delegate-a"), id).await),
        404
    );
}

#[tokio::test]
async fn dependency_failure_never_returns_a_falsely_complete_page_or_mutates_state() {
    let fixture = Fixture::new().await;
    let table = fixture.named[2].sink.snapshot.destinations[0]
        .table_id
        .clone();
    Mock::given(method("GET"))
        .and(path(format!(
            "/api/tables/{table}/versions/{}",
            fixture.versions[2]
        )))
        .and(header("authorization", "Bearer delegate-a"))
        .respond_with(ResponseTemplate::new(503).set_body_string("private dependency diagnostic"))
        .with_priority(1)
        .mount(&fixture.platform)
        .await;
    assert_eq!(
        error_status(
            fixture
                .client
                .list_sinks(
                    auth("delegate-a"),
                    ListSinksRequest {
                        page_size: Some(100),
                        page_token: None
                    }
                )
                .await
        ),
        503
    );
    let invalid = fixture
        .client
        .update_sink(
            auth("delegate-a"),
            fixture.named[1].sink.snapshot.reference.id.clone(),
            UpdateSinkRequest {
                expected_revision: SinkRevision(1.into()),
                name: "new name".into(),
                allowed_producer_ids: vec!["work_duplicate".into(), "work_duplicate".into()],
                lifecycle: EditableSinkLifecycle::Active,
            },
        )
        .await;
    assert_eq!(error_status(invalid), 400);
    assert_eq!(
        fixture
            .db
            .installation(scope())
            .named(fixture.named[1].sink.snapshot.reference.id.clone())
            .await
            .unwrap()
            .sink
            .snapshot
            .reference
            .revision,
        SinkRevision(1.into())
    );
    let id = fixture.named[1].sink.snapshot.reference.id.clone();
    fixture
        ._database
        .client()
        .await
        .execute(
            "UPDATE o11y_state_sink_revisions SET payload=$2 WHERE sink_id=$1 AND revision=1",
            &[&id.0, &b"invalid persisted configuration".to_vec()],
        )
        .await
        .unwrap();
    assert_eq!(
        error_status(fixture.client.get_sink(auth("delegate-a"), id).await),
        503
    );
}

#[tokio::test]
async fn creation_retries_compare_authorized_configuration_and_foreign_ids_stay_hidden() {
    let fixture = Fixture::new().await;
    let existing = &fixture.named[1];
    let id = existing.sink.snapshot.reference.id.clone();
    let request = CreateSinkRequest {
        name: existing.name.clone(),
        project_id: PROJECT.into(),
        allowed_producer_ids: vec![],
    };
    let retry = fixture
        .client
        .create_sink(auth("delegate-a"), id.clone(), request.clone())
        .await
        .unwrap();
    assert_eq!(
        retry.logs_table_id,
        existing.sink.snapshot.destinations[0].table_id.0
    );
    assert_eq!(retry.revision, SinkRevision(1.into()));
    let mut changed = request.clone();
    changed.name = "different creation parameters".into();
    assert_eq!(
        error_status(
            fixture
                .client
                .create_sink(auth("delegate-a"), id, changed)
                .await
        ),
        409
    );
    let mut foreign = fixture.named[2].clone();
    foreign.sink.snapshot.reference.id = SinkId(Uuid::new_v4());
    foreign.sink.snapshot.installation.installation_id = ClientId::from("inst_other");
    fixture
        .db
        .installation(foreign.sink.snapshot.installation.clone())
        .create(foreign.clone())
        .await
        .unwrap();
    let before = fixture
        .platform
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path().contains("/api/catalog/"))
        .count();
    assert_eq!(
        error_status(
            fixture
                .client
                .create_sink(
                    auth("delegate-a"),
                    foreign.sink.snapshot.reference.id,
                    request
                )
                .await
        ),
        404
    );
    let after = fixture
        .platform
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path().contains("/api/catalog/"))
        .count();
    assert_eq!(
        before, after,
        "foreign sink collision must not touch another Table"
    );
    let mut legacy = fixture.named[2].clone();
    legacy.sink.snapshot.reference.id = SinkId(Uuid::new_v4());
    legacy.logs_binding = None;
    fixture
        .db
        .installation(scope())
        .create(legacy.clone())
        .await
        .unwrap();
    assert_eq!(
        error_status(
            fixture
                .client
                .get_sink(auth("delegate-a"), legacy.sink.snapshot.reference.id)
                .await
        ),
        404
    );
}

#[tokio::test]
async fn trace_enable_retries_preserve_logs_and_recheck_every_destination() {
    let fixture = Fixture::new().await;
    let mut named = fixture.named[1].clone();
    let id = named.sink.snapshot.reference.id.clone();
    let logs_destination = named.sink.snapshot.destinations[0].clone();
    // Store a completed enable operation with a distinct Table; every SDK read remains delegated.
    let traces = fixture.named[2].sink.snapshot.destinations[0].clone();
    named.traces_binding = fixture.named[2].logs_binding.clone();
    named.sink.snapshot.destinations.push(SignalDestination {
        signal: Signal::Traces,
        table_id: traces.table_id.clone(),
        processing: ProcessingRevision {
            schema: TRACES_SCHEMA_V1,
            processor: TRACES_PROCESSOR_V1,
        },
    });
    let enabled = fixture
        .db
        .installation(scope())
        .replace(named)
        .await
        .unwrap();
    for revision in [1, 2] {
        let result = fixture
            .client
            .enable_traces(
                auth("delegate-a"),
                id.clone(),
                EnableTracesRequest {
                    expected_revision: SinkRevision(revision.into()),
                },
            )
            .await
            .unwrap();
        assert_eq!(result.revision, SinkRevision(2.into()));
        assert_eq!(result.logs_table_id, logs_destination.table_id.0);
        assert_eq!(result.traces.unwrap().table_id, traces.table_id.0);
    }
    // A current editable revision does not let an old retry overwrite a subsequent edit.
    let mut edited = enabled.clone();
    edited.name = "updated after enable".into();
    fixture
        .db
        .installation(scope())
        .replace(edited)
        .await
        .unwrap();
    assert_eq!(
        error_status(
            fixture
                .client
                .enable_traces(
                    auth("delegate-a"),
                    id.clone(),
                    EnableTracesRequest {
                        expected_revision: SinkRevision(1.into())
                    }
                )
                .await
        ),
        409
    );
    // Remove access to the trace destination. Neither config nor trace lookup may expose it.
    Mock::given(method("GET"))
        .and(path(format!(
            "/api/tables/{}/versions/{}",
            traces.table_id, fixture.versions[2]
        )))
        .and(header("authorization", "Bearer delegate-a"))
        .respond_with(ResponseTemplate::new(404))
        .with_priority(1)
        .mount(&fixture.platform)
        .await;
    assert_eq!(
        error_status(
            fixture
                .client
                .get_sink(auth("delegate-a"), id.clone())
                .await
        ),
        404
    );
    assert_eq!(
        error_status(
            fixture
                .client
                .lookup_trace(
                    auth("delegate-a"),
                    id,
                    LookupTraceRequest {
                        trace_id: "0123456789abcdef0123456789abcdef".into(),
                        limit: Some(1)
                    }
                )
                .await
        ),
        404
    );
    assert_eq!(
        fixture
            .db
            .installation(scope())
            .named(enabled.sink.snapshot.reference.id.clone())
            .await
            .unwrap()
            .sink
            .snapshot
            .destinations[0],
        logs_destination
    );
}

#[test]
fn trace_lookup_ids_are_exact_nonzero_binary_ids() {
    assert_eq!(
        parse_trace_id("0123456789ABCDEF0123456789abcdef").unwrap(),
        [
            1, 35, 69, 103, 137, 171, 205, 239, 1, 35, 69, 103, 137, 171, 205, 239
        ]
    );
    for value in [
        "0".repeat(32),
        "f".repeat(31),
        "g".repeat(32),
        "é".repeat(16),
    ] {
        assert!(matches!(
            parse_trace_id(&value),
            Err(O11yError::InvalidArgument {})
        ));
    }
}

#[path = "metrics_tests.rs"]
mod metrics_tests;

fn log_search() -> SearchLogsRequest {
    SearchLogsRequest {
        start_time_unix_nano: 1_u64.into(),
        end_time_unix_nano: 10_u64.into(),
        service_name: None,
        http_method: None,
        http_status_code: None,
        minimum_severity: None,
        body_contains: None,
        resource_filters: None,
        attribute_filters: None,
        attribute_columns: None,
        trace_id: None,
        span_id: None,
        limit: Some(1),
    }
}

#[test]
fn log_correlation_preserves_exact_binary_ids_and_literal_context() {
    let mut request = log_search();
    request.trace_id = Some("0123456789ABCDEF0123456789abcdef".into());
    request.span_id = Some("0123456789ABCDEF".into());
    request.service_name = Some(" checkout_%\\雪 ".into());
    request.http_method = Some("GET".into());
    request.http_status_code = Some(200_i64.into());
    request.body_contains = Some("%_'\\雪".into());
    let native = log_request(request).unwrap();
    assert_eq!(
        native.trace_id,
        Some([
            1, 35, 69, 103, 137, 171, 205, 239, 1, 35, 69, 103, 137, 171, 205, 239
        ])
    );
    assert_eq!(native.span_id, Some([1, 35, 69, 103, 137, 171, 205, 239]));
    assert_eq!(native.http_method.as_deref(), Some("GET"));
    assert_eq!(native.http_status_code, Some(200));
    assert_eq!(native.service_name.as_deref(), Some(" checkout_%\\雪 "));
    assert_eq!(native.body_contains.as_deref(), Some("%_'\\雪"));
    let native = log_request(log_search()).unwrap();
    assert!(native.trace_id.is_none() && native.span_id.is_none());
    let mut request = log_search();
    request.service_name = Some(String::new());
    assert_eq!(
        log_request(request).unwrap().service_name.as_deref(),
        Some("")
    );
}

#[tokio::test]
async fn generated_log_correlation_rejects_invalid_ids_before_platform_access_and_conceals_valid_denials()
 {
    let fixture = Fixture::new().await;
    let hidden = fixture.named[0].sink.snapshot.reference.id.clone();
    for (trace, span) in [
        (Some(""), None),
        (Some("00000000000000000000000000000000"), None),
        (Some("0123456789abcdef"), None),
        (Some("0123456789abcdef0123456789abcdef "), None),
        (Some("zz23456789abcdef0123456789abcdef"), None),
        (None, Some("0123456789abcdef")),
        (
            Some("0123456789abcdef0123456789abcdef"),
            Some("0000000000000000"),
        ),
        (
            Some("0123456789abcdef0123456789abcdef"),
            Some("0123456789abcdef00"),
        ),
        (
            Some("0123456789abcdef0123456789abcdef"),
            Some("0123456789abcde雪"),
        ),
    ] {
        let mut request = log_search();
        request.trace_id = trace.map(str::to_owned);
        request.span_id = span.map(str::to_owned);
        assert_eq!(
            error_status(
                fixture
                    .client
                    .search_logs(auth("delegate-a"), hidden.clone(), request)
                    .await
            ),
            400
        );
    }
    assert!(
        fixture
            .platform
            .received_requests()
            .await
            .unwrap()
            .is_empty()
    );
    for id in [hidden, SinkId(Uuid::new_v4())] {
        let mut request = log_search();
        request.trace_id = Some("0123456789ABCDEF0123456789abcdef".into());
        request.span_id = Some("0123456789ABCDEF".into());
        assert_eq!(
            error_status(
                fixture
                    .client
                    .search_logs(auth("delegate-a"), id, request)
                    .await
            ),
            404
        );
    }
}

#[tokio::test]
async fn generated_log_summary_rejects_invalid_requests_before_platform_access_and_conceals_denials()
 {
    let fixture = Fixture::new().await;
    let hidden = fixture.named[0].sink.snapshot.reference.id.clone();
    let summary = || SummarizeLogsRequest {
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
    };
    for change in [
        (|r: &mut SummarizeLogsRequest| r.bucket_count = Some(0)) as fn(&mut SummarizeLogsRequest),
        |r| r.bucket_count = Some(241),
        |r| r.end_time_unix_nano = 1_u64.into(),
        |r| r.span_id = Some("0123456789abcdef".into()),
        |r| r.body_contains = Some(String::new()),
    ] {
        let mut request = summary();
        change(&mut request);
        assert_eq!(
            error_status(
                fixture
                    .client
                    .summarize_logs(auth("delegate-a"), hidden.clone(), request)
                    .await
            ),
            400
        );
    }
    assert!(
        fixture
            .platform
            .received_requests()
            .await
            .unwrap()
            .is_empty()
    );
    for id in [hidden, SinkId(Uuid::new_v4())] {
        assert_eq!(
            error_status(
                fixture
                    .client
                    .summarize_logs(auth("delegate-a"), id, summary())
                    .await
            ),
            404
        );
    }
}

#[test]
fn resource_filter_wire_values_preserve_empty_whitespace_and_literal_syntax() {
    let mut request = log_search();
    request.resource_filters = Some(vec![
        LogResourceFilter {
            column_name: "attr_environment".into(),
            value: String::new(),
        },
        LogResourceFilter {
            column_name: "attr_region".into(),
            value: " 雪_%'\\\" ".into(),
        },
    ]);
    let native = log_request(request.clone()).unwrap();
    let wire = request.resource_filters.unwrap();
    assert_eq!(native.resource_filters.len(), wire.len());
    for (native, wire) in native.resource_filters.iter().zip(&wire) {
        assert_eq!(native.column_name, wire.column_name);
        assert_eq!(native.value, wire.value);
    }
    assert!(
        log_request(log_search())
            .unwrap()
            .resource_filters
            .is_empty()
    );
}

#[tokio::test]
async fn generated_resource_filters_validate_bounds_before_access_and_conceal_unknown_names() {
    let fixture = Fixture::new().await;
    let filter = |name: &str, value: &str| LogResourceFilter {
        column_name: name.into(),
        value: value.into(),
    };
    for filters in [
        vec![filter("body_text", "prod")],
        vec![filter("attr_environment", &"é".repeat(513))],
        vec![
            filter("attr_environment", "a"),
            filter("attr_environment", "b"),
        ],
        (0..17)
            .map(|index| filter(&format!("attr_key{index}"), "a"))
            .collect(),
    ] {
        let mut request = log_search();
        request.resource_filters = Some(filters);
        assert_eq!(
            error_status(
                fixture
                    .client
                    .search_logs(
                        auth("delegate-a"),
                        fixture.named[0].sink.snapshot.reference.id.clone(),
                        request,
                    )
                    .await
            ),
            400,
        );
    }
    assert!(
        fixture
            .platform
            .received_requests()
            .await
            .unwrap()
            .is_empty()
    );
    for (id, expected) in [
        (fixture.named[0].sink.snapshot.reference.id.clone(), 404),
        (SinkId(Uuid::new_v4()), 404),
        (fixture.named[1].sink.snapshot.reference.id.clone(), 400),
    ] {
        let mut request = log_search();
        request.resource_filters = Some(vec![filter("attr_unknown", "")]);
        assert_eq!(
            error_status(
                fixture
                    .client
                    .search_logs(auth("delegate-a"), id, request)
                    .await
            ),
            expected,
        );
    }
    assert!(
        !fixture
            .platform
            .received_requests()
            .await
            .unwrap()
            .iter()
            .any(|request| request.url.path().ends_with("/scans/plan"))
    );
}

#[tokio::test]
async fn log_deadline_covers_authentication_and_visibility() {
    for during_authentication in [true, false] {
        let fixture = Fixture::new().await;
        let sink = fixture.named[1].sink.snapshot.reference.id.clone();
        let delayed = if during_authentication {
            Mock::given(method("PUT")).and(path("/api/authorization/credential/verify"))
        } else {
            Mock::given(method("GET")).and(path(format!(
                "/api/tables/{}/versions/{}",
                fixture.named[1].sink.snapshot.destinations[0].table_id, fixture.versions[1]
            )))
        };
        let reached = Arc::new(Notify::new());
        let observed = Arc::clone(&reached);
        delayed
            .respond_with(move |_: &MockRequest| {
                observed.notify_one();
                ResponseTemplate::new(503).set_delay(Duration::from_secs(5))
            })
            .with_priority(1)
            .mount(&fixture.platform)
            .await;
        let mut request = log_request(log_search()).unwrap();
        request.deadline = Instant::now() + Duration::from_secs(1);
        let backend = Arc::clone(&fixture.backend);
        let selected = sink.clone();
        let task = tokio::spawn(async move {
            backend
                .search_logs_with_deadline(auth("delegate-a"), selected, request)
                .await
        });
        if timeout(Duration::from_secs(2), reached.notified())
            .await
            .is_err()
        {
            let paths: Vec<_> = fixture
                .platform
                .received_requests()
                .await
                .unwrap()
                .iter()
                .map(|request| request.url.path().to_owned())
                .collect();
            panic!(
                "stalled phase not reached (authentication={during_authentication}); paths={paths:?}"
            );
        }
        let outcome = timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(outcome, Err(O11yError::DeadlineExceeded {})));
    }
}

#[path = "log_columns_tests.rs"]
mod log_columns_tests;
#[path = "opaque_schema_tests.rs"]
mod opaque_schema_tests;

#[path = "alert_rules_tests.rs"]
mod alert_rules_tests;

#[path = "log_otlp_tests.rs"]
mod log_otlp_tests;

#[tokio::test]
async fn restrictive_updates_do_not_depend_on_http_column_reconciliation() {
    for status in [400, 503] {
        for suspend in [true, false] {
            let fixture = Fixture::with_http_columns().await;
            let mut named = fixture.named[1].clone();
            named.sink.snapshot.allowed_producer_ids = vec![
                WorkloadId::from("work_keep"),
                WorkloadId::from("work_revoke"),
            ];
            let named = fixture
                .db
                .installation(scope())
                .replace(named)
                .await
                .unwrap();
            Mock::given(method("POST"))
                .and(path("/writes/finalize"))
                .respond_with(
                    ResponseTemplate::new(status).set_body_json(
                        ScandalError::InvalidArgument {
                            message: "conflicting recipe or unavailable host".into(),
                        }
                        .envelope(Uuid::new_v4().to_string()),
                    ),
                )
                .with_priority(1)
                .mount(&fixture.platform)
                .await;
            let before = fixture.platform.received_requests().await.unwrap().len();
            let result = fixture
                .client
                .update_sink(
                    auth("delegate-a"),
                    named.sink.snapshot.reference.id.clone(),
                    UpdateSinkRequest {
                        expected_revision: named.sink.snapshot.reference.revision.clone(),
                        name: "restricted and renamed".into(),
                        allowed_producer_ids: if suspend {
                            vec!["work_keep".into(), "work_revoke".into()]
                        } else {
                            vec![]
                        },
                        lifecycle: if suspend {
                            EditableSinkLifecycle::Suspended
                        } else {
                            EditableSinkLifecycle::Active
                        },
                    },
                )
                .await
                .unwrap();
            assert_eq!(result.name, "restricted and renamed");
            assert_eq!(
                result.revision,
                SinkRevision((u64::from(named.sink.snapshot.reference.revision.0) + 1).into())
            );
            assert_eq!(
                result.lifecycle,
                if suspend {
                    WireLifecycle::Suspended
                } else {
                    WireLifecycle::Active
                }
            );
            assert_eq!(
                result.allowed_producer_ids.len(),
                if suspend { 2 } else { 0 }
            );
            let requests = fixture.platform.received_requests().await.unwrap();
            assert!(requests[before..].iter().all(|request| !matches!(
                request.url.path(),
                "/tables/describe" | "/writes/finalize" | "/scans/plan"
            )
                && !request.url.path().starts_with("/writes/")));
        }
    }
}

#[tokio::test]
async fn suspension_with_a_producer_addition_still_requires_reconciliation() {
    let fixture = Fixture::with_http_columns().await;
    Mock::given(method("POST"))
        .and(path("/writes/finalize"))
        .respond_with(
            ResponseTemplate::new(400).set_body_json(
                ScandalError::InvalidArgument {
                    message: "conflicting recipe".into(),
                }
                .envelope(Uuid::new_v4().to_string()),
            ),
        )
        .with_priority(1)
        .mount(&fixture.platform)
        .await;
    let mut original = fixture.named[1].clone();
    original.sink.snapshot.allowed_producer_ids = vec![
        WorkloadId::from("work_keep"),
        WorkloadId::from("work_remove"),
    ];
    let original = fixture
        .db
        .installation(scope())
        .replace(original)
        .await
        .unwrap();
    let response = fixture
        .client
        .update_sink(
            auth("delegate-a"),
            original.sink.snapshot.reference.id.clone(),
            UpdateSinkRequest {
                expected_revision: original.sink.snapshot.reference.revision.clone(),
                name: original.name.clone(),
                allowed_producer_ids: vec!["work_keep".into(), "work_new".into()],
                lifecycle: EditableSinkLifecycle::Suspended,
            },
        )
        .await;
    assert_eq!(error_status(response), 503);
    assert_eq!(
        fixture
            .db
            .installation(scope())
            .named(original.sink.snapshot.reference.id.clone())
            .await
            .unwrap(),
        original
    );
}

#[tokio::test]
async fn reactivation_with_producer_removal_still_requires_reconciliation() {
    let fixture = Fixture::with_http_columns().await;
    let mut named = fixture.named[1].clone();
    named.sink.lifecycle = SinkLifecycle::Suspended;
    named.sink.snapshot.allowed_producer_ids = vec![
        WorkloadId::from("work_keep"),
        WorkloadId::from("work_remove"),
    ];
    let named = fixture
        .db
        .installation(scope())
        .replace(named)
        .await
        .unwrap();
    Mock::given(method("POST"))
        .and(path("/writes/finalize"))
        .respond_with(
            ResponseTemplate::new(400).set_body_json(
                ScandalError::InvalidArgument {
                    message: "conflicting recipe".into(),
                }
                .envelope(Uuid::new_v4().to_string()),
            ),
        )
        .with_priority(1)
        .mount(&fixture.platform)
        .await;
    assert_eq!(
        error_status(
            fixture
                .client
                .update_sink(
                    auth("delegate-a"),
                    named.sink.snapshot.reference.id.clone(),
                    UpdateSinkRequest {
                        expected_revision: named.sink.snapshot.reference.revision.clone(),
                        name: named.name.clone(),
                        allowed_producer_ids: vec!["work_keep".into()],
                        lifecycle: EditableSinkLifecycle::Active,
                    }
                )
                .await
        ),
        503
    );
    assert_eq!(
        fixture
            .db
            .installation(scope())
            .named(named.sink.snapshot.reference.id.clone())
            .await
            .unwrap(),
        named
    );
}

#[tokio::test]
async fn replaced_http_column_identity_fails_before_scan_without_mutations() {
    let fixture = Fixture::with_http_columns().await;
    let named = &fixture.named[1];
    let mut fields = logs_schema().fields().to_vec();
    fields.extend([
        Arc::new(Field::new(HTTP_METHOD_COLUMN, DataType::Utf8, true)),
        Arc::new(Field::new(HTTP_STATUS_COLUMN, DataType::Int64, true)),
    ]);
    // A replacement has the same names, roles and types, but fresh identities.
    Mock::given(method("POST"))
        .and(path("/tables/describe"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            crate::schema_fixture::table_description(
                &Schema::new(fields),
                &[HTTP_METHOD_COLUMN, HTTP_STATUS_COLUMN],
            ),
        ))
        .with_priority(1)
        .mount(&fixture.platform)
        .await;
    let before = fixture.platform.received_requests().await.unwrap().len();
    let response = fixture
        .client
        .search_logs(
            auth("delegate-a"),
            named.sink.snapshot.reference.id.clone(),
            log_search(),
        )
        .await;
    assert_eq!(error_status(response), 503);
    let requests = fixture.platform.received_requests().await.unwrap();
    assert!(
        !requests[before..]
            .iter()
            .any(|request| request.url.path() == "/scans/plan"
                || request.url.path().starts_with("/writes/"))
    );
}

#[tokio::test]
async fn legacy_http_columns_wait_for_active_save_to_accept_identities() {
    let fixture = Fixture::with_http_columns().await;
    let mut legacy = fixture.named[1].clone();
    legacy.http_column_ids = None;
    let store = fixture.db.installation(scope());
    let legacy = store.replace(legacy).await.unwrap();
    let id = legacy.sink.snapshot.reference.id.clone();
    let before = fixture.platform.received_requests().await.unwrap().len();
    let result = fixture
        .client
        .search_logs(auth("delegate-a"), id.clone(), log_search())
        .await
        .unwrap();
    assert!(!result.http_columns_available);
    assert!(
        !fixture.platform.received_requests().await.unwrap()[before..]
            .iter()
            .any(|request| request.url.path().starts_with("/writes/"))
    );
    fixture
        .client
        .update_sink(
            auth("delegate-a"),
            id.clone(),
            UpdateSinkRequest {
                expected_revision: legacy.sink.snapshot.reference.revision.clone(),
                name: legacy.name.clone(),
                allowed_producer_ids: vec![],
                lifecycle: EditableSinkLifecycle::Active,
            },
        )
        .await
        .unwrap();
    let current = store.named(id.clone()).await.unwrap();
    assert_eq!(current.http_column_ids, fixture.named[1].http_column_ids);
    assert_eq!(
        fixture
            .db
            .directory()
            .retained_named(legacy.sink.snapshot.reference)
            .await
            .unwrap()
            .http_column_ids,
        None
    );
    assert!(
        fixture
            .client
            .search_logs(auth("delegate-a"), id, log_search())
            .await
            .unwrap()
            .http_columns_available
    );
}
