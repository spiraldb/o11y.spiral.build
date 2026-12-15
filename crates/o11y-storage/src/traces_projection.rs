use std::sync::Arc;

use arrow_array::{
    ArrayRef, BinaryArray, Int32Array, RecordBatch, StringArray, UInt32Array, UInt64Array,
};
use arrow_schema::{DataType, Field, Schema, SchemaRef};
use o11y_model::{Signal, SinkSnapshot};
use o11y_telemetry::{
    Traces,
    otlp::{common::v1::any_value::Value, resource::v1::Resource},
};
use prost::Message;

use crate::projection::{signal_timestamps, timestamp_type};
use crate::{StorageError, TIMESTAMP_COLUMN};

const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;
const MAX_SPANS: usize = 10_000;

/// Fixed nullable V1 spans schema, usable to create a stable empty Table before its ID exists.
pub fn traces_schema() -> SchemaRef {
    let fields = [
        ("trace_id", DataType::Binary),
        ("span_id", DataType::Binary),
        ("parent_span_id", DataType::Binary),
        ("start_time_unix_nano", DataType::UInt64),
        ("end_time_unix_nano", DataType::UInt64),
        ("ingested_at_unix_nano", DataType::UInt64),
        ("name", DataType::Utf8),
        ("kind", DataType::Int32),
        ("service_name", DataType::Utf8),
        ("status_code", DataType::Int32),
        ("status_message", DataType::Utf8),
        ("flags", DataType::UInt32),
        ("resource_schema_url", DataType::Utf8),
        ("scope_schema_url", DataType::Utf8),
        ("span_proto", DataType::Binary),
        ("resource_proto", DataType::Binary),
        ("scope_proto", DataType::Binary),
        ("sink_id", DataType::Utf8),
        ("sink_revision", DataType::UInt64),
        ("schema_revision", DataType::Utf8),
        ("processor_revision", DataType::Utf8),
        (TIMESTAMP_COLUMN, timestamp_type()),
    ]
    .into_iter()
    .map(|(name, dtype)| Field::new(name, dtype, true))
    .collect::<Vec<_>>();
    Arc::new(Schema::new(fields))
}

/// One row per received span, retaining duplicate IDs and original parent relationships.
/// Official per-row protobufs preserve known events, links and typed attributes; original
/// export framing and unknown future protobuf fields are outside this V1 projection.
pub fn project_traces(
    traces: &Traces,
    snapshot: &SinkSnapshot,
    ingested_at_unix_nanos: u64,
) -> Result<RecordBatch, StorageError> {
    snapshot.validate().map_err(|_| StorageError::Invalid)?;
    let destination = snapshot
        .destinations
        .iter()
        .find(|v| v.signal == Signal::Traces)
        .ok_or(StorageError::Invalid)?;
    if traces.raw().len() > MAX_REQUEST_BYTES {
        return Err(StorageError::Invalid);
    }
    let spans = traces.spans().take(MAX_SPANS + 1).collect::<Vec<_>>();
    if spans.len() > MAX_SPANS {
        return Err(StorageError::Invalid);
    }
    let mut projected_bytes = 0_usize;
    for (context, span) in &spans {
        let bytes = span.encoded_len()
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
    let count = spans.len();
    let span_bytes = spans
        .iter()
        .map(|(_, span)| span.encode_to_vec())
        .collect::<Vec<_>>();
    let resource_bytes = spans
        .iter()
        .map(|(context, _)| context.resource.map(Message::encode_to_vec))
        .collect::<Vec<_>>();
    let scope_bytes = spans
        .iter()
        .map(|(context, _)| context.scope.map(Message::encode_to_vec))
        .collect::<Vec<_>>();
    let columns: Vec<ArrayRef> = vec![
        Arc::new(BinaryArray::from_iter_values(
            spans.iter().map(|(_, span)| span.trace_id.as_slice()),
        )),
        Arc::new(BinaryArray::from_iter_values(
            spans.iter().map(|(_, span)| span.span_id.as_slice()),
        )),
        Arc::new(BinaryArray::from_iter_values(
            spans.iter().map(|(_, span)| span.parent_span_id.as_slice()),
        )),
        Arc::new(UInt64Array::from_iter_values(
            spans.iter().map(|(_, span)| span.start_time_unix_nano),
        )),
        Arc::new(UInt64Array::from_iter_values(
            spans.iter().map(|(_, span)| span.end_time_unix_nano),
        )),
        Arc::new(UInt64Array::from(vec![ingested_at_unix_nanos; count])),
        Arc::new(StringArray::from_iter_values(
            spans.iter().map(|(_, span)| span.name.as_str()),
        )),
        Arc::new(Int32Array::from_iter_values(
            spans.iter().map(|(_, span)| span.kind),
        )),
        Arc::new(StringArray::from_iter(
            spans
                .iter()
                .map(|(context, _)| service_name(context.resource)),
        )),
        Arc::new(Int32Array::from_iter(
            spans
                .iter()
                .map(|(_, span)| span.status.as_ref().map(|status| status.code)),
        )),
        Arc::new(StringArray::from_iter(spans.iter().map(|(_, span)| {
            span.status.as_ref().map(|status| status.message.as_str())
        }))),
        Arc::new(UInt32Array::from_iter_values(
            spans.iter().map(|(_, span)| span.flags),
        )),
        Arc::new(StringArray::from_iter_values(
            spans.iter().map(|(context, _)| context.resource_schema_url),
        )),
        Arc::new(StringArray::from_iter_values(
            spans.iter().map(|(context, _)| context.scope_schema_url),
        )),
        Arc::new(BinaryArray::from_iter_values(
            span_bytes.iter().map(Vec::as_slice),
        )),
        Arc::new(BinaryArray::from_iter(
            resource_bytes.iter().map(Option::as_deref),
        )),
        Arc::new(BinaryArray::from_iter(
            scope_bytes.iter().map(Option::as_deref),
        )),
        Arc::new(StringArray::from(vec![
            snapshot.reference.id.to_string();
            count
        ])),
        Arc::new(UInt64Array::from(vec![
            snapshot.reference.revision.0.0;
            count
        ])),
        Arc::new(StringArray::from(vec![
            destination
                .processing
                .schema
                .to_string();
            count
        ])),
        Arc::new(StringArray::from(vec![
            destination
                .processing
                .processor
                .to_string();
            count
        ])),
        signal_timestamps(spans.iter().map(|(_, span)| span.start_time_unix_nano)),
    ];
    RecordBatch::try_new(traces_schema(), columns).map_err(|_| StorageError::Invalid)
}
fn service_name(resource: Option<&Resource>) -> Option<&str> {
    let mut matches = resource?
        .attributes
        .iter()
        .filter(|v| v.key == "service.name" && v.key_strindex == 0);
    let first = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    match first.value.as_ref()?.value.as_ref()? {
        Value::StringValue(value) => Some(value.as_str()),
        _ => None,
    }
}
