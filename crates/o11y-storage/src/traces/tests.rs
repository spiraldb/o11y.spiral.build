use arrow_array::{Array, BinaryArray, Int32Array, StringArray, UInt64Array};
use o11y_model::{
    ClientId, ContractVersion, OrgId, ProcessingRevision, SignalDestination, SinkId, SinkReference,
    SinkRevision,
};
use o11y_telemetry::otlp::{
    collector::trace::v1::ExportTraceServiceRequest,
    common::v1::{AnyValue, InstrumentationScope, KeyValue, any_value::Value},
    resource::v1::Resource,
    trace::v1::{
        ResourceSpans, ScopeSpans, Span, Status,
        span::{Event, Link},
    },
};
use prost::Message;
use spiral::Client;
use uuid::Uuid;

use super::*;
use crate::{project_traces, traces_schema};

pub(crate) fn snapshot() -> SinkSnapshot {
    SinkSnapshot {
        version: ContractVersion::V1,
        reference: SinkReference {
            id: SinkId(Uuid::new_v4()),
            revision: SinkRevision(1.into()),
        },
        installation: InstallationScope {
            organization_id: OrgId::from("org_traces"),
            installation_id: ClientId::from("inst_traces"),
        },
        destinations: vec![
            SignalDestination {
                signal: Signal::Logs,
                table_id: TableId(Uuid::new_v4()),
                processing: ProcessingRevision {
                    schema: Uuid::new_v4(),
                    processor: Uuid::new_v4(),
                },
            },
            SignalDestination {
                signal: Signal::Traces,
                table_id: TableId(Uuid::new_v4()),
                processing: ProcessingRevision {
                    schema: Uuid::new_v4(),
                    processor: Uuid::new_v4(),
                },
            },
        ],
        allowed_producer_ids: vec![],
    }
}
pub(crate) fn request(
    spans: Vec<Span>,
    resource: Option<Resource>,
    scope: Option<InstrumentationScope>,
) -> Traces {
    Traces::decode(
        ExportTraceServiceRequest {
            resource_spans: vec![ResourceSpans {
                resource,
                scope_spans: vec![ScopeSpans {
                    scope,
                    spans,
                    schema_url: "scope-schema".into(),
                }],
                schema_url: "resource-schema".into(),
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
fn native_projection_and_official_span_roundtrip_preserve_events_links_and_duplicates() {
    let attribute = KeyValue {
        key: "precise".into(),
        value: Some(AnyValue {
            value: Some(Value::IntValue(i64::MAX)),
        }),
        key_strindex: 0,
    };
    let span = Span {
        trace_id: vec![1; 16],
        span_id: vec![2; 8],
        parent_span_id: vec![9; 8],
        name: "operation".into(),
        kind: 99,
        start_time_unix_nano: u64::MAX,
        end_time_unix_nano: 0,
        trace_state: "vendor=value".into(),
        flags: u32::MAX,
        attributes: vec![attribute.clone()],
        events: vec![Event {
            time_unix_nano: 42,
            name: "event".into(),
            attributes: vec![attribute.clone()],
            dropped_attributes_count: 3,
        }],
        links: vec![Link {
            trace_id: vec![4; 16],
            span_id: vec![5; 8],
            trace_state: "linked=value".into(),
            attributes: vec![attribute],
            flags: 7,
            dropped_attributes_count: 2,
        }],
        status: Some(Status {
            code: 99,
            message: "custom".into(),
        }),
        dropped_attributes_count: 8,
        dropped_events_count: 9,
        dropped_links_count: 10,
    };
    let resource = Resource {
        attributes: vec![KeyValue {
            key: "service.name".into(),
            value: Some(AnyValue {
                value: Some(Value::StringValue("checkout".into())),
            }),
            key_strindex: 0,
        }],
        ..Default::default()
    };
    let scope = InstrumentationScope {
        name: "scope".into(),
        version: "1".into(),
        ..Default::default()
    };
    let batch = project_traces(
        &request(
            vec![span.clone(), span.clone()],
            Some(resource.clone()),
            Some(scope.clone()),
        ),
        &snapshot(),
        17,
    )
    .unwrap();
    assert_eq!(batch.schema(), traces_schema());
    assert!(batch.column_by_name("timestamp").unwrap().is_null(0));
    assert_eq!(batch.num_rows(), 2);
    assert_eq!(
        batch
            .column_by_name("start_time_unix_nano")
            .unwrap()
            .as_any()
            .downcast_ref::<UInt64Array>()
            .unwrap()
            .value(0),
        u64::MAX
    );
    assert_eq!(
        batch
            .column_by_name("kind")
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
    for row in 0..2 {
        assert_eq!(
            Span::decode(binary(&batch, "span_proto").value(row))
                .unwrap()
                .encode_to_vec(),
            span.encode_to_vec()
        );
        assert_eq!(
            Resource::decode(binary(&batch, "resource_proto").value(row)).unwrap(),
            resource
        );
        assert_eq!(
            InstrumentationScope::decode(binary(&batch, "scope_proto").value(row)).unwrap(),
            scope
        );
        assert_eq!(binary(&batch, "parent_span_id").value(row), vec![9; 8]);
    }
}

#[test]
fn nullable_context_status_and_bounds_are_explicit() {
    let absent =
        project_traces(&request(vec![Span::default()], None, None), &snapshot(), 1).unwrap();
    let present = project_traces(
        &request(
            vec![Span {
                status: Some(Status::default()),
                ..Default::default()
            }],
            Some(Resource::default()),
            Some(InstrumentationScope::default()),
        ),
        &snapshot(),
        1,
    )
    .unwrap();
    assert_eq!(absent.schema(), present.schema());
    assert!(absent.column_by_name("status_code").unwrap().is_null(0));
    assert!(!present.column_by_name("status_code").unwrap().is_null(0));
    assert!(binary(&absent, "resource_proto").is_null(0));
    assert!(!binary(&present, "resource_proto").is_null(0));
    let empty = project_traces(&Traces::decode(vec![]).unwrap(), &snapshot(), 1).unwrap();
    assert_eq!(empty.num_rows(), 0);
    assert_eq!(empty.schema(), traces_schema());
    let amplified = request(
        vec![Span::default(); 20],
        Some(Resource {
            attributes: vec![KeyValue {
                key: "large".into(),
                value: Some(AnyValue {
                    value: Some(Value::StringValue("x".repeat(1024 * 1024))),
                }),
                key_strindex: 0,
            }],
            ..Default::default()
        }),
        None,
    );
    assert!(amplified.raw().len() < 2 * 1024 * 1024);
    assert!(matches!(
        project_traces(&amplified, &snapshot(), 1),
        Err(StorageError::Invalid)
    ));
    assert!(matches!(
        project_traces(
            &request(vec![Span::default(); 10_001], None, None),
            &snapshot(),
            1
        ),
        Err(StorageError::Invalid)
    ));
}

#[tokio::test]
async fn writer_checks_trace_destination_and_empty_export_without_network() {
    let snapshot = snapshot();
    let client = Client::builder()
        .api_url("https://api.example")
        .scandal_url("https://scandal.example")
        .build()
        .unwrap();
    let writer = SpiralTracesWriter::new(
        client.project("project_traces").unwrap(),
        "main".into(),
        "spans".into(),
        snapshot.installation.clone(),
        snapshot.destinations[1].table_id.clone(),
    )
    .unwrap();
    writer.validate_snapshot(&snapshot).unwrap();
    writer
        .publish(&snapshot, &Traces::decode(vec![]).unwrap())
        .await
        .unwrap();
    let mut wrong = snapshot.clone();
    wrong.destinations[1].table_id = TableId(Uuid::new_v4());
    assert_eq!(
        writer.validate_snapshot(&wrong),
        Err(StorageError::NotFound)
    );
    let mut wrong = snapshot.clone();
    wrong.installation.installation_id = ClientId::from("inst_other");
    assert_eq!(
        writer.validate_snapshot(&wrong),
        Err(StorageError::NotFound)
    );
    let mut wrong = snapshot;
    wrong.destinations.remove(1);
    assert_eq!(writer.validate_snapshot(&wrong), Err(StorageError::Invalid));
}
