//! Public generated service fixtures exercise the real SDK writer orchestration.
use std::sync::Arc;

use arrow_schema::{DataType, Field, Schema, SchemaRef};
use o11y_model::{
    ClientId, ContractVersion, InstallationScope, OrgId, ProcessingRevision,
    ResourceStringPromotion, Signal, SignalDestination, SinkId, SinkReference, SinkRevision,
    SinkSnapshot, SinkTag, TableId, logs_processor_revision,
};
use o11y_telemetry::{Logs, Metrics, Traces};
use spiral::api::catalog::objects::{
    Branch, BranchEventId, BranchId, BranchName, CommitId, NamespacePath, NamespaceSegment,
    OperationReceipt, Publication, PublishOperationRequest, PublishOperationResponse,
    ResolvePathRequest, ResolvePathResponse, ResourceDescriptor, ResourceId, ResourceKind,
    ResourceServiceId, ResourceState, VersionId,
};
use spiral::api::scandal::objects::{
    AppendedFragments, ArrowIpcSchema, DescribeTableRequest, FragmentReceipt, PreparedWriteReceipt,
    ScandalError, StoredColumn, TableColumn, TableDescription,
};
use spiral::api::tables::objects::{
    CreateVersionResponse, ReadVersionResponse, SecretToken, SignedAccess, StorageAccess,
    StorageBinding, StorageMode,
};
use spiral::{Client, RemoteScandal, TableSchema};
use uuid::Uuid;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_json, method, path},
};

use crate::{
    LOG_TIMESTAMP_COLUMN, LogWrite, SpiralLogsWriter, SpiralMetricsWriter, SpiralTracesWriter,
    StorageError, logs_schema, metrics_schema, resource_string_column, traces_schema,
};

const PROJECT: &str = "project_append_fixture";

/// ScanDAL's description of a Table with `schema`: every stored field carries a host field ID.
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
            metadata.insert(TableSchema::FIELD_ID_METADATA_KEY, id.clone());
            field.as_ref().clone().with_metadata(metadata)
        })
        .collect();
    let described = Schema::new_with_metadata(fields, schema.metadata().clone());
    TableDescription {
        rollup: None,
        schema: ArrowIpcSchema::from_schema(&described).unwrap(),
        columns: ids
            .into_iter()
            .map(|id| (id, TableColumn::Stored(StoredColumn {})))
            .collect(),
    }
}

struct Fixture {
    server: MockServer,
    client: Client,
    snapshot: SinkSnapshot,
    installation: InstallationScope,
    version: Uuid,
}
impl Fixture {
    async fn new(signal: Signal, target: SchemaRef, schema_status: u16) -> Self {
        Self::at("telemetry", signal, target, schema_status).await
    }

    /// A fixture whose Table is `name` on main.
    async fn at(name: &str, signal: Signal, target: SchemaRef, schema_status: u16) -> Self {
        // SDK usage reporting can outlive the client. Keep it off pooled fixture listeners.
        let server = MockServer::builder().start().await;
        let table = Uuid::new_v4();
        let version = Uuid::now_v7();
        let next = Uuid::now_v7();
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
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/api/catalog/projects/{PROJECT}/initialize")))
            .respond_with(ResponseTemplate::new(200).set_body_json(Branch {
                branch_id: branch,
                created_at_micros: 1_i64.into(),
                deleted_at_micros: None,
                head_commit_id: commit,
                last_branch_event_id: BranchEventId(Uuid::now_v7()),
                name: BranchName("main".into()),
            }))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/api/catalog/projects/{PROJECT}/commits/{commit}/namespace/resolve"
            )))
            .and(body_json(ResolvePathRequest {
                path: NamespacePath(vec![NamespaceSegment(name.into())]),
            }))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(ResolvePathResponse {
                    commit_id: commit,
                    resource: Some(ResourceState {
                        descriptor: ResourceDescriptor {
                            kind: ResourceKind("table".into()),
                            namespace_managed: false,
                            namespace_root: None,
                            resource_id: ResourceId(table),
                            service: ResourceServiceId("arbor".into()),
                        },
                        version_id: VersionId(version),
                    }),
                }),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/api/tables/{table}/versions/{version}")))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(ReadVersionResponse {
                    parent_version_id: None,
                    project_id: PROJECT.into(),
                    root_uri: "spfsu://fixture/".into(),
                    seq_no: 1_u64.into(),
                    state: None,
                }),
            )
            .mount(&server)
            .await;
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
            .mount(&server)
            .await;
        let describe = ResponseTemplate::new(schema_status);
        let describe = if schema_status == 200 {
            describe.set_body_json(description(&target))
        } else {
            let error = match schema_status {
                401 => ScandalError::Unauthenticated {
                    message: "fixture".into(),
                },
                403 => ScandalError::PermissionDenied {
                    operation: "fixture".into(),
                    resource: "fixture".into(),
                },
                404 => ScandalError::NotFound {
                    resource: "fixture".into(),
                },
                503 => ScandalError::Unavailable {
                    message: "fixture".into(),
                },
                _ => ScandalError::InvalidArgument {
                    message: "fixture".into(),
                },
            };
            describe.set_body_json(error.envelope(Uuid::new_v4().to_string()))
        };
        Mock::given(method("POST"))
            .and(path("/tables/describe"))
            .respond_with(describe)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/writes/append"))
            .respond_with(ResponseTemplate::new(200).set_body_json(AppendedFragments {
                receipts: vec![FragmentReceipt {
                    token: "inert-receipt".into(),
                }],
                written: None,
            }))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/writes/finalize"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(PreparedWriteReceipt {
                    base_version: Some(version),
                    resource_id: table,
                    sequence: 2_u64.into(),
                    version_id: next,
                    written: None,
                }),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/api/tables/{table}/versions")))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(CreateVersionResponse {
                    parent_version_id: Some(version),
                    seq_no: 2_u64.into(),
                    version_id: next,
                }),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/api/catalog/projects/{PROJECT}/operations/publish"
            )))
            .respond_with(move |request: &wiremock::Request| {
                let request: PublishOperationRequest =
                    serde_json::from_slice(&request.body).unwrap();
                ResponseTemplate::new(200).set_body_json(PublishOperationResponse::Published(
                    OperationReceipt {
                        operation: request.operation,
                        publication: Publication {
                            commit_id: CommitId(Uuid::now_v7()),
                            parent_commit_id: commit,
                        },
                    },
                ))
            })
            .mount(&server)
            .await;
        let client = Client::builder()
            .api_url(server.uri())
            .bearer_token("inert-fixture-platform-credential")
            .scandal(Arc::new(
                RemoteScandal::new(server.uri().parse().unwrap()).unwrap(),
            ))
            .build()
            .unwrap();
        let snapshot = SinkSnapshot {
            version: ContractVersion::V1,
            reference: SinkReference {
                id: SinkId(Uuid::now_v7()),
                revision: SinkRevision(1.into()),
            },
            installation: InstallationScope {
                organization_id: OrgId::from("org_fixture"),
                installation_id: ClientId::from("inst_fixture"),
            },
            destinations: vec![SignalDestination {
                signal,
                table_id: TableId(table),
                processing: ProcessingRevision {
                    schema: Uuid::now_v7(),
                    processor: Uuid::now_v7(),
                },
            }],
            allowed_producer_ids: vec![],
        };
        Self {
            installation: snapshot.installation.clone(),
            server,
            client,
            snapshot,
            version,
        }
    }
    async fn publish(&self, signal: &Signal) -> Result<(), StorageError> {
        self.publish_with_ingest(signal, None).await
    }

    async fn publish_with_ingest(
        &self,
        signal: &Signal,
        ingest: Option<Arc<crate::IngestTable>>,
    ) -> Result<(), StorageError> {
        let project = self.client.project(PROJECT).unwrap();
        let installation = self.installation.clone();
        let table = self.snapshot.destinations[0].table_id.clone();
        match signal {
            Signal::Logs => {
                let writer = SpiralLogsWriter::new(
                    project,
                    "main".into(),
                    "telemetry".into(),
                    installation,
                    table,
                )
                .unwrap();
                let writer = match ingest {
                    Some(table) => writer.with_ingest_table(table).unwrap(),
                    None => writer,
                };
                writer
                    .publish(
                        &self.snapshot,
                        &Logs::decode(include_bytes!("../../../../fixtures/otel/logs.pb").to_vec())
                            .unwrap(),
                    )
                    .await
            }
            Signal::Traces => {
                let writer = SpiralTracesWriter::new(
                    project,
                    "main".into(),
                    "telemetry".into(),
                    installation,
                    table,
                )
                .unwrap();
                let writer = match ingest {
                    Some(table) => writer.with_ingest_table(table).unwrap(),
                    None => writer,
                };
                writer
                    .publish(
                        &self.snapshot,
                        &Traces::decode(
                            include_bytes!("../../../../fixtures/otel/traces.pb").to_vec(),
                        )
                        .unwrap(),
                    )
                    .await
            }
            Signal::Metrics => {
                let writer = SpiralMetricsWriter::new(
                    project,
                    "main".into(),
                    "telemetry".into(),
                    installation,
                    table,
                )
                .unwrap();
                let writer = match ingest {
                    Some(table) => writer.with_ingest_table(table).unwrap(),
                    None => writer,
                };
                writer
                    .publish(
                        &self.snapshot,
                        &Metrics::decode(
                            include_bytes!("../../../../fixtures/otel/metrics.pb").to_vec(),
                        )
                        .unwrap(),
                    )
                    .await
            }
            Signal::Unknown(_) => unreachable!("fixture only uses the three known signals"),
        }
    }
}
fn schemas() -> [(Signal, SchemaRef); 3] {
    [
        (Signal::Logs, logs_schema()),
        (Signal::Traces, traces_schema()),
        (Signal::Metrics, metrics_schema()),
    ]
}
#[tokio::test]
async fn each_writer_fetches_exact_schema_before_one_append_and_commit() {
    for (signal, schema) in schemas() {
        let mut fields = schema.fields().to_vec();
        fields.reverse();
        fields.push(Arc::new(Field::new(
            "customer_promoted",
            DataType::Utf8,
            true,
        )));
        let fixture = Fixture::new(signal.clone(), Arc::new(Schema::new(fields)), 200).await;
        let result = fixture.publish(&signal).await;
        assert_eq!(
            result,
            Ok(()),
            "paths: {:?}",
            fixture
                .server
                .received_requests()
                .await
                .unwrap()
                .iter()
                .map(|r| r.url.path())
                .collect::<Vec<_>>()
        );
        let requests = fixture.server.received_requests().await.unwrap();
        let schema = requests
            .iter()
            .position(|r| r.url.path() == "/tables/describe")
            .unwrap();
        let described: DescribeTableRequest =
            serde_json::from_slice(&requests[schema].body).unwrap();
        assert_eq!(described.table.version_id, fixture.version);
        let append = requests
            .iter()
            .position(|r| r.url.path() == "/writes/append")
            .unwrap();
        let publish = requests
            .iter()
            .position(|r| r.url.path().ends_with("/operations/publish"))
            .unwrap();
        assert!(schema < append && append < publish);
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.url.path() == "/tables/describe")
                .count(),
            1
        );
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.url.path() == "/writes/append")
                .count(),
            1
        );
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.url.path().ends_with("/operations/publish"))
                .count(),
            1
        );
    }
}
#[tokio::test]
async fn schema_fetch_denial_or_failure_and_incompatible_schema_never_append_or_commit() {
    for (signal, schema) in schemas() {
        for status in [400, 401, 403, 404, 200] {
            let fields = schema.fields()[1..].to_vec();
            let fixture = Fixture::new(signal.clone(), Arc::new(Schema::new(fields)), status).await;
            assert_eq!(
                fixture.publish(&signal).await,
                Err(if matches!(status, 401 | 403 | 404) {
                    StorageError::NotFound
                } else {
                    StorageError::Unavailable
                })
            );
            let ingest = Arc::new(crate::IngestTable::new(
                fixture.snapshot.destinations[0].table_id.clone(),
            ));
            assert_eq!(
                fixture.publish_with_ingest(&signal, Some(ingest)).await,
                Err(if matches!(status, 401 | 403 | 404) {
                    StorageError::NotFound
                } else {
                    StorageError::Unavailable
                })
            );
            let requests = fixture.server.received_requests().await.unwrap();
            assert!(
                requests.iter().any(|r| r.url.path() == "/tables/describe"),
                "paths: {:?}",
                requests.iter().map(|r| r.url.path()).collect::<Vec<_>>()
            );
            assert!(
                !requests.iter().any(|r| r.url.path().starts_with("/writes/")
                    || r.url.path().ends_with("/operations/publish"))
            );
        }
    }
}
#[tokio::test]
async fn snapshot_mismatch_precedes_any_schema_or_write_requests_for_all_signals() {
    for (signal, schema) in schemas() {
        let mut fixture = Fixture::new(signal.clone(), schema, 200).await;
        fixture.snapshot.installation.installation_id = ClientId::from("inst_foreign");
        assert_eq!(fixture.publish(&signal).await, Err(StorageError::NotFound));
        let ingest = Arc::new(crate::IngestTable::new(
            fixture.snapshot.destinations[0].table_id.clone(),
        ));
        assert_eq!(
            fixture.publish_with_ingest(&signal, Some(ingest)).await,
            Err(StorageError::NotFound)
        );
        let requests = fixture.server.received_requests().await.unwrap();
        assert!(
            requests.is_empty(),
            "unexpected request paths for {signal:?}: {:?}",
            requests.iter().map(|r| r.url.path()).collect::<Vec<_>>()
        );
    }
}

#[tokio::test]
async fn temporary_schema_failure_exhausts_public_sdk_retry_without_writing() {
    let fixture = Fixture::new(Signal::Logs, logs_schema(), 503).await;
    assert_eq!(
        fixture.publish(&Signal::Logs).await,
        Err(StorageError::Unavailable)
    );
    let requests = fixture.server.received_requests().await.unwrap();
    assert!(requests.iter().any(|r| r.url.path() == "/tables/describe"));
    assert!(
        !requests.iter().any(|r| r.url.path().starts_with("/writes/")
            || r.url.path().ends_with("/operations/publish"))
    );
}

#[tokio::test]
async fn grouped_logs_with_configured_promotion_use_one_append_and_catalog_publication() {
    let definitions = vec![ResourceStringPromotion {
        column_name: "attr_service".into(),
        attribute_key: "service.name".into(),
    }];
    let mut fields = logs_schema().fields().to_vec();
    fields.push(Arc::new(resource_string_column(&definitions[0]).unwrap()));
    let mut fixture = Fixture::new(Signal::Logs, Arc::new(Schema::new(fields)), 200).await;
    fixture.snapshot.destinations[0].processing.processor =
        logs_processor_revision(&definitions).unwrap();
    let writer = SpiralLogsWriter::new(
        fixture.client.project(PROJECT).unwrap(),
        "main".into(),
        "telemetry".into(),
        fixture.installation.clone(),
        fixture.snapshot.destinations[0].table_id.clone(),
    )
    .unwrap()
    .with_resource_promotions(definitions.clone())
    .unwrap();
    let logs = Logs::decode(include_bytes!("../../../../fixtures/otel/logs.pb").to_vec()).unwrap();
    writer
        .publish_batch(
            &fixture.snapshot,
            &[
                LogWrite {
                    logs: &logs,
                    accepted_at_unix_nanos: 41,
                },
                LogWrite {
                    logs: &logs,
                    accepted_at_unix_nanos: 42,
                },
            ],
        )
        .await
        .unwrap();
    let requests = fixture.server.received_requests().await.unwrap();
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.url.path() == "/tables/describe")
            .count(),
        1
    );
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.url.path() == "/writes/append")
            .count(),
        1
    );
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.url.path().ends_with("/operations/publish"))
            .count(),
        1
    );

    let mut missing = Fixture::new(Signal::Logs, logs_schema(), 200).await;
    missing.snapshot.destinations[0].processing.processor =
        logs_processor_revision(&definitions).unwrap();
    let writer = SpiralLogsWriter::new(
        missing.client.project(PROJECT).unwrap(),
        "main".into(),
        "telemetry".into(),
        missing.installation.clone(),
        missing.snapshot.destinations[0].table_id.clone(),
    )
    .unwrap()
    .with_resource_promotions(definitions)
    .unwrap();
    assert_eq!(
        writer.publish(&missing.snapshot, &logs).await,
        Err(StorageError::Unavailable)
    );
    assert!(
        !missing
            .server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .any(|r| r.url.path().starts_with("/writes/")
                || r.url.path().ends_with("/operations/publish"))
    );
    missing.snapshot.destinations[0].processing.processor = Uuid::new_v4();
    let previous = missing.server.received_requests().await.unwrap().len();
    assert_eq!(
        writer.publish(&missing.snapshot, &logs).await,
        Err(StorageError::Unavailable)
    );
    assert_eq!(
        missing.server.received_requests().await.unwrap().len(),
        previous
    );
}

#[tokio::test]
async fn main_table_ingest_holds_table_and_schema_and_resolves_again_after_a_failure() {
    use spiral::api::scandal::objects::{Segment, WriteSegmentRequest};
    use spiral::api::tables::objects::IngestWriter;
    use spiral_contract::header::decode_header_request;

    for (signal, schema) in schemas() {
        let fixture = Fixture::new(signal.clone(), schema, 200).await;
        let id = &fixture.snapshot.destinations[0].table_id;
        let ingest = Arc::new(crate::LogsIngestTable::new(id.clone()));
        let writer_id = Uuid::now_v7();
        Mock::given(method("POST"))
            .and(path(format!("/api/tables/{id}/ingest-writers")))
            .respond_with(ResponseTemplate::new(200).set_body_json(IngestWriter { writer_id }))
            .expect(1)
            .mount(&fixture.server)
            .await;
        let version = fixture.version;
        let resource_id = id.0;
        let rows = 1_u64;
        let sequences = Arc::new(std::sync::Mutex::new(Vec::new()));
        let received = sequences.clone();
        Mock::given(method("POST"))
            .and(path("/writes/segments"))
            .respond_with(move |r: &wiremock::Request| {
                let request: WriteSegmentRequest =
                    decode_header_request(r.headers["scandal-request"].to_str().unwrap()).unwrap();
                assert_eq!(request.table.table_id, resource_id);
                assert_eq!(request.base, version);
                assert_eq!(request.writer, writer_id);
                assert!(!r.body.is_empty());
                let mut received = received.lock().unwrap();
                received.push(request.sequence.0);
                if received.as_slice() == [0, 1, 2] {
                    return ResponseTemplate::new(503).set_body_json(
                        ScandalError::Unavailable {
                            message: "fixture".into(),
                        }
                        .envelope(Uuid::new_v4().to_string()),
                    );
                }
                ResponseTemplate::new(200).set_body_json(Segment {
                    duplicate: false,
                    rows: rows.into(),
                    sequence: request.sequence,
                    writer: writer_id,
                })
            })
            .mount(&fixture.server)
            .await;
        for expected in [Ok(()), Ok(()), Err(StorageError::Unavailable), Ok(())] {
            assert_eq!(
                fixture
                    .publish_with_ingest(&signal, Some(ingest.clone()))
                    .await,
                expected
            );
        }
        // The failed segment is retried under its writer and number.
        assert_eq!(sequences.lock().unwrap().as_slice(), &[0, 1, 2, 2]);
        let requests = fixture.server.received_requests().await.unwrap();
        // The Table and its schema are resolved on the first write and again after the failure.
        // Branch reads are not counted: the SDK's background fold request also reads `main`.
        for resolution in ["/namespace/resolve", "/tables/describe"] {
            assert_eq!(
                requests
                    .iter()
                    .filter(|r| r.url.path().ends_with(resolution))
                    .count(),
                2,
                "{resolution}"
            );
        }
        assert!(!requests.iter().any(|r| {
            matches!(r.url.path(), "/writes/append" | "/writes/finalize")
                || r.url.path().ends_with("/operations/publish")
        }));
    }
}

#[tokio::test]
async fn all_signals_accept_segments_without_catalog_publication() {
    use spiral::api::scandal::objects::{Segment, WriteSegmentRequest};
    use spiral::api::tables::objects::IngestWriter;
    use spiral_contract::header::decode_header_request;

    for (signal, schema) in schemas() {
        let fixture = Fixture::new(signal.clone(), schema, 200).await;
        let id = fixture.snapshot.destinations[0].table_id.clone();
        let ingest = Arc::new(crate::IngestTable::new(id.clone()));
        let writer_id = Uuid::now_v7();
        Mock::given(method("POST"))
            .and(path(format!("/api/tables/{id}/ingest-writers")))
            .respond_with(ResponseTemplate::new(200).set_body_json(IngestWriter { writer_id }))
            .expect(1)
            .mount(&fixture.server)
            .await;
        Mock::given(method("POST"))
            .and(path("/writes/segments"))
            .respond_with(move |r: &wiremock::Request| {
                let request: WriteSegmentRequest =
                    decode_header_request(r.headers["scandal-request"].to_str().unwrap()).unwrap();
                assert_eq!(request.table.table_id, id.0);
                assert!(!r.body.is_empty());
                ResponseTemplate::new(200).set_body_json(Segment {
                    duplicate: false,
                    rows: 1_u64.into(),
                    sequence: request.sequence,
                    writer: writer_id,
                })
            })
            .expect(2)
            .mount(&fixture.server)
            .await;
        for _ in 0..2 {
            assert_eq!(
                fixture
                    .publish_with_ingest(&signal, Some(ingest.clone()))
                    .await,
                Ok(())
            );
        }
        let requests = fixture.server.received_requests().await.unwrap();
        for resolution in ["/namespace/resolve", "/tables/describe"] {
            assert_eq!(
                requests
                    .iter()
                    .filter(|r| r.url.path().ends_with(resolution))
                    .count(),
                1
            );
        }
        assert!(!requests.iter().any(|r| {
            matches!(r.url.path(), "/writes/append" | "/writes/finalize")
                || r.url.path().ends_with("/operations/publish")
        }));
    }
}

#[tokio::test]
async fn a_log_table_without_its_timestamp_gains_it_before_appending() {
    let fields: Vec<_> = logs_schema()
        .fields()
        .iter()
        .filter(|field| field.name() != LOG_TIMESTAMP_COLUMN)
        .cloned()
        .collect();
    let fixture = Fixture::new(Signal::Logs, Arc::new(Schema::new(fields)), 200).await;
    // The fixture keeps describing the old schema, as when the change is not visible or the
    // installation could not publish it: the writer publishes the added column, reads the
    // Table again and still stores the logs, without the column.
    assert_eq!(fixture.publish(&Signal::Logs).await, Ok(()));
    let paths: Vec<_> = fixture
        .server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.url.path().to_owned())
        .collect();
    let position = |suffix: &str| paths.iter().position(|path| path.ends_with(suffix));
    let edited = position("/writes/finalize").unwrap();
    let published = position("/operations/publish").unwrap();
    let appended = position("/writes/append").unwrap();
    assert!(edited < published && published < appended);
    assert_eq!(
        paths
            .iter()
            .filter(|path| path.as_str() == "/tables/describe")
            .count(),
        2
    );
}

#[tokio::test]
async fn a_project_sink_writer_ingests_into_the_signal_table_named_on_main() {
    use spiral::api::scandal::objects::{Segment, WriteSegmentRequest};
    use spiral::api::tables::objects::IngestWriter;
    use spiral_contract::header::decode_header_request;

    let tag: SinkTag = "k3x9".parse().unwrap();
    for (signal, schema) in schemas() {
        let name = crate::project_sink_table(&signal, &tag).unwrap();
        let fixture = Fixture::at(&name, signal.clone(), schema, 200).await;
        let id = &fixture.snapshot.destinations[0].table_id;
        let table = id.0;
        let writer_id = Uuid::now_v7();
        Mock::given(method("POST"))
            .and(path(format!("/api/tables/{id}/ingest-writers")))
            .respond_with(ResponseTemplate::new(200).set_body_json(IngestWriter { writer_id }))
            .expect(1)
            .mount(&fixture.server)
            .await;
        Mock::given(method("POST"))
            .and(path("/writes/segments"))
            .respond_with(move |r: &wiremock::Request| {
                let request: WriteSegmentRequest =
                    decode_header_request(r.headers["scandal-request"].to_str().unwrap()).unwrap();
                assert_eq!(request.table.table_id, table);
                assert_eq!(request.writer, writer_id);
                assert!(!r.body.is_empty());
                ResponseTemplate::new(200).set_body_json(Segment {
                    duplicate: false,
                    rows: 1_u64.into(),
                    sequence: request.sequence,
                    writer: writer_id,
                })
            })
            .expect(2)
            .mount(&fixture.server)
            .await;
        let writer =
            crate::ProjectSinkWriter::new(fixture.client.project(PROJECT).unwrap(), tag.clone());
        let logs =
            Logs::decode(include_bytes!("../../../../fixtures/otel/logs.pb").to_vec()).unwrap();
        let traces =
            Traces::decode(include_bytes!("../../../../fixtures/otel/traces.pb").to_vec()).unwrap();
        let metrics =
            Metrics::decode(include_bytes!("../../../../fixtures/otel/metrics.pb").to_vec())
                .unwrap();
        let telemetry = || match signal {
            Signal::Logs => crate::SinkTelemetry::Logs(&logs),
            Signal::Traces => crate::SinkTelemetry::Traces(&traces),
            _ => crate::SinkTelemetry::Metrics(&metrics),
        };
        for _ in 0..2 {
            assert_eq!(writer.write(telemetry()).await, Ok(()));
        }
        // One resolution serves both writes, and nothing is published to Catalog.
        let requests = fixture.server.received_requests().await.unwrap();
        for resolution in ["/namespace/resolve", "/tables/describe"] {
            assert_eq!(
                requests
                    .iter()
                    .filter(|r| r.url.path().ends_with(resolution))
                    .count(),
                1,
                "{resolution}"
            );
        }
        assert!(!requests.iter().any(|r| {
            matches!(r.url.path(), "/writes/append" | "/writes/finalize")
                || r.url.path().ends_with("/operations/publish")
        }));
    }
}

#[tokio::test]
async fn a_project_sink_table_unlike_what_o11y_writes_is_refused_before_writing() {
    let mut fields = logs_schema().fields().to_vec();
    fields.push(Arc::new(Field::new("resource.", DataType::Utf8, true)));
    let fixture = Fixture::at(
        "o11y_logs_k3x9",
        Signal::Logs,
        Arc::new(Schema::new(fields)),
        200,
    )
    .await;
    let writer = crate::ProjectSinkWriter::new(
        fixture.client.project(PROJECT).unwrap(),
        "k3x9".parse().unwrap(),
    );
    let logs = Logs::decode(include_bytes!("../../../../fixtures/otel/logs.pb").to_vec()).unwrap();
    assert_eq!(
        writer.write(crate::SinkTelemetry::Logs(&logs)).await,
        Err(StorageError::Mismatched)
    );
    let requests = fixture.server.received_requests().await.unwrap();
    assert!(
        !requests
            .iter()
            .any(|r| r.url.path().starts_with("/writes/")
                || r.url.path().ends_with("/ingest-writers"))
    );
}
