//! Configured native resource strings. Definitions belong to immutable sink revisions.
use std::slice::from_ref;
use std::sync::Arc;

use arrow_array::{ArrayRef, RecordBatch, builder::StringBuilder};
use arrow_schema::{DataType, Field, Schema, SchemaRef};
use o11y_model::{
    ResourceStringPromotion, Signal, SinkSnapshot, logs_processor_revision,
    validate_resource_string_promotions,
};
use o11y_telemetry::{
    Logs,
    otlp::{common::v1::any_value::Value, resource::v1::Resource},
};

use crate::append_schema::align_batch;
use crate::{StorageError, logs_schema, project_logs};

const MAX_PROMOTED_BYTES: usize = 16 * 1024 * 1024;

/// The nullable native destination field for a valid resource-string promotion.
/// No arbitrary Arrow metadata is used: the Table persists native type/name, not configuration.
pub fn resource_string_column(value: &ResourceStringPromotion) -> Result<Field, StorageError> {
    validate_resource_string_promotions(from_ref(value)).map_err(|_| StorageError::Invalid)?;
    Ok(Field::new(&value.column_name, DataType::Utf8, true))
}

/// Validate canonical fields, bounded additive schema and all configured destination fields.
/// An absent or incompatible configured column is a temporary configuration failure.
pub fn validate_log_resource_columns(
    schema: &SchemaRef,
    values: &[ResourceStringPromotion],
) -> Result<(), StorageError> {
    validate_resource_string_promotions(values).map_err(|_| StorageError::Invalid)?;
    align_batch(RecordBatch::new_empty(logs_schema()), Arc::clone(schema))?;
    for value in values {
        let field = schema
            .field_with_name(&value.column_name)
            .map_err(|_| StorageError::Unavailable)?;
        if field.data_type() != &DataType::Utf8 || !field.is_nullable() {
            return Err(StorageError::Unavailable);
        }
    }
    Ok(())
}

/// Bounded logs projection into one exact destination schema using explicit retained definitions.
/// Missing/non-string attributes become null; an empty string is a present value. Repeated
/// occurrences of a selected key are invalid. Official original protobufs are unchanged.
pub fn project_logs_for_schema(
    logs: &Logs,
    snapshot: &SinkSnapshot,
    ingested_at_unix_nanos: u64,
    schema: &SchemaRef,
    values: &[ResourceStringPromotion],
) -> Result<RecordBatch, StorageError> {
    validate_promotion_processor(snapshot, values)?;
    let batch = project_logs(logs, snapshot, ingested_at_unix_nanos)?;
    project_resource_columns([logs], batch, schema, values)
}

pub(crate) fn validate_promotion_processor(
    snapshot: &SinkSnapshot,
    values: &[ResourceStringPromotion],
) -> Result<(), StorageError> {
    let expected = logs_processor_revision(values).map_err(|_| StorageError::Invalid)?;
    if !values.is_empty()
        && !snapshot
            .destinations
            .iter()
            .any(|d| d.signal == Signal::Logs && d.processing.processor == expected)
    {
        return Err(StorageError::Unavailable);
    }
    Ok(())
}

fn selected<'a>(
    resource: Option<&'a Resource>,
    key: &str,
) -> Result<Option<&'a str>, StorageError> {
    let Some(resource) = resource else {
        return Ok(None);
    };
    let mut matches = resource.attributes.iter().filter(|a| a.key == key);
    let first = matches.next();
    if matches.next().is_some() {
        return Err(StorageError::Invalid);
    }
    Ok(first
        .filter(|a| a.key_strindex == 0)
        .and_then(|a| a.value.as_ref())
        .and_then(|v| match v.value.as_ref() {
            Some(Value::StringValue(value)) => Some(value.as_str()),
            _ => None,
        }))
}

pub(crate) fn project_resource_columns<'a>(
    logs: impl IntoIterator<Item = &'a Logs>,
    batch: RecordBatch,
    schema: &SchemaRef,
    values: &[ResourceStringPromotion],
) -> Result<RecordBatch, StorageError> {
    validate_log_resource_columns(schema, values)?;
    let mappings = values
        .iter()
        .map(|value| (value.column_name.as_str(), value.attribute_key.as_str()))
        .collect::<Vec<_>>();
    project_mapped_columns(logs, batch, schema, &mappings)
}

/// Add each `(column, attribute key)` mapping's resource strings to `batch`, then align it to
/// `schema`, which holds every mapped column as nullable UTF-8. The caller validates mappings.
pub(crate) fn project_mapped_columns<'a>(
    logs: impl IntoIterator<Item = &'a Logs>,
    batch: RecordBatch,
    schema: &SchemaRef,
    mappings: &[(&str, &str)],
) -> Result<RecordBatch, StorageError> {
    if mappings.is_empty() {
        return align_batch(batch, Arc::clone(schema));
    }
    // Borrow once per Resource, then append columnar string buffers in the same resource/scope/
    // record order as project_logs. No owned row objects or protobuf scalar decoding loop.
    let mut groups = Vec::new();
    let mut column_bytes = vec![0usize; mappings.len()];
    let mut rows = 0usize;
    for request in logs {
        rows += collect_promotion_groups(request, mappings, &mut column_bytes, &mut groups)?;
    }
    if rows != batch.num_rows() {
        return Err(StorageError::Invalid);
    }
    let mut columns = batch.columns().to_vec();
    let mut fields = batch.schema().fields().to_vec();
    for (index, (column_name, _)) in mappings.iter().enumerate() {
        let mut builder = StringBuilder::with_capacity(batch.num_rows(), column_bytes[index]);
        for group in &groups {
            for _ in 0..group.rows {
                builder.append_option(group.strings[index]);
            }
        }
        let column: ArrayRef = Arc::new(builder.finish());
        fields.push(Arc::new(
            schema
                .field_with_name(column_name)
                .map_err(|_| StorageError::Unavailable)?
                .clone(),
        ));
        columns.push(column);
    }
    // Add native columns before alignment, so configured strings never allocate intermediate
    // all-null placeholders. Only ordinary unconfigured additions need null buffers.
    let promoted = RecordBatch::try_new(Arc::new(Schema::new(fields)), columns)
        .map_err(|_| StorageError::Unavailable)?;
    align_batch(promoted, Arc::clone(schema))
}

struct PromotionGroup<'a> {
    rows: usize,
    strings: Vec<Option<&'a str>>,
}

fn collect_promotion_groups<'a>(
    logs: &'a Logs,
    values: &[(&str, &str)],
    column_bytes: &mut [usize],
    groups: &mut Vec<PromotionGroup<'a>>,
) -> Result<usize, StorageError> {
    // The preceding log projection bounds the sum of repeated Resource bytes. Each configured
    // attribute key is unique, so the promoted strings can copy no more than those bytes in
    // aggregate. Keep the existing per-request limit, which also charges Arrow buffer overhead.
    let mut bytes = 8 * values.len();
    let mut rows = 0;
    for group in &logs.message().resource_logs {
        let count: usize = group.scope_logs.iter().map(|s| s.log_records.len()).sum();
        if count == 0 {
            continue;
        }
        rows += count;
        let mut strings = Vec::with_capacity(values.len());
        for (index, (_, attribute_key)) in values.iter().enumerate() {
            let string = selected(group.resource.as_ref(), attribute_key)?;
            let copied = string.map_or(0, str::len) * count;
            // Eight bytes for the offset and one for validity conservatively cover each row.
            bytes += copied + 9 * count;
            if bytes > MAX_PROMOTED_BYTES {
                return Err(StorageError::Invalid);
            }
            column_bytes[index] += copied;
            strings.push(string);
        }
        groups.push(PromotionGroup {
            rows: count,
            strings,
        });
    }
    Ok(rows)
}

#[cfg(test)]
mod tests;
