use std::sync::Arc;

use arrow_array::ArrayRef;
use arrow_schema::{Field, Schema};
use o11y_telemetry::otlp::{common::v1::InstrumentationScope, logs::v1::LogRecord};
use prost::Message;
use uuid::Uuid;

use super::*;

fn batch(record: Option<&[u8]>, scope: Option<&[u8]>, resource_schema_url: &str) -> RecordBatch {
    let columns: Vec<ArrayRef> = vec![
        Arc::new(BinaryArray::from(vec![record])),
        Arc::new(BinaryArray::from(vec![None::<&[u8]>])),
        Arc::new(BinaryArray::from(vec![scope])),
        Arc::new(StringArray::from(vec![resource_schema_url])),
        Arc::new(StringArray::from(vec!["https://scope.example/schema"])),
        Arc::new(UInt64Array::from(vec![1 << 53])),
    ];
    let fields = COLUMNS
        .into_iter()
        .chain([ROW_ID_COLUMN])
        .zip(&columns)
        .map(|(name, array)| Field::new(name, array.data_type().clone(), true))
        .collect::<Vec<_>>();
    RecordBatch::try_new(Arc::new(Schema::new(fields)), columns).unwrap()
}

#[test]
fn scan_uses_one_exact_row_id_and_only_projects_detail_columns() {
    let sink = SinkId(Uuid::new_v4());
    let row = (1_u64 << 53) + 1;
    let options = scan_options(&sink, row).unwrap();
    assert_eq!(options.columns.unwrap(), COLUMNS);
    assert_eq!(options.row_id_column.as_deref(), Some(ROW_ID_COLUMN));
    let row_ids = options.row_ids.unwrap();
    assert_eq!(row_ids.len(), 1);
    assert_eq!(row_ids[0], row..row + 1);
    assert_eq!(options.limit, Some(2));
    assert_eq!(options.batch_rows, Some(2));
    assert_eq!(
        options.filter.unwrap().to_bytes().unwrap(),
        sink_filter(&sink).unwrap().to_bytes().unwrap(),
    );
    assert!(matches!(
        scan_options(&sink, u64::MAX),
        Err(LogDetailError::NotFound)
    ));
}

#[test]
fn exact_detail_distinguishes_missing_context_from_empty_and_retains_schema_urls() {
    let record = LogRecord {
        time_unix_nano: (1 << 53) + 1,
        ..Default::default()
    };
    let record = record.encode_to_vec();
    let scope = InstrumentationScope::default().encode_to_vec();
    assert!(scope.is_empty());
    let batch = batch(
        Some(&record),
        Some(&scope),
        "https://resource.example/schema",
    );
    let detail = decode_detail(&batch, 1 << 53).unwrap();
    assert_eq!(detail.record["timeUnixNano"], "9007199254740993");
    assert_eq!(detail.resource, None);
    assert_eq!(detail.scope.unwrap()["name"], "");
    assert_eq!(
        detail.resource_schema_url,
        "https://resource.example/schema"
    );
    assert_eq!(detail.scope_schema_url, "https://scope.example/schema");
    assert_eq!(decode_detail(&batch, 0), Err(LogDetailError::Unavailable));
}

#[test]
fn malformed_or_missing_required_payload_fails_closed() {
    for record in [Some(&[0xff_u8][..]), None] {
        assert_eq!(
            decode_detail(&batch(record, None, ""), 1 << 53),
            Err(LogDetailError::Unavailable)
        );
    }
    // A protobuf with only defaults encodes as a zero-length, non-null cell.
    assert!(decode_detail(&batch(Some(&[]), None, ""), 1 << 53).is_ok());
}

#[test]
fn input_limit_is_explicit_and_counts_schema_urls() {
    let record = vec![0_u8; MAX_STORED_BYTES + 1];
    assert_eq!(
        decode_detail(&batch(Some(&record), None, ""), 1 << 53),
        Err(LogDetailError::ResponseTooLarge)
    );

    let schema = "a".repeat(MAX_STORED_BYTES);
    assert_eq!(
        decode_detail(&batch(Some(&[]), None, &schema), 1 << 53),
        Err(LogDetailError::ResponseTooLarge)
    );
}
