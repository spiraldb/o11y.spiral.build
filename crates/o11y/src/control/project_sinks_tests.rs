//! Project sinks' read routes against the public SDK's Catalog, Tables and ScanDAL services.
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use o11y_api::objects::{
    FailedSetupStep, MisconfiguredResourceColumn, ProjectSinkAddress, ResourceColumnFault,
    SetupStep, SetupStepFailure, SinkSetupEnded, SinkSetupFailure, SinkSetupOutcome,
    SinkSetupRequest,
};
use o11y_storage::{logs_schema, metrics_schema};
use spiral::TableSchema;
use spiral::api::apps::objects::{InstallationProject, InstallationProjectPage};
use spiral::api::catalog::objects::{
    CatalogError, Empty as CatalogEmpty, NamespaceParent, OperationReceipt, Publication,
    PublishOperationRequest, PublishOperationResponse, StateNamespaceEntry, StatePage,
};
use spiral::api::scandal::objects::{
    ArrowIpcSchema, DescribeTableRequest, FinalizeWriteRequest, PlanScanRequest,
    PreparedWriteReceipt, SchemaChange as WireSchemaChange, StoredColumn, TableColumn,
    TableDescription, WriteBase,
};
use spiral::api::tables::objects::{
    CreateVersionResponse, SecretToken, SignedAccess, StorageAccess, StorageBinding, StorageMode,
};
use spiral::arrow_schema::{DataType, Field, Schema, SchemaRef};
use spiral::resources::actions::{
    ActionCompleted, ActionFailed, ActionOutcome, ActionStepFailure, ActionStepOutput,
    CreateTableV1Inputs, CreateWorkloadV1Result, Empty, FailedActionStep, ProposedStepOperation,
    ScheduleTableIngestV1Result, TableOnBranch, TrustPolicy,
};
use url::form_urlencoded;
use wiremock::matchers::body_string_contains;

use super::*;

/// A Project whose sink logs Table holds something other than log records.
const FOREIGN: &str = "project_foreign";
/// The sink's tag in both Projects.
const TAG: &str = "k3x9";

/// The sink's `signal` Table name.
fn table(signal: &str) -> String {
    format!("o11y_{signal}_{TAG}")
}

/// The Tables a Project's main branch names, each with the schema ScanDAL describes.
struct SinkTables {
    logs: TableId,
    metrics: TableId,
    foreign_logs: TableId,
    described: Described,
}

/// ScanDAL's description of `schema`: every field carries a host field ID.
fn description(schema: &Schema) -> TableDescription {
    let ids: Vec<String> = (1..=schema.fields().len())
        .map(|id| Uuid::from_u128(id as u128).to_string())
        .collect();
    let fields: Vec<Field> = schema
        .fields()
        .iter()
        .zip(&ids)
        .map(|(field, id)| {
            let mut metadata = field.metadata().clone();
            metadata.insert(TableSchema::FIELD_ID_METADATA_KEY.to_owned(), id.clone());
            field.as_ref().clone().with_metadata(metadata)
        })
        .collect();
    TableDescription {
        rollup: None,
        schema: ArrowIpcSchema::from_schema(&Schema::new(fields)).unwrap(),
        columns: ids
            .into_iter()
            .map(|id| (id, TableColumn::Stored(StoredColumn {})))
            .collect(),
    }
}

/// A logs Table with `columns` added.
fn logs_with(columns: impl IntoIterator<Item = Field>) -> SchemaRef {
    let mut fields = logs_schema().fields().to_vec();
    fields.extend(columns.into_iter().map(Arc::new));
    Arc::new(Schema::new(fields))
}

fn resource(key: &str) -> Field {
    Field::new(format!("resource.{key}"), DataType::Utf8, true)
}

/// The schema each Table version describes; a version's ID names it.
type Described = Arc<Mutex<HashMap<Uuid, SchemaRef>>>;

async fn resolve(fixture: &Fixture, project: &str, name: &str, table: Option<&TableId>) {
    Mock::given(method("POST"))
        .and(path(format!(
            "/api/catalog/projects/{project}/commits/{}/namespace/resolve",
            fixture.commit
        )))
        .and(body_json(ResolvePathRequest {
            path: NamespacePath(vec![NamespaceSegment(name.into())]),
        }))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(ResolvePathResponse {
                commit_id: fixture.commit,
                resource: table.map(|table| ResourceState {
                    descriptor: ResourceDescriptor {
                        kind: ResourceKind("table".into()),
                        namespace_managed: false,
                        namespace_root: None,
                        resource_id: ResourceId(table.0),
                        service: ResourceServiceId("arbor".into()),
                    },
                    version_id: VersionId(table.0),
                }),
            }),
        )
        .mount(&fixture.platform)
        .await;
}

/// `PROJECT` holds the sink `TAG` with logs and metrics Tables; `FOREIGN` names a sink logs
/// Table of another layout. Each Table's version ID is its resource ID.
async fn project_sinks(fixture: &Fixture, logs: SchemaRef) -> SinkTables {
    let tables = SinkTables {
        logs: TableId(Uuid::new_v4()),
        metrics: TableId(Uuid::new_v4()),
        foreign_logs: TableId(Uuid::new_v4()),
        described: Described::default(),
    };
    Mock::given(method("GET"))
        .and(path(format!(
            "/api/catalog/projects/{FOREIGN}/branches/by-name"
        )))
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
    resolve(fixture, PROJECT, &table("logs"), Some(&tables.logs)).await;
    resolve(fixture, PROJECT, &table("traces"), None).await;
    resolve(fixture, PROJECT, &table("metrics"), Some(&tables.metrics)).await;
    resolve(fixture, FOREIGN, &table("logs"), Some(&tables.foreign_logs)).await;
    resolve(fixture, FOREIGN, &table("traces"), None).await;
    resolve(fixture, FOREIGN, &table("metrics"), None).await;
    // The SDK narrows the caller into a ScanDAL capability before describing a Table.
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains(
            "resource=https%3A%2F%2Fscandal.spiraldb.dev",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "inert-scandal", "token_type": "Bearer", "expires_in": 900,
        })))
        .mount(&fixture.platform)
        .await;
    for (project, table) in [
        (PROJECT, &tables.logs),
        (PROJECT, &tables.metrics),
        (FOREIGN, &tables.foreign_logs),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("/api/tables/{table}/versions/{table}")))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(ReadVersionResponse {
                    parent_version_id: None,
                    project_id: project.into(),
                    root_uri: "s3://fixture/root".into(),
                    seq_no: 1_u64.into(),
                    state: None,
                }),
            )
            .mount(&fixture.platform)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/api/tables/{table}/storage-binding")))
            .respond_with(ResponseTemplate::new(200).set_body_json(StorageBinding {
                root_uri: "s3://fixture/root".into(),
                mode: StorageMode::ReadOnly,
                expires_at: u64::MAX.into(),
                access: StorageAccess::Signed(SignedAccess {
                    endpoint: String::new(),
                    token: SecretToken("inert-project-sink-capability".into()),
                    direct_read: None,
                }),
            }))
            .mount(&fixture.platform)
            .await;
    }
    tables.described.lock().extend([
        (tables.logs.0, logs),
        (tables.metrics.0, metrics_schema()),
        (
            tables.foreign_logs.0,
            Arc::new(Schema::new(vec![Field::new("line", DataType::Utf8, false)])),
        ),
    ]);
    let described = Arc::clone(&tables.described);
    Mock::given(method("POST"))
        .and(path("/tables/describe"))
        .respond_with(move |request: &MockRequest| {
            let request: DescribeTableRequest = serde_json::from_slice(&request.body).unwrap();
            let schema = described.lock()[&request.table.version_id].clone();
            ResponseTemplate::new(200).set_body_json(description(&schema))
        })
        .mount(&fixture.platform)
        .await;
    tables
}

/// The app's browser-credential exchanges, apart from the SDK's own ScanDAL capabilities.
async fn credential_exchanges(fixture: &Fixture) -> Vec<Vec<(String, String)>> {
    fixture
        .platform
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|request| request.url.path() == "/oauth/token")
        .map(|request| {
            form_urlencoded::parse(&request.body)
                .into_owned()
                .collect::<Vec<_>>()
        })
        .filter(|form| form.iter().any(|(key, _)| key == "authorization_details"))
        .collect()
}

fn timeseries() -> QueryMetricTimeseriesRequest {
    QueryMetricTimeseriesRequest {
        metric_name: "cpu".into(),
        start_time_unix_nano: 1_u64.into(),
        end_time_unix_nano: 100_000_000_000_u64.into(),
        interval_nanos: None,
        service_name: None,
        filters: Vec::new(),
        group_by: Vec::new(),
        time_aggregation: None,
        space_aggregation: None,
    }
}

#[tokio::test]
async fn a_project_sink_names_its_tables_and_resource_columns() {
    let fixture = Fixture::new_with_remote_scandal().await;
    let tables = project_sinks(&fixture, logs_with([resource("cloud.region")])).await;
    let sink = fixture
        .client
        .get_project_sink(auth("delegate-a"), PROJECT.into(), TAG.into())
        .await
        .unwrap();
    assert_eq!(sink.logs_table_id, tables.logs.0);
    assert_eq!(sink.traces_table_id, None);
    assert_eq!(sink.metrics_table_id, Some(tables.metrics.0));
    assert_eq!(
        sink.log_resource_columns,
        [LogResourceColumn {
            column_name: "resource.cloud.region".into(),
            attribute_key: "cloud.region".into(),
        }]
    );
}

#[tokio::test]
async fn query_credentials_read_only_the_sink_project() {
    let fixture = Fixture::new_with_remote_scandal().await;
    project_sinks(&fixture, logs_schema()).await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("authorization_details"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "project-read", "token_type": "Bearer", "expires_in": 3600,
        })))
        .with_priority(1)
        .mount(&fixture.platform)
        .await;
    let credential = fixture
        .client
        .create_project_sink_query_credential(auth("delegate-a"), PROJECT.into(), TAG.into())
        .await
        .unwrap();
    assert_eq!(credential.access_token, "project-read");
    assert_eq!(credential.expires_in_seconds, 600);
    assert_eq!(credential.scandal_url, "https://scandal.example.test");

    let [form] = credential_exchanges(&fixture).await.try_into().unwrap();
    let value = |name: &str| {
        form.iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
            .unwrap()
    };
    assert_eq!(value("subject_token"), "delegate-a");
    assert_eq!(value("scope"), "catalog:read tables:read");
    let details: serde_json::Value = serde_json::from_str(&value("authorization_details")).unwrap();
    assert_eq!(
        details[0]["restrictions"],
        serde_json::json!([[{ "resource_id": PROJECT, "scopes": ["catalog:read", "tables:read"] }]])
    );
}

#[tokio::test]
async fn foreign_hidden_and_impossible_projects_are_missing_sinks() {
    let fixture = Fixture::new_with_remote_scandal().await;
    let tables = project_sinks(&fixture, logs_schema()).await;
    // delegate-b cannot see the sink Project's branch.
    Mock::given(method("GET"))
        .and(path(format!(
            "/api/catalog/projects/{PROJECT}/branches/by-name"
        )))
        .and(header("authorization", "Bearer delegate-b"))
        .respond_with(ResponseTemplate::new(404))
        .with_priority(1)
        .mount(&fixture.platform)
        .await;
    let impossible = "p".repeat(257);
    for (token, project, tag) in [
        ("delegate-a", FOREIGN, TAG),
        ("delegate-b", PROJECT, TAG),
        ("delegate-a", impossible.as_str(), TAG),
        // No sink has these tags: one names no Table, the others cannot be tags.
        ("delegate-a", PROJECT, "a1b2"),
        ("delegate-a", PROJECT, "K3X9"),
        ("delegate-a", PROJECT, "k3x9x"),
    ] {
        let client = &fixture.client;
        if tag == "a1b2" {
            for signal in ["logs", "traces", "metrics"] {
                resolve(&fixture, PROJECT, &format!("o11y_{signal}_{tag}"), None).await;
            }
        }
        let statuses = [
            error_status(
                client
                    .get_project_sink(auth(token), project.into(), tag.into())
                    .await,
            ),
            error_status(
                client
                    .create_project_sink_query_credential(auth(token), project.into(), tag.into())
                    .await,
            ),
            error_status(
                client
                    .query_project_sink_metric_timeseries(
                        auth(token),
                        project.into(),
                        tag.into(),
                        timeseries(),
                    )
                    .await,
            ),
            error_status(
                client
                    .rename_project_sink(auth(token), project.into(), tag.into(), rename("x"))
                    .await,
            ),
        ];
        assert_eq!(statuses, [404; 4], "{token} reading {project}/{tag}");
    }
    // The foreign Project is refused for its `logs` layout, not for want of a Table.
    let described: Vec<DescribeTableRequest> = fixture
        .platform
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|request| request.url.path() == "/tables/describe")
        .map(|request| serde_json::from_slice(&request.body).unwrap())
        .collect();
    assert!(
        described
            .iter()
            .any(|request| request.table.resource_id == tables.foreign_logs.0)
    );
    assert!(credential_exchanges(&fixture).await.is_empty());
    assert!(
        fixture
            .platform
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| !request.url.path().starts_with("/scans/"))
    );
}

#[tokio::test]
async fn metric_timeseries_scan_the_metrics_table_for_rows_keyed_by_the_project() {
    let fixture = Fixture::new_with_remote_scandal().await;
    let tables = project_sinks(&fixture, logs_schema()).await;
    // The plan is refused: the request it carries is what this test checks.
    Mock::given(method("POST"))
        .and(path("/scans/plan"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&fixture.platform)
        .await;
    assert_eq!(
        error_status(
            fixture
                .client
                .query_project_sink_metric_timeseries(
                    auth("delegate-a"),
                    PROJECT.into(),
                    TAG.into(),
                    timeseries()
                )
                .await
        ),
        503
    );
    let plans: Vec<PlanScanRequest> = fixture
        .platform
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|request| request.url.path() == "/scans/plan")
        .map(|request| serde_json::from_slice(&request.body).unwrap())
        .collect();
    assert!(!plans.is_empty());
    for plan in plans {
        assert_eq!(plan.scan.table.resource_id, tables.metrics.0);
        let filter = plan.scan.filter.expect("a sink filter").0;
        let encoded = STANDARD
            .decode(&filter)
            .unwrap_or_else(|_| filter.into_bytes());
        assert!(
            encoded
                .windows(PROJECT.len())
                .any(|bytes| bytes == PROJECT.as_bytes()),
            "the scan filters on the Project ID as sink_id"
        );
    }
    // A request the service refuses never reaches Spiral.
    let mut invalid = timeseries();
    invalid.end_time_unix_nano = 0_u64.into();
    assert_eq!(
        error_status(
            fixture
                .client
                .query_project_sink_metric_timeseries(
                    auth("delegate-a"),
                    PROJECT.into(),
                    TAG.into(),
                    invalid
                )
                .await
        ),
        400
    );
}

/// Accept one schema edit of the sink's logs Table that adds `added`, publishing version `next`.
async fn schema_edit(fixture: &Fixture, tables: &SinkTables, next: Uuid, added: Field) {
    let table = tables.logs.0;
    let base = table;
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
    Mock::given(method("GET"))
        .and(path(format!("/api/tables/{table}/versions/{next}")))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(ReadVersionResponse {
                parent_version_id: Some(base),
                project_id: PROJECT.into(),
                root_uri: "s3://fixture/root".into(),
                seq_no: 2_u64.into(),
                state: None,
            }),
        )
        .mount(&fixture.platform)
        .await;
    let described = Arc::clone(&tables.described);
    Mock::given(method("POST"))
        .and(path("/writes/finalize"))
        .respond_with(move |request: &MockRequest| {
            let request: FinalizeWriteRequest = serde_json::from_slice(&request.body).unwrap();
            let WriteBase::Edit(edit) = request.base else {
                panic!("expected a schema edit")
            };
            assert_eq!(edit.version_id, base);
            let changes = edit.schema_changes.unwrap();
            let [WireSchemaChange::AddColumn(add)] = changes.as_slice() else {
                panic!("expected one column addition")
            };
            let field: Field = serde_json::from_value(add.field.0.clone()).unwrap();
            assert_eq!(field, added);
            let mut described = described.lock();
            let mut fields = described[&base].fields().to_vec();
            fields.push(Arc::new(field));
            described.insert(next, Arc::new(Schema::new(fields)));
            ResponseTemplate::new(200).set_body_json(PreparedWriteReceipt {
                base_version: Some(base),
                resource_id: table,
                sequence: 2_u64.into(),
                version_id: next,
                written: None,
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

fn rename(name: &str) -> UpdateProjectSinkRequest {
    UpdateProjectSinkRequest { name: name.into() }
}

fn add(key: &str) -> AddProjectSinkResourceColumnRequest {
    AddProjectSinkResourceColumnRequest {
        attribute_key: key.into(),
    }
}

fn publications(requests: &[MockRequest]) -> usize {
    requests
        .iter()
        .filter(|r| {
            r.url.path().starts_with("/writes/") || r.url.path().ends_with("/operations/publish")
        })
        .count()
}

#[tokio::test]
async fn adding_a_resource_column_publishes_it_on_the_logs_table() {
    let fixture = Fixture::new_with_remote_scandal().await;
    let tables = project_sinks(&fixture, logs_schema()).await;
    let next = Uuid::new_v4();
    schema_edit(&fixture, &tables, next, resource("k8s.namespace.name")).await;
    let sink = fixture
        .client
        .add_project_sink_resource_column(
            auth("delegate-a"),
            PROJECT.into(),
            TAG.into(),
            add("k8s.namespace.name"),
        )
        .await
        .unwrap();
    assert_eq!(sink.logs_table_id, tables.logs.0);
    assert_eq!(
        sink.log_resource_columns,
        [LogResourceColumn {
            column_name: "resource.k8s.namespace.name".into(),
            attribute_key: "k8s.namespace.name".into(),
        }]
    );
    let requests = fixture.platform.received_requests().await.unwrap();
    let published = requests
        .iter()
        .find(|r| r.url.path().ends_with("/operations/publish"))
        .expect("the schema change is published");
    // The Catalog change carries the caller's own authority.
    assert_eq!(
        published.headers.get("authorization").unwrap(),
        "Bearer delegate-a"
    );
}

#[tokio::test]
async fn a_resource_column_lost_to_a_moved_branch_is_added_from_the_new_head() {
    let fixture = Fixture::new_with_remote_scandal().await;
    let tables = project_sinks(&fixture, logs_schema()).await;
    // The intake appended first: the first publication finds main moved.
    Mock::given(method("POST"))
        .and(path(format!(
            "/api/catalog/projects/{PROJECT}/operations/publish"
        )))
        .respond_with(
            ResponseTemplate::new(409).set_body_json(
                CatalogError::StaleHead {
                    current: Uuid::now_v7().to_string(),
                    expected: fixture.commit.0.to_string(),
                }
                .envelope(Uuid::new_v4().to_string()),
            ),
        )
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&fixture.platform)
        .await;
    schema_edit(&fixture, &tables, Uuid::new_v4(), resource("host.name")).await;
    let sink = fixture
        .client
        .add_project_sink_resource_column(
            auth("delegate-a"),
            PROJECT.into(),
            TAG.into(),
            add("host.name"),
        )
        .await
        .unwrap();
    assert_eq!(sink.log_resource_columns.len(), 1);
    let requests = fixture.platform.received_requests().await.unwrap();
    let published = requests
        .iter()
        .filter(|r| r.url.path().ends_with("/operations/publish"))
        .count();
    assert_eq!(published, 2);
}

#[tokio::test]
async fn a_mapped_column_is_returned_and_a_full_or_misconfigured_sink_conflicts() {
    let fixture = Fixture::new_with_remote_scandal().await;
    let full: Vec<Field> = (0..16).map(|i| resource(&format!("k{i:02}"))).collect();
    project_sinks(&fixture, logs_with(full)).await;
    let client = &fixture.client;
    let sink = client
        .add_project_sink_resource_column(
            auth("delegate-a"),
            PROJECT.into(),
            TAG.into(),
            add("k00"),
        )
        .await
        .unwrap();
    assert_eq!(sink.log_resource_columns.len(), 16);
    assert_eq!(
        error_status(
            client
                .add_project_sink_resource_column(
                    auth("delegate-a"),
                    PROJECT.into(),
                    TAG.into(),
                    add("next")
                )
                .await
        ),
        409,
        "a seventeenth column"
    );

    let misconfigured = Fixture::new_with_remote_scandal().await;
    project_sinks(
        &misconfigured,
        logs_with([Field::new("resource.required", DataType::Utf8, false)]),
    )
    .await;
    // The intake writes no rows to it: the sink names the column to fix, maps none, and
    // takes no more.
    let sink = misconfigured
        .client
        .get_project_sink(auth("delegate-a"), PROJECT.into(), TAG.into())
        .await
        .unwrap();
    assert!(sink.log_resource_columns.is_empty());
    assert_eq!(
        sink.misconfigured_resource_column,
        Some(MisconfiguredResourceColumn {
            column_name: "resource.required".into(),
            fault: ResourceColumnFault::NotNullableString,
        })
    );
    for key in ["required", "host.name"] {
        assert_eq!(
            error_status(
                misconfigured
                    .client
                    .add_project_sink_resource_column(
                        auth("delegate-a"),
                        PROJECT.into(),
                        TAG.into(),
                        add(key)
                    )
                    .await
            ),
            409,
            "{key}"
        );
    }
    for fixture in [&fixture, &misconfigured] {
        let requests = fixture.platform.received_requests().await.unwrap();
        assert_eq!(publications(&requests), 0);
    }
}

#[tokio::test]
async fn resource_columns_need_a_valid_key_write_authority_and_a_sink() {
    let fixture = Fixture::new_with_remote_scandal().await;
    project_sinks(&fixture, logs_schema()).await;
    let client = &fixture.client;
    for key in [
        String::new(),
        "a\u{7}b".to_owned(),
        "a\u{7f}b".to_owned(),
        "a\u{85}b".to_owned(),
        "k".repeat(1025),
    ] {
        assert_eq!(
            error_status(
                client
                    .add_project_sink_resource_column(
                        auth("delegate-a"),
                        PROJECT.into(),
                        TAG.into(),
                        add(&key)
                    )
                    .await
            ),
            400
        );
    }
    // delegate-b may read the Project but not write its Tables.
    for (token, project) in [("delegate-b", PROJECT), ("delegate-a", FOREIGN)] {
        assert_eq!(
            error_status(
                client
                    .add_project_sink_resource_column(
                        auth(token),
                        project.into(),
                        TAG.into(),
                        add("host.name")
                    )
                    .await
            ),
            404,
            "{token} adding to {project}"
        );
    }
    let requests = fixture.platform.received_requests().await.unwrap();
    assert_eq!(publications(&requests), 0);
}

#[tokio::test]
async fn setting_up_an_existing_sink_schedules_its_tables_and_proposes_the_missing_one() {
    let fixture = Fixture::new_with_remote_scandal().await;
    let tables = project_sinks(&fixture, logs_schema()).await;
    let request = |project: &str| SinkSetupRequest {
        sink: Some(ProjectSinkAddress {
            project_id: project.into(),
            tag: TAG.into(),
        }),
        suggested_trust: None,
        note: None,
    };
    let attempt = Uuid::new_v4();
    let pending = fixture
        .client
        .set_up_project_sink(auth("delegate-a"), attempt, request(PROJECT))
        .await
        .unwrap();
    assert!(pending.studio_url.is_some() && pending.outcome.is_none());
    let proposed = fixture.actions.proposed.lock()[0].clone();
    let ids: Vec<&str> = proposed.steps.iter().map(|step| step.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "logs-ingest",
            "traces",
            "traces-ingest",
            "metrics-ingest",
            "collector"
        ]
    );
    let ProposedStepOperation::ScheduleTableIngest(logs) = &proposed.steps[0].operation else {
        panic!("the existing logs Table is scheduled by ID");
    };
    assert_eq!(
        (logs.project_id.as_str(), logs.table_id),
        (PROJECT, tables.logs.0)
    );
    // The missing Table is proposed under the sink's own tag.
    let ProposedStepOperation::CreateTable(CreateTableV1Inputs {
        proposed: Some(traces),
    }) = &proposed.steps[1].operation
    else {
        panic!("the missing traces Table is proposed");
    };
    assert_eq!(traces.name, table("traces"));

    // The approved request's outputs, every one in this Project.
    let ingest = |table_id| {
        ActionStepOutput::TableIngest(ScheduleTableIngestV1Result {
            project_id: PROJECT.into(),
            branch_id: fixture.branch.0,
            table_id,
            fold_trigger_id: Uuid::new_v4(),
            maintenance_trigger_id: Uuid::new_v4(),
        })
    };
    let traces = Uuid::new_v4();
    fixture
        .actions
        .create_outcomes
        .lock()
        .push_back(Some(ActionOutcome::Completed(ActionCompleted {
            outputs: BTreeMap::from([
                ("logs-ingest".into(), ingest(tables.logs.0)),
                (
                    "traces".into(),
                    ActionStepOutput::ProposedTable(TableOnBranch {
                        project_id: PROJECT.into(),
                        branch_id: fixture.branch.0,
                        table_id: traces,
                    }),
                ),
                ("traces-ingest".into(), ingest(traces)),
                ("metrics-ingest".into(), ingest(tables.metrics.0)),
                (
                    "collector".into(),
                    ActionStepOutput::Workload(CreateWorkloadV1Result {
                        project_id: PROJECT.into(),
                        workload_id: "work_collector".into(),
                        trust: TrustPolicy {
                            issuer: "https://accounts.google.com".into(),
                            conditions: vec![],
                            audience: None,
                        },
                    }),
                ),
            ]),
        })));
    let done = fixture
        .client
        .set_up_project_sink(auth("delegate-a"), attempt, request(PROJECT))
        .await
        .unwrap();
    assert_eq!(done.request_id, pending.request_id);
    let Some(SinkSetupOutcome::Completed(producer)) = done.outcome else {
        panic!("the approved request returns the producer");
    };
    assert_eq!(
        (
            producer.project_id.as_str(),
            producer.tag.as_str(),
            producer.workload_id.as_str()
        ),
        (PROJECT, TAG, "work_collector")
    );
    // The app named the sink when it saw it set up, and reads keep that name.
    assert!(!producer.name.is_empty());
    let sink = fixture
        .client
        .get_project_sink(auth("delegate-a"), PROJECT.into(), TAG.into())
        .await
        .unwrap();
    assert_eq!(sink.name, producer.name);

    // A Project whose logs Table holds something else is not a sink, and nothing is proposed.
    let before = fixture.actions.proposed.lock().len();
    let foreign = fixture
        .client
        .set_up_project_sink(auth("delegate-a"), Uuid::new_v4(), request(FOREIGN))
        .await;
    assert_eq!(error_status(foreign), 409);
    assert_eq!(fixture.actions.proposed.lock().len(), before);
}

#[tokio::test]
async fn a_failed_setup_names_each_step_and_an_unknown_ending_points_to_spiral() {
    let fixture = Fixture::new_with_remote_scandal().await;
    let request = SinkSetupRequest {
        sink: None,
        suggested_trust: None,
        note: None,
    };
    let failed = |id: &str, failure| FailedActionStep {
        id: id.into(),
        failure,
    };
    fixture.actions.create_outcomes.lock().extend([
        Some(ActionOutcome::Failed(ActionFailed {
            steps: vec![
                failed("traces", Some(ActionStepFailure::TableSchemaConflict)),
                failed(
                    "logs-ingest",
                    Some(ActionStepFailure::Unknown("new".into())),
                ),
                failed("collector", None),
            ],
        })),
        Some(ActionOutcome::Unknown {
            tag: "withdrawn".into(),
            value: serde_json::json!({"type": "withdrawn"}),
        }),
        Some(ActionOutcome::Rejected(Empty {})),
    ]);
    let set_up = async || {
        fixture
            .client
            .set_up_project_sink(auth("delegate-a"), Uuid::new_v4(), request.clone())
            .await
            .unwrap()
            .outcome
    };

    let step = |step, signal, failure| FailedSetupStep {
        step,
        signal,
        failure,
    };
    assert_eq!(
        set_up().await,
        Some(SinkSetupOutcome::Failed(SinkSetupFailure {
            steps: vec![
                step(
                    SetupStep::Table,
                    Some(Signal::Traces),
                    Some(SetupStepFailure::TableSchemaConflict)
                ),
                step(SetupStep::TableIngest, Some(Signal::Logs), None),
                step(SetupStep::Producer, None, None),
            ],
        }))
    );
    assert_eq!(
        set_up().await,
        Some(SinkSetupOutcome::Unrecognized(SinkSetupEnded {}))
    );
    assert_eq!(
        set_up().await,
        Some(SinkSetupOutcome::Rejected(SinkSetupEnded {}))
    );
}

#[tokio::test]
async fn renaming_a_sink_needs_a_plain_name_and_write_authority() {
    let fixture = Fixture::new_with_remote_scandal().await;
    project_sinks(&fixture, logs_schema()).await;
    let client = &fixture.client;
    let first = client
        .get_project_sink(auth("delegate-a"), PROJECT.into(), TAG.into())
        .await
        .unwrap()
        .name;
    for name in [String::new(), " ".into(), "a\u{7}b".into(), "n".repeat(257)] {
        assert_eq!(
            error_status(
                client
                    .rename_project_sink(
                        auth("delegate-a"),
                        PROJECT.into(),
                        TAG.into(),
                        rename(&name)
                    )
                    .await
            ),
            400,
            "{name:?}"
        );
    }
    // delegate-b may read the sink but not write its Tables.
    assert_eq!(
        error_status(
            client
                .rename_project_sink(
                    auth("delegate-b"),
                    PROJECT.into(),
                    TAG.into(),
                    rename("theirs")
                )
                .await
        ),
        404
    );
    let renamed = client
        .rename_project_sink(
            auth("delegate-a"),
            PROJECT.into(),
            TAG.into(),
            rename("  Production collectors "),
        )
        .await
        .unwrap();
    assert_eq!(renamed.name, "Production collectors");
    assert_ne!(renamed.name, first);
    let read = client
        .get_project_sink(auth("delegate-b"), PROJECT.into(), TAG.into())
        .await
        .unwrap();
    assert_eq!(
        (read.tag.as_str(), read.name.as_str()),
        (TAG, "Production collectors")
    );
}

/// The installation reaches `projects`; each one's main branch binds `tables` at its root.
async fn installation_projects(fixture: &Fixture, projects: &[(&str, &[(&str, TableId)])]) {
    Mock::given(method("POST"))
        .and(path(
            "/api/apps/user/installations/inst_control/projects/list",
        ))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(InstallationProjectPage {
                projects: projects
                    .iter()
                    .map(|(id, _)| InstallationProject {
                        id: (*id).into(),
                        organization_id: "org_control".into(),
                        description: None,
                    })
                    .collect(),
                next_page_token: None,
            }),
        )
        .mount(&fixture.platform)
        .await;
    for (project, tables) in projects {
        Mock::given(method("GET"))
            .and(path(format!(
                "/api/catalog/projects/{project}/commits/{}/state",
                fixture.commit
            )))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(StatePage {
                    commit_id: fixture.commit,
                    resources: vec![],
                    namespace: tables
                        .iter()
                        .map(|(name, table)| StateNamespaceEntry {
                            parent: NamespaceParent::ProjectRoot(CatalogEmpty {}),
                            name: NamespaceSegment((*name).into()),
                            resource: ResourceState {
                                descriptor: ResourceDescriptor {
                                    kind: ResourceKind("table".into()),
                                    namespace_managed: false,
                                    namespace_root: None,
                                    resource_id: ResourceId(table.0),
                                    service: ResourceServiceId("arbor".into()),
                                },
                                version_id: VersionId(table.0),
                            },
                        })
                        .collect(),
                    next_page_token: None,
                }),
            )
            .mount(&fixture.platform)
            .await;
    }
}

#[tokio::test]
async fn listing_finds_each_sink_by_its_logs_table_and_names_it_once() {
    let fixture = Fixture::new_with_remote_scandal().await;
    let tables = project_sinks(&fixture, logs_schema()).await;
    let other = TableId(Uuid::new_v4());
    installation_projects(
        &fixture,
        &[
            (
                PROJECT,
                &[
                    (&table("logs"), tables.logs.clone()),
                    (&table("metrics"), tables.metrics.clone()),
                    ("events", other.clone()),
                ],
            ),
            // Its logs Table holds something else: not a sink.
            (FOREIGN, &[(&table("logs"), tables.foreign_logs.clone())]),
        ],
    )
    .await;
    let list = async || {
        fixture
            .client
            .list_project_sinks(
                auth("delegate-a"),
                ListProjectSinksRequest {
                    page_size: None,
                    page_token: None,
                },
            )
            .await
            .unwrap()
    };
    let page = list().await;
    let [sink] = page.sinks.as_slice() else {
        panic!("one sink, not {:?}", page.sinks);
    };
    assert_eq!(
        (
            sink.project_id.as_str(),
            sink.tag.as_str(),
            sink.logs_table_id
        ),
        (PROJECT, TAG, tables.logs.0)
    );
    assert!(!sink.name.is_empty());
    // The name the app gave the sink stays until someone renames it.
    assert_eq!(list().await.sinks[0].name, sink.name);
}
