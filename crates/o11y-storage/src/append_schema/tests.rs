use std::collections::HashMap;

use arrow_array::{Array, Int64Array, ListArray, StringArray};
use arrow_schema::Schema;

use super::*;
use crate::{logs_schema, metrics_schema, traces_schema};

fn original() -> RecordBatch {
    RecordBatch::try_new(
        Arc::new(Schema::new(vec![
            Field::new("raw", DataType::Int64, false),
            Field::new("context", DataType::Utf8, true),
        ])),
        vec![
            Arc::new(Int64Array::from(vec![i64::MAX, i64::MIN])),
            Arc::new(StringArray::from(vec![Some(""), None])),
        ],
    )
    .unwrap()
}

#[test]
fn reordered_canonical_arrays_are_shared_and_nullable_nested_additions_are_null() {
    let batch = original();
    let extra = Field::new(
        "hist",
        DataType::List(Arc::new(Field::new("item", DataType::UInt64, false))),
        true,
    );
    let target = Arc::new(Schema::new_with_metadata(
        vec![
            extra,
            batch.schema().field(1).clone(),
            batch.schema().field(0).clone(),
        ],
        HashMap::from([("owner".into(), "customer".into())]),
    ));
    let aligned = align_batch(batch.clone(), Arc::clone(&target)).unwrap();
    assert_eq!(aligned.schema(), target);
    assert!(Arc::ptr_eq(aligned.column(1), batch.column(1)));
    assert!(Arc::ptr_eq(aligned.column(2), batch.column(0)));
    let list = aligned
        .column(0)
        .as_any()
        .downcast_ref::<ListArray>()
        .unwrap();
    assert_eq!(list.null_count(), 2);
    assert!(list.values().is_empty());
    assert_eq!(list.value_offsets(), &[0, 0, 0]);
}

#[test]
fn drift_missing_duplicate_or_nonnullable_fields_are_configuration_failures() {
    let batch = original();
    let fields = batch.schema().fields().to_vec();
    let invalid = vec![
        vec![fields[0].clone()],
        vec![fields[0].clone(), fields[0].clone(), fields[1].clone()],
        vec![
            Arc::new(Field::new("raw", DataType::UInt64, false)),
            fields[1].clone(),
        ],
        vec![
            Arc::new(Field::new("raw", DataType::Int64, true)),
            fields[1].clone(),
        ],
        vec![
            fields[0].clone(),
            fields[1].clone(),
            Arc::new(Field::new("extra", DataType::Utf8, false)),
        ],
        vec![
            Arc::new(
                fields[0]
                    .as_ref()
                    .clone()
                    .with_metadata(HashMap::from([("semantic".into(), "changed".into())])),
            ),
            fields[1].clone(),
        ],
    ];
    for fields in invalid {
        assert_eq!(
            align_batch(batch.clone(), Arc::new(Schema::new(fields))).unwrap_err(),
            StorageError::Unavailable
        );
    }
}

#[test]
fn unsupported_and_oversized_target_shapes_fail_before_null_allocation() {
    let batch = original();
    let mut extras = vec![Field::new(
        "extra",
        DataType::FixedSizeList(
            Arc::new(Field::new("item", DataType::UInt64, true)),
            i32::MAX,
        ),
        true,
    )];
    let mut nested = DataType::UInt64;
    for _ in 0..MAX_DEPTH + 1 {
        nested = DataType::List(Arc::new(Field::new("item", nested, true)));
    }
    extras.push(Field::new("deep", nested, true));
    extras.push(
        Field::new("metadata", DataType::UInt64, true).with_metadata(HashMap::from([(
            "large".into(),
            "x".repeat(MAX_SCHEMA_BYTES),
        )])),
    );
    extras.push(
        Field::new("extension", DataType::Int64, true).with_metadata(HashMap::from([(
            "ARROW:extension:name".into(),
            "custom.extension".into(),
        )])),
    );
    for extra in extras {
        let mut fields = batch.schema().fields().to_vec();
        fields.push(Arc::new(extra));
        assert_eq!(
            align_batch(batch.clone(), Arc::new(Schema::new(fields))).unwrap_err(),
            StorageError::Unavailable
        );
    }
    let mut fields = batch.schema().fields().to_vec();
    for n in 0..MAX_FIELDS {
        fields.push(Arc::new(Field::new(
            format!("extra{n}"),
            DataType::UInt64,
            true,
        )));
    }
    assert_eq!(
        align_batch(batch, Arc::new(Schema::new(fields))).unwrap_err(),
        StorageError::Unavailable
    );
    assert!(null_bytes(&DataType::UInt64, usize::MAX).is_err());
    assert!(
        null_bytes(
            &DataType::List(Arc::new(Field::new("item", DataType::Int64, true))),
            usize::MAX
        )
        .is_err()
    );
}

#[test]
fn all_three_canonical_schemas_remain_compatible_including_empty_batches() {
    for schema in [logs_schema(), traces_schema(), metrics_schema()] {
        let batch = RecordBatch::new_empty(Arc::clone(&schema));
        let mut fields = schema.fields().to_vec();
        fields.push(Arc::new(Field::new("customer", DataType::Utf8, true)));
        let aligned = align_batch(batch, Arc::new(Schema::new(fields))).unwrap();
        assert_eq!(aligned.num_rows(), 0);
        assert_eq!(aligned.num_columns(), schema.fields().len() + 1);
    }
}

#[test]
fn additional_null_buffer_budget_is_checked_across_columns() {
    let schema = Arc::new(Schema::new(vec![Field::new("raw", DataType::UInt64, true)]));
    let batch = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![new_null_array(&DataType::UInt64, 100_000)],
    )
    .unwrap();
    let mut fields = schema.fields().to_vec();
    for n in 0..32 {
        fields.push(Arc::new(Field::new(
            format!("extra{n}"),
            DataType::UInt64,
            true,
        )));
    }
    assert_eq!(
        align_batch(batch, Arc::new(Schema::new(fields))).unwrap_err(),
        StorageError::Unavailable
    );
}

#[test]
fn pre_layout_metric_and_trace_tables_still_accept_the_original_columns() {
    for schema in [metrics_schema(), traces_schema()] {
        let original = schema
            .fields()
            .iter()
            .filter(|field| field.name() != TIMESTAMP_COLUMN)
            .cloned()
            .collect::<Vec<_>>();
        let target = Arc::new(Schema::new(original));
        let projected = RecordBatch::new_empty(schema);
        let aligned = align_batch(projected, Arc::clone(&target)).unwrap();
        assert_eq!(aligned.schema(), target);
    }
}
