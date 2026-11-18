use arrow_array::{Array, BinaryArray, Int32Array, StringArray, UInt64Array};
use o11y_model::{
    ClientId, ContractVersion, InstallationScope, OrgId, ProcessingRevision, Signal,
    SignalDestination, SinkId, SinkReference, SinkRevision, SinkSnapshot, TableId,
};
use o11y_telemetry::{
    Logs,
    otlp::{
        collector::logs::v1::ExportLogsServiceRequest,
        common::v1::{
            AnyValue, ArrayValue, InstrumentationScope, KeyValue, KeyValueList, any_value::Value,
        },
        logs::v1::{LogRecord, ResourceLogs, ScopeLogs},
        resource::v1::Resource,
    },
};
use prost::Message;
use spiral::api::scandal::objects::ScandalError;
use spiral::api::tables::objects::TablesError;
use spiral::{Client, Error as SdkError};
use spiral_contract::call::CallError;
use uuid::Uuid;

use std::time::{Duration, Instant};

use crate::{
    HELD_TABLE_REUSE, IngestBinding, LogWrite, LogWriteSize, LogsIngestTable, MAX_LOG_WRITES,
    SpiralLogsWriter, StorageError, log_write_size, logs_schema, project_log_writes, project_logs,
    storage_error,
};

fn snapshot() -> SinkSnapshot {
    SinkSnapshot {
        version: ContractVersion::V1,
        reference: SinkReference {
            id: SinkId(Uuid::new_v4()),
            revision: SinkRevision(1.into()),
        },
        installation: InstallationScope {
            organization_id: OrgId::from("org_test"),
            installation_id: ClientId::from("inst_test"),
        },
        destinations: vec![SignalDestination {
            signal: Signal::Logs,
            table_id: TableId(Uuid::new_v4()),
            processing: ProcessingRevision {
                schema: Uuid::new_v4(),
                processor: Uuid::new_v4(),
            },
        }],
        allowed_producer_ids: vec![],
    }
}
fn value(value: Value) -> AnyValue {
    AnyValue { value: Some(value) }
}
fn request(
    records: Vec<LogRecord>,
    resource: Option<Resource>,
    scope: Option<InstrumentationScope>,
) -> Logs {
    Logs::decode(
        ExportLogsServiceRequest {
            resource_logs: vec![ResourceLogs {
                resource,
                schema_url: "resource-schema".into(),
                scope_logs: vec![ScopeLogs {
                    scope,
                    schema_url: "scope-schema".into(),
                    log_records: records,
                }],
            }],
        }
        .encode_to_vec(),
    )
    .unwrap()
}
fn binary<'a>(batch: &'a arrow_array::RecordBatch, name: &str) -> &'a BinaryArray {
    batch
        .column_by_name(name)
        .unwrap()
        .as_any()
        .downcast_ref()
        .unwrap()
}

#[test]
fn native_search_columns_and_official_protobuf_preserve_typed_values() {
    let values = vec![
        value(Value::IntValue(i64::MIN)),
        value(Value::IntValue(i64::MAX)),
        value(Value::DoubleValue(f64::from_bits(0x7ff8_0000_0000_0123))),
        value(Value::BoolValue(false)),
        value(Value::BytesValue(vec![0, 255])),
        value(Value::StringValue(String::new())),
        AnyValue { value: None },
        value(Value::ArrayValue(ArrayValue { values: vec![] })),
        value(Value::KvlistValue(KeyValueList {
            values: vec![KeyValue {
                key: "nested".into(),
                value: None,
                key_strindex: 0,
            }],
        })),
        value(Value::StringValueStrindex(7)),
    ];
    let record = LogRecord {
        time_unix_nano: u64::MAX,
        observed_time_unix_nano: 42,
        severity_number: 99,
        severity_text: "custom".into(),
        body: Some(value(Value::ArrayValue(ArrayValue { values }))),
        attributes: vec![KeyValue {
            key: "attribute".into(),
            value: Some(value(Value::BytesValue(vec![3]))),
            key_strindex: 0,
        }],
        trace_id: vec![1; 16],
        span_id: vec![2; 8],
        flags: u32::MAX,
        dropped_attributes_count: 4,
        event_name: "test.event".into(),
    };
    let resource = Resource {
        attributes: vec![KeyValue {
            key: "service.name".into(),
            value: Some(value(Value::StringValue("checkout".into()))),
            key_strindex: 0,
        }],
        dropped_attributes_count: 9,
        ..Default::default()
    };
    let scope = InstrumentationScope {
        name: "scope".into(),
        version: "1.2".into(),
        attributes: vec![],
        dropped_attributes_count: 3,
    };
    let logs = request(
        vec![record.clone()],
        Some(resource.clone()),
        Some(scope.clone()),
    );
    let batch = project_logs(&logs, &snapshot(), 88).unwrap();
    assert_eq!(batch.num_rows(), 1);
    assert_eq!(
        batch
            .column_by_name("time_unix_nano")
            .unwrap()
            .as_any()
            .downcast_ref::<UInt64Array>()
            .unwrap()
            .value(0),
        u64::MAX
    );
    assert_eq!(
        batch
            .column_by_name("severity_number")
            .unwrap()
            .as_any()
            .downcast_ref::<Int32Array>()
            .unwrap()
            .value(0),
        99
    );
    assert_eq!(
        batch
            .column_by_name("service_name")
            .unwrap()
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap()
            .value(0),
        "checkout"
    );
    assert!(batch.column_by_name("body_text").unwrap().is_null(0));
    assert_eq!(binary(&batch, "trace_id").value(0), record.trace_id);
    // Compare encoded bytes so NaN payload bits are checked without float equality.
    assert_eq!(
        LogRecord::decode(binary(&batch, "log_record_proto").value(0))
            .unwrap()
            .encode_to_vec(),
        record.encode_to_vec()
    );
    assert_eq!(
        Resource::decode(binary(&batch, "resource_proto").value(0))
            .unwrap()
            .encode_to_vec(),
        resource.encode_to_vec()
    );
    assert_eq!(
        InstrumentationScope::decode(binary(&batch, "scope_proto").value(0)).unwrap(),
        scope
    );
}

#[test]
fn stable_schema_null_presence_and_empty_export() {
    let snapshot = snapshot();
    let absent = project_logs(
        &request(
            vec![LogRecord {
                body: Some(value(Value::StringValue("hello".into()))),
                ..Default::default()
            }],
            None,
            None,
        ),
        &snapshot,
        1,
    )
    .unwrap();
    let present = project_logs(
        &request(
            vec![LogRecord::default()],
            Some(Resource::default()),
            Some(InstrumentationScope::default()),
        ),
        &snapshot,
        1,
    )
    .unwrap();
    assert_eq!(absent.schema(), present.schema());
    assert_eq!(absent.schema(), logs_schema());
    assert!(binary(&absent, "resource_proto").is_null(0));
    assert!(!binary(&present, "resource_proto").is_null(0));
    assert_eq!(binary(&present, "resource_proto").value(0), b"");
    assert_eq!(
        absent
            .column_by_name("body_text")
            .unwrap()
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap()
            .value(0),
        "hello"
    );
    let empty = project_logs(&Logs::decode(vec![]).unwrap(), &snapshot, 1).unwrap();
    assert_eq!(empty.num_rows(), 0);
    assert_eq!(empty.schema(), absent.schema());
}

#[test]
fn invalid_targets_and_repeated_context_amplification_fail_before_io() {
    let snapshot = snapshot();
    let client = Client::builder()
        .api_url("https://api.example")
        .scandal_url("https://scandal.example")
        .build()
        .unwrap();
    let writer = SpiralLogsWriter::new(
        client.project("project_test").unwrap(),
        "main".into(),
        "logs".into(),
        snapshot.installation.clone(),
        snapshot.destinations[0].table_id.clone(),
    )
    .unwrap();
    writer.validate_snapshot(&snapshot).unwrap();
    let mut wrong = snapshot.clone();
    wrong.destinations[0].table_id = TableId(Uuid::new_v4());
    assert_eq!(
        writer.validate_snapshot(&wrong),
        Err(StorageError::NotFound)
    );
    wrong = snapshot.clone();
    wrong.installation.installation_id = ClientId::from("inst_other");
    assert_eq!(
        writer.validate_snapshot(&wrong),
        Err(StorageError::NotFound)
    );
    wrong = snapshot.clone();
    wrong.destinations[0].signal = Signal::Metrics;
    assert_eq!(writer.validate_snapshot(&wrong), Err(StorageError::Invalid));
    let resource = Resource {
        attributes: vec![KeyValue {
            key: "large".into(),
            value: Some(value(Value::StringValue("x".repeat(1024 * 1024)))),
            key_strindex: 0,
        }],
        ..Default::default()
    };
    let amplified = request(vec![LogRecord::default(); 20], Some(resource), None);
    assert!(amplified.raw().len() < 2 * 1024 * 1024);
    assert_eq!(log_write_size(&amplified), Err(StorageError::Invalid));
    assert!(matches!(
        project_logs(&amplified, &snapshot, 1),
        Err(StorageError::Invalid)
    ));
    let too_many = request(vec![LogRecord::default(); 10_001], None, None);
    assert!(matches!(
        project_logs(&too_many, &snapshot, 1),
        Err(StorageError::Invalid)
    ));
}

#[test]
fn grouped_writes_charge_total_bytes_rows_and_context_before_projection() {
    let snapshot = snapshot();
    let empty = Logs::decode(vec![]).unwrap();
    let empties = [LogWrite {
        logs: &empty,
        accepted_at_unix_nanos: 1,
    }; MAX_LOG_WRITES + 1];
    assert_eq!(
        project_log_writes(&empties, &snapshot),
        Err(StorageError::Invalid)
    );

    let many_rows = request(vec![LogRecord::default(); 5_001], None, None);
    let raw_only = request(
        vec![],
        Some(Resource {
            attributes: vec![KeyValue {
                value: Some(value(Value::BytesValue(vec![0; 8 * 1024 * 1024]))),
                ..Default::default()
            }],
            ..Default::default()
        }),
        None,
    );
    let repeated_context = request(
        vec![LogRecord::default(); 9],
        None,
        Some(InstrumentationScope {
            name: "s".repeat(1024 * 1024),
            ..Default::default()
        }),
    );
    assert_eq!(log_write_size(&raw_only).unwrap().projected_bytes, 0);
    let repeated_size = log_write_size(&repeated_context).unwrap();
    assert_eq!(repeated_size.rows, 9);
    assert!(repeated_size.projected_bytes > repeated_size.raw_bytes * 8);
    for logs in [&many_rows, &raw_only, &repeated_context] {
        let size = log_write_size(logs).unwrap();
        assert_eq!(size.checked_add(size), Err(StorageError::Invalid));
        assert_eq!(
            project_log_writes(
                &[LogWrite {
                    logs,
                    accepted_at_unix_nanos: 1,
                }; 2],
                &snapshot,
            ),
            Err(StorageError::Invalid)
        );
    }
    assert_eq!(
        LogWriteSize {
            raw_bytes: usize::MAX,
            ..LogWriteSize::default()
        }
        .checked_add(log_write_size(&raw_only).unwrap()),
        Err(StorageError::Invalid)
    );
}

#[test]
fn sdk_failures_are_opaque_and_preserve_retryable_dependencies() {
    assert_eq!(
        storage_error(SdkError::NotFound("private path".into())),
        StorageError::NotFound
    );
    assert_eq!(
        storage_error(SdkError::Arbor(Box::new(
            CallError::<TablesError>::permission_denied("write", "private table")
        ))),
        StorageError::NotFound
    );
    assert_eq!(
        storage_error(SdkError::Scandal(ScandalError::PermissionDenied {
            operation: "write".into(),
            resource: "private table".into()
        })),
        StorageError::NotFound
    );
    assert_eq!(
        storage_error(SdkError::Arbor(Box::new(
            CallError::<TablesError>::transport(std::io::Error::other(
                "secret dependency diagnostic"
            ))
        ))),
        StorageError::Unavailable
    );
    assert_eq!(
        storage_error(SdkError::Scandal(ScandalError::StorageUnavailable {
            message: "private storage error".into()
        })),
        StorageError::Unavailable
    );
    assert_eq!(
        StorageError::Unavailable.to_string(),
        "storage temporarily unavailable"
    );
}

#[tokio::test]
async fn authenticated_empty_export_does_not_touch_the_network() {
    let snapshot = snapshot();
    let client = Client::builder()
        .api_url("https://api.example")
        .scandal_url("https://scandal.example")
        .build()
        .unwrap();
    let writer = SpiralLogsWriter::new(
        client.project("project_test").unwrap(),
        "main".into(),
        "logs".into(),
        snapshot.installation.clone(),
        snapshot.destinations[0].table_id.clone(),
    )
    .unwrap();
    writer
        .publish(&snapshot, &Logs::decode(vec![]).unwrap())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_held_ingest_table_serves_only_its_binding_until_it_expires_or_goes_stale() {
    let client = Client::builder()
        .api_url("https://api.example")
        .scandal_url("https://scandal.example")
        .build()
        .unwrap();
    let id = TableId(Uuid::new_v4());
    let ingest = LogsIngestTable::new(id.clone());
    let binding = IngestBinding {
        installation: snapshot().installation,
        project_id: "project_test".into(),
        branch: "main".into(),
        path: "logs".into(),
    };
    let now = Instant::now();
    let table = client.table_by_id(id.0, Uuid::now_v7());
    ingest
        .hold(binding.clone(), table, logs_schema(), now)
        .unwrap();
    let last = now + HELD_TABLE_REUSE - Duration::from_millis(1);
    assert!(ingest.fresh(&binding, last).unwrap().is_some());
    assert!(
        ingest
            .fresh(&binding, now + HELD_TABLE_REUSE)
            .unwrap()
            .is_none()
    );
    let other_path = IngestBinding {
        path: "other".into(),
        ..binding.clone()
    };
    assert!(ingest.fresh(&other_path, now).unwrap().is_none());
    ingest.mark_stale().unwrap();
    assert!(ingest.fresh(&binding, now).unwrap().is_none());
}
