use arrow_array::{BinaryArray, StringArray, UInt64Array};
use futures::{StreamExt, TryStreamExt, stream};
use o11y_api::objects::GetLogOtlpRequest;
use o11y_telemetry::otlp::{
    common::v1::{AnyValue, any_value::Value},
    logs::v1::LogRecord,
};
use prost::Message;
use spiral::api::scandal::objects::{
    ArrowSchema, PlanScanRequest, PlannedSplit, RowRange, ScanInfo, ScanPlan, Split,
};
use spiral::api::tables::objects::{
    SecretToken, SignedAccess, StorageAccess, StorageBinding, StorageMode,
};
use spiral::arrow_schema::{DataType, Field, Schema};
use spiral::scandal::{
    SplitBatch,
    wire::{ARROW_STREAM, attach_progress, encode_ipc, read_scan_schema},
};
use vortex_expr::proto::ExprSerializeProtoExt as _;
use vortex_expr::{col, eq, lit};
use wiremock::matchers::body_string_contains;

use super::*;
use arrow_array::RecordBatch;

const ROW_ID: u64 = (1 << 53) + 1;
const ROW_ID_COLUMN: &str = "__o11y_log_row_id";
const PAYLOAD_COLUMNS: [&str; 5] = [
    "log_record_proto",
    "resource_proto",
    "scope_proto",
    "resource_schema_url",
    "scope_schema_url",
];

fn request(commit_id: Uuid, version_id: Uuid) -> GetLogOtlpRequest {
    GetLogOtlpRequest {
        commit_id,
        version_id,
        row_id: ROW_ID.into(),
    }
}

fn version_metadata() -> ReadVersionResponse {
    ReadVersionResponse {
        parent_version_id: None,
        project_id: PROJECT.into(),
        root_uri: "s3://fixture/root".into(),
        seq_no: 1_u64.into(),
        state: None,
    }
}

#[tokio::test]
async fn log_otlp_conceals_denied_sinks_and_rejects_versions_absent_from_the_catalog_snapshot() {
    let fixture = Fixture::new().await;
    let selected = &fixture.named[1].sink.snapshot;
    let invalid = fixture
        .client
        .get_log_otlp(
            auth("delegate-a"),
            selected.reference.id.clone(),
            request(Uuid::nil(), fixture.versions[1]),
        )
        .await;
    assert_eq!(error_status(invalid), 400);
    assert!(
        fixture
            .platform
            .received_requests()
            .await
            .unwrap()
            .is_empty()
    );

    let orphan_version = Uuid::now_v7();
    let orphan_path = format!(
        "/api/tables/{}/versions/{orphan_version}",
        selected.destinations[0].table_id
    );
    // Arbor registered this version, but the selected Catalog commit points to another version.
    Mock::given(method("GET"))
        .and(path(orphan_path))
        .respond_with(ResponseTemplate::new(200).set_body_json(version_metadata()))
        .expect(0)
        .mount(&fixture.platform)
        .await;

    for (token, sink, version) in [
        (
            "delegate-a",
            fixture.named[0].sink.snapshot.reference.id.clone(),
            fixture.versions[0],
        ),
        ("delegate-a", SinkId(Uuid::new_v4()), fixture.versions[1]),
        (
            "delegate-c",
            selected.reference.id.clone(),
            fixture.versions[1],
        ),
        ("delegate-a", selected.reference.id.clone(), orphan_version),
    ] {
        let result = fixture
            .client
            .get_log_otlp(auth(token), sink, request(fixture.commit.0, version))
            .await;
        assert_eq!(error_status(result), 404);
    }

    assert!(
        !fixture
            .platform
            .received_requests()
            .await
            .unwrap()
            .iter()
            .any(|request| request.url.path() == "/scans/plan")
    );
}

#[tokio::test]
async fn log_otlp_reads_only_the_requested_row_in_a_retained_catalog_snapshot() {
    let fixture = Fixture::new_with_remote_scandal().await;
    let selected = &fixture.named[1].sink.snapshot;
    let table_id = selected.destinations[0].table_id.0;
    let old_commit = Uuid::now_v7();
    let old_version = Uuid::now_v7();
    assert_ne!(old_commit, fixture.commit.0);
    assert_ne!(old_version, fixture.versions[1]);

    Mock::given(method("POST"))
        .and(path(format!(
            "/api/catalog/projects/{PROJECT}/commits/{old_commit}/namespace/resolve"
        )))
        .and(header("authorization", "Bearer delegate-a"))
        .and(body_json(ResolvePathRequest {
            path: NamespacePath(vec![NamespaceSegment("logs_2".into())]),
        }))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(ResolvePathResponse {
                commit_id: CommitId(old_commit),
                resource: Some(ResourceState {
                    descriptor: ResourceDescriptor {
                        kind: ResourceKind("table".into()),
                        namespace_managed: false,
                        namespace_root: None,
                        resource_id: ResourceId(table_id),
                        service: ResourceServiceId("arbor".into()),
                    },
                    version_id: VersionId(old_version),
                }),
            }),
        )
        .expect(2)
        .mount(&fixture.platform)
        .await;
    Mock::given(method("GET"))
        .and(path(format!(
            "/api/tables/{table_id}/versions/{old_version}"
        )))
        .and(header("authorization", "Bearer delegate-a"))
        .respond_with(ResponseTemplate::new(200).set_body_json(version_metadata()))
        .mount(&fixture.platform)
        .await;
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
    Mock::given(method("POST"))
        .and(path(format!("/api/tables/{table_id}/storage-binding")))
        .respond_with(ResponseTemplate::new(200).set_body_json(StorageBinding {
            root_uri: "s3://fixture/root".into(),
            mode: StorageMode::ReadWrite,
            expires_at: u64::MAX.into(),
            access: StorageAccess::Signed(SignedAccess {
                endpoint: String::new(),
                token: SecretToken("inert-log-detail-capability".into()),
                direct_read: None,
            }),
        }))
        .mount(&fixture.platform)
        .await;

    let batch = detail_batch();
    let plan = ScanPlan {
        scan_id: None,
        info: ScanInfo {
            filter_clauses: vec![],
            final_schema: None,
            schema: ArrowSchema::from_schema(batch.schema_ref()).unwrap(),
            source_fields: None,
            statistics: None,
            write_layout: None,
        },
        metrics: None,
        splits: vec![PlannedSplit {
            column_bounds: None,
            estimated_bytes: None,
            estimated_rows: Some(1_u64.into()),
            fragment_id: None,
            ordering: None,
            split: Split {
                fragment: 0_u64.into(),
                rows: RowRange {
                    start: 0_u64.into(),
                    end: 1_u64.into(),
                },
            },
        }],
    };
    let predicate = spiral::Expression::from_bytes(
        &eq(col("sink_id"), lit(selected.reference.id.to_string()))
            .serialize_proto()
            .unwrap()
            .encode_to_vec(),
    )
    .unwrap();
    Mock::given(method("POST"))
        .and(path("/scans/plan"))
        .and(header("authorization", "Bearer inert-delegate-a-scandal"))
        .respond_with(move |request: &MockRequest| {
            let plan_request: PlanScanRequest = serde_json::from_slice(&request.body).unwrap();
            assert_eq!(plan_request.scan.table.resource_id, table_id);
            assert_eq!(plan_request.scan.table.version_id, old_version);
            assert_eq!(
                plan_request.scan.columns.unwrap(),
                PAYLOAD_COLUMNS.map(str::to_owned),
            );
            assert_eq!(
                plan_request.scan.row_id_column.as_deref(),
                Some(ROW_ID_COLUMN)
            );
            let ranges = plan_request.scan.row_ids.unwrap();
            let [range] = ranges.as_slice() else {
                panic!("expected one exact RowID range");
            };
            let start = u64::from(range.start);
            assert_eq!(u64::from(range.end), start + 1);
            assert_eq!(plan_request.scan.filter, Some(predicate.clone()));
            assert_eq!(plan_request.scan.limit.map(u64::from), Some(2));
            let mut plan = plan.clone();
            match start {
                ROW_ID => {}
                missing if missing == ROW_ID + 1 => plan.splits.clear(),
                _ => panic!("unexpected RowID"),
            }
            ResponseTemplate::new(200).set_body_json(plan)
        })
        .expect(2)
        .mount(&fixture.platform)
        .await;

    let schema = read_scan_schema(batch.schema_ref());
    let framed = attach_progress(
        SplitBatch {
            batch,
            offset: 1,
            metrics: None,
        },
        &schema,
    )
    .unwrap();
    let bytes = encode_ipc(schema, stream::iter([Ok(framed)]).boxed())
        .map_ok(|chunk| chunk.to_vec())
        .try_concat()
        .await
        .unwrap();
    Mock::given(method("POST"))
        .and(path("/scans/read"))
        .and(header("authorization", "Bearer inert-delegate-a-scandal"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(bytes, ARROW_STREAM))
        .expect(1)
        .mount(&fixture.platform)
        .await;

    let detail = fixture
        .client
        .get_log_otlp(
            auth("delegate-a"),
            selected.reference.id.clone(),
            request(old_commit, old_version),
        )
        .await
        .unwrap();
    assert_eq!(detail.record["timeUnixNano"], u64::MAX.to_string());
    assert_eq!(detail.record["body"]["intValue"], ROW_ID.to_string());
    assert!(detail.resource.is_some_and(|resource| resource.is_object()));
    assert!(detail.scope.is_none());
    assert_eq!(
        detail.resource_schema_url,
        "https://example.com/resource-schema"
    );
    assert_eq!(detail.scope_schema_url, "https://example.com/scope-schema");

    let mut missing = request(old_commit, old_version);
    missing.row_id = (ROW_ID + 1).into();
    let result = fixture
        .client
        .get_log_otlp(auth("delegate-a"), selected.reference.id.clone(), missing)
        .await;
    assert_eq!(error_status(result), 404);
}

fn detail_batch() -> RecordBatch {
    let record = LogRecord {
        time_unix_nano: u64::MAX,
        body: Some(AnyValue {
            value: Some(Value::IntValue(ROW_ID as i64)),
        }),
        ..Default::default()
    }
    .encode_to_vec();
    let schema = Arc::new(Schema::new(vec![
        Field::new(PAYLOAD_COLUMNS[0], DataType::Binary, true),
        Field::new(PAYLOAD_COLUMNS[1], DataType::Binary, true),
        Field::new(PAYLOAD_COLUMNS[2], DataType::Binary, true),
        Field::new(PAYLOAD_COLUMNS[3], DataType::Utf8, true),
        Field::new(PAYLOAD_COLUMNS[4], DataType::Utf8, true),
        Field::new(ROW_ID_COLUMN, DataType::UInt64, false),
    ]));
    RecordBatch::try_new(
        schema,
        vec![
            Arc::new(BinaryArray::from(vec![Some(record.as_slice())])),
            Arc::new(BinaryArray::from(vec![Some(&[][..])])),
            Arc::new(BinaryArray::from(vec![None::<&[u8]>])),
            Arc::new(StringArray::from(vec![
                "https://example.com/resource-schema",
            ])),
            Arc::new(StringArray::from(vec!["https://example.com/scope-schema"])),
            Arc::new(UInt64Array::from(vec![ROW_ID])),
        ],
    )
    .unwrap()
}
