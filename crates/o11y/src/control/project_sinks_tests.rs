//! Project sinks' read routes against the public SDK's Catalog, Tables and ScanDAL services.
use std::collections::HashMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use o11y_storage::{RESOURCE_ATTRIBUTE_KEY, logs_schema, metrics_schema};
use spiral::TableSchema;
use spiral::api::scandal::objects::{
    ArrowIpcSchema, DescribeTableRequest, PlanScanRequest, StoredColumn, TableColumn,
    TableDescription,
};
use spiral::api::tables::objects::{
    SecretToken, SignedAccess, StorageAccess, StorageBinding, StorageMode,
};
use spiral::arrow_schema::{DataType, Field, Schema, SchemaRef};
use url::form_urlencoded;
use wiremock::matchers::body_string_contains;

use super::*;

/// A Project whose `logs` Table holds something other than log records.
const FOREIGN: &str = "project_foreign";

/// The Tables a Project's main branch names, each with the schema ScanDAL describes.
struct SinkTables {
    logs: TableId,
    metrics: TableId,
    foreign_logs: TableId,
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

/// A logs Table with one annotated resource column.
fn annotated_logs() -> SchemaRef {
    let mut fields = logs_schema().fields().to_vec();
    fields.push(Arc::new(
        Field::new("attr_region", DataType::Utf8, true).with_metadata(HashMap::from([(
            RESOURCE_ATTRIBUTE_KEY.to_owned(),
            "cloud.region".to_owned(),
        )])),
    ));
    Arc::new(Schema::new(fields))
}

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

/// `PROJECT` is a sink with `logs` and `metrics` Tables; `FOREIGN` names a `logs` Table of
/// another layout. Each Table's version ID is its resource ID.
async fn project_sinks(fixture: &Fixture) -> SinkTables {
    let tables = SinkTables {
        logs: TableId(Uuid::new_v4()),
        metrics: TableId(Uuid::new_v4()),
        foreign_logs: TableId(Uuid::new_v4()),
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
    resolve(fixture, PROJECT, "logs", Some(&tables.logs)).await;
    resolve(fixture, PROJECT, "traces", None).await;
    resolve(fixture, PROJECT, "metrics", Some(&tables.metrics)).await;
    resolve(fixture, FOREIGN, "logs", Some(&tables.foreign_logs)).await;
    resolve(fixture, FOREIGN, "traces", None).await;
    resolve(fixture, FOREIGN, "metrics", None).await;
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
    let schemas = HashMap::from([
        (tables.logs.0, annotated_logs()),
        (tables.metrics.0, metrics_schema()),
        (
            tables.foreign_logs.0,
            Arc::new(Schema::new(vec![Field::new("line", DataType::Utf8, false)])),
        ),
    ]);
    Mock::given(method("POST"))
        .and(path("/tables/describe"))
        .respond_with(move |request: &MockRequest| {
            let request: DescribeTableRequest = serde_json::from_slice(&request.body).unwrap();
            ResponseTemplate::new(200)
                .set_body_json(description(&schemas[&request.table.resource_id]))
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
async fn a_project_sink_names_its_tables_and_annotated_resource_columns() {
    let fixture = Fixture::new_with_remote_scandal().await;
    let tables = project_sinks(&fixture).await;
    let sink = fixture
        .client
        .get_project_sink(auth("delegate-a"), PROJECT.into())
        .await
        .unwrap();
    assert_eq!(sink.logs_table_id, tables.logs.0);
    assert_eq!(sink.traces_table_id, None);
    assert_eq!(sink.metrics_table_id, Some(tables.metrics.0));
    assert_eq!(
        sink.log_resource_columns,
        [LogResourceColumn {
            column_name: "attr_region".into(),
            attribute_key: "cloud.region".into(),
        }]
    );
}

#[tokio::test]
async fn query_credentials_read_only_the_sink_project() {
    let fixture = Fixture::new_with_remote_scandal().await;
    project_sinks(&fixture).await;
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
        .create_project_sink_query_credential(auth("delegate-a"), PROJECT.into())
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
    let tables = project_sinks(&fixture).await;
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
    for (token, project) in [
        ("delegate-a", FOREIGN),
        ("delegate-b", PROJECT),
        ("delegate-a", impossible.as_str()),
    ] {
        let client = &fixture.client;
        let statuses = [
            error_status(client.get_project_sink(auth(token), project.into()).await),
            error_status(
                client
                    .create_project_sink_query_credential(auth(token), project.into())
                    .await,
            ),
            error_status(
                client
                    .query_project_sink_metric_timeseries(auth(token), project.into(), timeseries())
                    .await,
            ),
        ];
        assert_eq!(statuses, [404; 3], "{token} reading {project}");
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
    let tables = project_sinks(&fixture).await;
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
                .query_project_sink_metric_timeseries(auth("delegate-a"), PROJECT.into(), invalid)
                .await
        ),
        400
    );
}
