use std::sync::Arc;

use arrow_array::{
    ArrayRef, BinaryArray, Int32Array, RecordBatch, StringArray, UInt32Array, UInt64Array,
};
use arrow_schema::{DataType, Field, Schema, SchemaRef};
use o11y_model::{Signal, SinkSnapshot};
use o11y_telemetry::{Logs, otlp::common::v1::any_value::Value};
use prost::Message;

use crate::StorageError;

/// Maximum admitted request size and row count for this initial synchronous adapter.
pub const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_LOG_RECORDS: usize = 10_000;

/// Fixed V1 schema for creating an empty stable Table before its ID exists.
/// All columns are nullable to permit subsequent compatible column evolution.
pub fn logs_schema() -> SchemaRef {
    let fields = [
        ("time_unix_nano", DataType::UInt64),
        ("observed_time_unix_nano", DataType::UInt64),
        ("ingested_at_unix_nano", DataType::UInt64),
        ("severity_number", DataType::Int32),
        ("severity_text", DataType::Utf8),
        ("body_text", DataType::Utf8),
        ("service_name", DataType::Utf8),
        ("trace_id", DataType::Binary),
        ("span_id", DataType::Binary),
        ("flags", DataType::UInt32),
        ("event_name", DataType::Utf8),
        ("resource_schema_url", DataType::Utf8),
        ("scope_schema_url", DataType::Utf8),
        ("log_record_proto", DataType::Binary),
        ("resource_proto", DataType::Binary),
        ("scope_proto", DataType::Binary),
        ("sink_id", DataType::Utf8),
        ("sink_revision", DataType::UInt64),
        ("schema_revision", DataType::Utf8),
        ("processor_revision", DataType::Utf8),
    ]
    .into_iter()
    .map(|(name, dtype)| Field::new(name, dtype, true))
    .collect::<Vec<_>>();
    Arc::new(Schema::new(fields))
}

/// Fixed V1 projection. Standard typed OTLP fields are retained with their official protobuf
/// encoding per record/context; searchable fields are native Arrow columns. Future unknown
/// protobuf fields and original export framing are outside this projection's contract.
pub fn project_logs(
    logs: &Logs,
    snapshot: &SinkSnapshot,
    ingested_at_unix_nanos: u64,
) -> Result<RecordBatch, StorageError> {
    snapshot.validate().map_err(|_| StorageError::Invalid)?;
    let destination = snapshot
        .destinations
        .iter()
        .find(|d| d.signal == Signal::Logs)
        .ok_or(StorageError::Invalid)?;
    if logs.raw().len() > MAX_REQUEST_BYTES {
        return Err(StorageError::Invalid);
    }
    let records = logs.records().take(MAX_LOG_RECORDS + 1).collect::<Vec<_>>();
    if records.len() > MAX_LOG_RECORDS {
        return Err(StorageError::Invalid);
    }
    // Bound repeated context before serialization/allocation: one large Resource repeated by
    // many tiny records must not amplify a small input into an unbounded batch.
    let mut projected_bytes = 0_usize;
    for (context, record) in &records {
        let bytes = record.encoded_len()
            + context.resource.map_or(0, Message::encoded_len)
            + context.scope.map_or(0, Message::encoded_len)
            + context.resource_schema_url.len()
            + context.scope_schema_url.len();
        projected_bytes = projected_bytes
            .checked_add(bytes)
            .ok_or(StorageError::Invalid)?;
        if projected_bytes > MAX_REQUEST_BYTES {
            return Err(StorageError::Invalid);
        }
    }
    let count = records.len();
    let mut columns: Vec<(&str, ArrayRef)> = vec![
        (
            "time_unix_nano",
            Arc::new(UInt64Array::from_iter_values(
                records.iter().map(|(_, r)| r.time_unix_nano),
            )),
        ),
        (
            "observed_time_unix_nano",
            Arc::new(UInt64Array::from_iter_values(
                records.iter().map(|(_, r)| r.observed_time_unix_nano),
            )),
        ),
        (
            "ingested_at_unix_nano",
            Arc::new(UInt64Array::from(vec![ingested_at_unix_nanos; count])),
        ),
        (
            "severity_number",
            Arc::new(Int32Array::from_iter_values(
                records.iter().map(|(_, r)| r.severity_number),
            )),
        ),
        (
            "severity_text",
            Arc::new(StringArray::from_iter_values(
                records.iter().map(|(_, r)| r.severity_text.as_str()),
            )),
        ),
        (
            "body_text",
            Arc::new(StringArray::from_iter(records.iter().map(|(_, r)| {
                match r.body.as_ref().and_then(|b| b.value.as_ref()) {
                    Some(Value::StringValue(v)) => Some(v.as_str()),
                    _ => None,
                }
            }))),
        ),
        (
            "service_name",
            Arc::new(StringArray::from_iter(records.iter().map(|(c, _)| {
                c.resource.as_ref().and_then(|resource| {
                    let mut matches = resource
                        .attributes
                        .iter()
                        .filter(|a| a.key == "service.name" && a.key_strindex == 0);
                    let first = matches.next()?;
                    if matches.next().is_some() {
                        return None;
                    }
                    match first.value.as_ref().and_then(|v| v.value.as_ref()) {
                        Some(Value::StringValue(v)) => Some(v.as_str()),
                        _ => None,
                    }
                })
            }))),
        ),
        (
            "trace_id",
            Arc::new(BinaryArray::from_iter_values(
                records.iter().map(|(_, r)| r.trace_id.as_slice()),
            )),
        ),
        (
            "span_id",
            Arc::new(BinaryArray::from_iter_values(
                records.iter().map(|(_, r)| r.span_id.as_slice()),
            )),
        ),
        (
            "flags",
            Arc::new(UInt32Array::from_iter_values(
                records.iter().map(|(_, r)| r.flags),
            )),
        ),
        (
            "event_name",
            Arc::new(StringArray::from_iter_values(
                records.iter().map(|(_, r)| r.event_name.as_str()),
            )),
        ),
        (
            "resource_schema_url",
            Arc::new(StringArray::from_iter_values(
                records.iter().map(|(c, _)| c.resource_schema_url),
            )),
        ),
        (
            "scope_schema_url",
            Arc::new(StringArray::from_iter_values(
                records.iter().map(|(c, _)| c.scope_schema_url),
            )),
        ),
    ];
    let encoded_records = records
        .iter()
        .map(|(_, r)| r.encode_to_vec())
        .collect::<Vec<_>>();
    let encoded_resources = records
        .iter()
        .map(|(c, _)| c.resource.map(Message::encode_to_vec))
        .collect::<Vec<_>>();
    let encoded_scopes = records
        .iter()
        .map(|(c, _)| c.scope.map(Message::encode_to_vec))
        .collect::<Vec<_>>();
    // Charge actual materialized projection bytes, including repeated resource/scope context.
    let encoded_bytes = encoded_records
        .iter()
        .map(Vec::len)
        .chain(
            encoded_resources
                .iter()
                .filter_map(Option::as_ref)
                .map(Vec::len),
        )
        .chain(
            encoded_scopes
                .iter()
                .filter_map(Option::as_ref)
                .map(Vec::len),
        )
        .sum::<usize>();
    if encoded_bytes > MAX_REQUEST_BYTES {
        return Err(StorageError::Invalid);
    }
    columns.extend([
        (
            "log_record_proto",
            Arc::new(BinaryArray::from_iter_values(
                encoded_records.iter().map(Vec::as_slice),
            )) as ArrayRef,
        ),
        (
            "resource_proto",
            Arc::new(BinaryArray::from_iter(
                encoded_resources.iter().map(|v| v.as_deref()),
            )) as ArrayRef,
        ),
        (
            "scope_proto",
            Arc::new(BinaryArray::from_iter(
                encoded_scopes.iter().map(|v| v.as_deref()),
            )) as ArrayRef,
        ),
        (
            "sink_id",
            Arc::new(StringArray::from(vec![
                snapshot.reference.id.to_string();
                count
            ])) as ArrayRef,
        ),
        (
            "sink_revision",
            Arc::new(UInt64Array::from(vec![
                snapshot.reference.revision.0.0;
                count
            ])) as ArrayRef,
        ),
        (
            "schema_revision",
            Arc::new(StringArray::from(vec![
                destination
                    .processing
                    .schema
                    .to_string();
                count
            ])) as ArrayRef,
        ),
        (
            "processor_revision",
            Arc::new(StringArray::from(vec![
                destination
                    .processing
                    .processor
                    .to_string();
                count
            ])) as ArrayRef,
        ),
    ]);
    let schema = logs_schema();
    debug_assert!(
        columns
            .iter()
            .map(|(name, _)| *name)
            .eq(schema.fields().iter().map(|field| field.name().as_str()))
    );
    RecordBatch::try_new(
        schema,
        columns.into_iter().map(|(_, array)| array).collect(),
    )
    .map_err(|_| StorageError::Invalid)
}
