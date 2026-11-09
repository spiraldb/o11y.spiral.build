use std::iter::repeat_n;
use std::sync::Arc;

use arrow_array::{
    ArrayRef, BinaryArray, Int32Array, RecordBatch, StringArray, UInt32Array, UInt64Array,
};
use arrow_schema::{DataType, Field, Schema, SchemaRef};
use o11y_model::{Signal, SinkSnapshot};
use o11y_telemetry::{Logs, otlp::common::v1::any_value::Value};
use prost::Message;

use crate::{LogWrite, LogWriteSize, MAX_LOG_WRITES, StorageError, log_write_size};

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
    project_log_writes(
        &[LogWrite {
            logs,
            accepted_at_unix_nanos: ingested_at_unix_nanos,
        }],
        snapshot,
    )
}

pub(crate) fn project_log_writes(
    writes: &[LogWrite<'_>],
    snapshot: &SinkSnapshot,
) -> Result<RecordBatch, StorageError> {
    snapshot.validate().map_err(|_| StorageError::Invalid)?;
    let destination = snapshot
        .destinations
        .iter()
        .find(|d| d.signal == Signal::Logs)
        .ok_or(StorageError::Invalid)?;
    if writes.len() > MAX_LOG_WRITES {
        return Err(StorageError::Invalid);
    }
    let size = writes
        .iter()
        .try_fold(LogWriteSize::default(), |size, write| {
            size.checked_add(log_write_size(write.logs)?)
        })?;
    let mut records = Vec::with_capacity(size.rows);
    for write in writes {
        records.extend(
            write
                .logs
                .records()
                .map(|(context, record)| (context, record, write.accepted_at_unix_nanos)),
        );
    }
    let count = size.rows;
    let sink_id = snapshot.reference.id.to_string();
    let schema_revision = destination.processing.schema.to_string();
    let processor_revision = destination.processing.processor.to_string();
    let columns: Vec<(&str, ArrayRef)> = vec![
        (
            "time_unix_nano",
            Arc::new(UInt64Array::from_iter_values(
                records.iter().map(|(_, r, _)| r.time_unix_nano),
            )),
        ),
        (
            "observed_time_unix_nano",
            Arc::new(UInt64Array::from_iter_values(
                records.iter().map(|(_, r, _)| r.observed_time_unix_nano),
            )),
        ),
        (
            "ingested_at_unix_nano",
            Arc::new(UInt64Array::from_iter_values(
                records.iter().map(|(_, _, accepted_at)| *accepted_at),
            )),
        ),
        (
            "severity_number",
            Arc::new(Int32Array::from_iter_values(
                records.iter().map(|(_, r, _)| r.severity_number),
            )),
        ),
        (
            "severity_text",
            Arc::new(StringArray::from_iter_values(
                records.iter().map(|(_, r, _)| r.severity_text.as_str()),
            )),
        ),
        (
            "body_text",
            Arc::new(StringArray::from_iter(records.iter().map(|(_, r, _)| {
                match r.body.as_ref().and_then(|b| b.value.as_ref()) {
                    Some(Value::StringValue(v)) => Some(v.as_str()),
                    _ => None,
                }
            }))),
        ),
        (
            "service_name",
            Arc::new(StringArray::from_iter(records.iter().map(|(c, _, _)| {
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
                records.iter().map(|(_, r, _)| r.trace_id.as_slice()),
            )),
        ),
        (
            "span_id",
            Arc::new(BinaryArray::from_iter_values(
                records.iter().map(|(_, r, _)| r.span_id.as_slice()),
            )),
        ),
        (
            "flags",
            Arc::new(UInt32Array::from_iter_values(
                records.iter().map(|(_, r, _)| r.flags),
            )),
        ),
        (
            "event_name",
            Arc::new(StringArray::from_iter_values(
                records.iter().map(|(_, r, _)| r.event_name.as_str()),
            )),
        ),
        (
            "resource_schema_url",
            Arc::new(StringArray::from_iter_values(
                records.iter().map(|(c, _, _)| c.resource_schema_url),
            )),
        ),
        (
            "scope_schema_url",
            Arc::new(StringArray::from_iter_values(
                records.iter().map(|(c, _, _)| c.scope_schema_url),
            )),
        ),
        (
            "log_record_proto",
            Arc::new(BinaryArray::from_iter_values(
                records.iter().map(|(_, r, _)| r.encode_to_vec()),
            )),
        ),
        (
            "resource_proto",
            Arc::new(BinaryArray::from_iter(
                records
                    .iter()
                    .map(|(c, _, _)| c.resource.map(Message::encode_to_vec)),
            )),
        ),
        (
            "scope_proto",
            Arc::new(BinaryArray::from_iter(
                records
                    .iter()
                    .map(|(c, _, _)| c.scope.map(Message::encode_to_vec)),
            )),
        ),
        (
            "sink_id",
            Arc::new(StringArray::from_iter_values(repeat_n(
                sink_id.as_str(),
                count,
            ))),
        ),
        (
            "sink_revision",
            Arc::new(UInt64Array::from_iter_values(repeat_n(
                snapshot.reference.revision.0.0,
                count,
            ))),
        ),
        (
            "schema_revision",
            Arc::new(StringArray::from_iter_values(repeat_n(
                schema_revision.as_str(),
                count,
            ))),
        ),
        (
            "processor_revision",
            Arc::new(StringArray::from_iter_values(repeat_n(
                processor_revision.as_str(),
                count,
            ))),
        ),
    ];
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
