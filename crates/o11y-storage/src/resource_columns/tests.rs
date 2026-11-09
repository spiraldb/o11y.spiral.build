use std::collections::HashMap;

use arrow_array::{Array, BinaryArray, StringArray};
use arrow_schema::Schema;
use o11y_model::{
    ClientId, ContractVersion, InstallationScope, OrgId, ProcessingRevision, SignalDestination,
    SinkId, SinkReference, SinkRevision, TableId,
};
use o11y_telemetry::otlp::{
    collector::logs::v1::ExportLogsServiceRequest,
    common::v1::{AnyValue, KeyValue},
    logs::v1::{LogRecord, ResourceLogs, ScopeLogs},
};
use prost::Message;
use uuid::Uuid;

use super::*;
fn definition(column: &str, key: &str) -> ResourceStringPromotion {
    ResourceStringPromotion {
        column_name: column.into(),
        attribute_key: key.into(),
    }
}
fn snapshot(defs: &[ResourceStringPromotion]) -> SinkSnapshot {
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
                processor: logs_processor_revision(defs).unwrap(),
            },
        }],
        allowed_producer_ids: vec![],
    }
}
fn attribute(key: &str, value: Value) -> KeyValue {
    KeyValue {
        key: key.into(),
        value: Some(AnyValue { value: Some(value) }),
        key_strindex: 0,
    }
}
fn logs(groups: Vec<(Vec<KeyValue>, usize)>) -> Logs {
    Logs::decode(
        ExportLogsServiceRequest {
            resource_logs: groups
                .into_iter()
                .map(|(attributes, count)| ResourceLogs {
                    resource: Some(Resource {
                        attributes,
                        ..Default::default()
                    }),
                    scope_logs: vec![ScopeLogs {
                        log_records: vec![
                            LogRecord {
                                time_unix_nano: 11,
                                ..Default::default()
                            };
                            count
                        ],
                        ..Default::default()
                    }],
                    ..Default::default()
                })
                .collect(),
        }
        .encode_to_vec(),
    )
    .unwrap()
}
fn schema(defs: &[ResourceStringPromotion]) -> SchemaRef {
    let mut fields = logs_schema().fields().to_vec();
    fields.extend(
        defs.iter()
            .map(|d| Arc::new(resource_string_column(d).unwrap())),
    );
    fields.push(Arc::new(Field::new(
        "customer_unconfigured",
        DataType::Utf8,
        true,
    )));
    fields.reverse();
    Arc::new(Schema::new(fields))
}
#[test]
fn native_strings_preserve_context_order_empty_missing_and_nonstring_without_changing_original_arrays()
 {
    let defs = [
        definition("attr_environment", " environment "),
        definition("attr_region", "地域"),
    ];
    let logs = logs(vec![
        (
            vec![
                attribute(" environment ", Value::StringValue("prod".into())),
                attribute("地域", Value::StringValue("東京".into())),
            ],
            2,
        ),
        (
            vec![
                attribute(" environment ", Value::StringValue("".into())),
                attribute("地域", Value::IntValue(42)),
            ],
            1,
        ),
        (vec![], 1),
    ]);
    let snapshot = snapshot(&defs);
    let original = project_logs(&logs, &snapshot, 19).unwrap();
    let projected =
        project_resource_columns(&logs, original.clone(), &schema(&defs), &defs).unwrap();
    for field in original.schema().fields() {
        assert!(Arc::ptr_eq(
            original.column_by_name(field.name()).unwrap(),
            projected.column_by_name(field.name()).unwrap()
        ));
    }
    let env = projected
        .column_by_name("attr_environment")
        .unwrap()
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap();
    assert_eq!(
        env.iter().collect::<Vec<_>>(),
        vec![Some("prod"), Some("prod"), Some(""), None]
    );
    let region = projected
        .column_by_name("attr_region")
        .unwrap()
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap();
    assert_eq!(
        region.iter().collect::<Vec<_>>(),
        vec![Some("東京"), Some("東京"), None, None]
    );
    assert_eq!(
        projected
            .column_by_name("customer_unconfigured")
            .unwrap()
            .null_count(),
        4
    );
    assert_eq!(
        project_logs_for_schema(&logs, &snapshot, 19, &schema(&defs), &defs).unwrap(),
        projected
    );
    let resources = projected
        .column_by_name("resource_proto")
        .unwrap()
        .as_any()
        .downcast_ref::<BinaryArray>()
        .unwrap();
    assert_eq!(
        Resource::decode(resources.value(2)).unwrap().attributes[0]
            .value
            .as_ref()
            .unwrap()
            .value,
        Some(Value::StringValue("".into()))
    );
}
#[test]
fn duplicate_selected_keys_are_invalid_but_unselected_data_is_retained() {
    let defs = [definition("attr_env", "env")];
    for pair in [
        (
            Value::StringValue("a".into()),
            Value::StringValue("a".into()),
        ),
        (Value::StringValue("a".into()), Value::IntValue(3)),
    ] {
        let input = logs(vec![(
            vec![attribute("env", pair.0), attribute("env", pair.1)],
            1,
        )]);
        assert_eq!(
            project_logs_for_schema(&input, &snapshot(&defs), 1, &schema(&defs), &defs),
            Err(StorageError::Invalid)
        );
        assert!(project_logs_for_schema(&input, &snapshot(&[]), 1, &schema(&[]), &[]).is_ok());
    }
}
#[test]
fn malformed_configuration_and_incompatible_schema_fail_without_coercion() {
    let defs = [definition("attr_env", "env")];
    assert_eq!(
        validate_log_resource_columns(&logs_schema(), &defs),
        Err(StorageError::Unavailable)
    );
    for field in [
        Field::new("attr_env", DataType::Int64, true),
        Field::new("attr_env", DataType::Utf8, false),
    ] {
        let mut fields = logs_schema().fields().to_vec();
        fields.push(Arc::new(field));
        assert_eq!(
            validate_log_resource_columns(&Arc::new(Schema::new(fields)), &defs),
            Err(StorageError::Unavailable)
        );
    }
    let mut target = logs_schema().fields().to_vec();
    target[0] = Arc::new(
        target[0]
            .as_ref()
            .clone()
            .with_metadata(HashMap::from([("changed".into(), "yes".into())])),
    );
    assert_eq!(
        validate_log_resource_columns(&Arc::new(Schema::new(target)), &[]),
        Err(StorageError::Unavailable)
    );
    assert_eq!(
        resource_string_column(&definition("body_text", "env")),
        Err(StorageError::Invalid)
    );
    let input = logs(vec![(vec![], 1)]);
    let mut wrong = snapshot(&defs);
    wrong.destinations[0].processing.processor = Uuid::new_v4();
    assert_eq!(
        project_logs_for_schema(&input, &wrong, 1, &schema(&defs), &defs),
        Err(StorageError::Unavailable)
    );
}
#[test]
fn repeated_value_allocation_is_bounded_and_zero_rows_remain_typed() {
    let defs = (0..16)
        .map(|i| definition(&format!("attr_key{i}"), &format!("key{i}")))
        .collect::<Vec<_>>();
    let attrs = defs
        .iter()
        .map(|d| attribute(&d.attribute_key, Value::StringValue("x".repeat(2000))))
        .collect::<Vec<_>>();
    let input = logs(vec![(attrs, 1000)]);
    assert_eq!(
        project_logs_for_schema(&input, &snapshot(&defs), 1, &schema(&defs), &defs),
        Err(StorageError::Invalid)
    );
    let empty = logs(vec![]);
    let result =
        project_logs_for_schema(&empty, &snapshot(&defs), 1, &schema(&defs), &defs).unwrap();
    assert_eq!(result.num_rows(), 0);
    assert_eq!(result.schema(), schema(&defs));
}
