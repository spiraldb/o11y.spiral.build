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
    project_resource_columns(logs, batch, schema, values)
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

pub(crate) fn project_resource_columns(
    logs: &Logs,
    batch: RecordBatch,
    schema: &SchemaRef,
    values: &[ResourceStringPromotion],
) -> Result<RecordBatch, StorageError> {
    validate_log_resource_columns(schema, values)?;
    if values.is_empty() {
        return align_batch(batch, Arc::clone(schema));
    }
    // Borrow once per Resource, then append columnar string buffers in the same resource/scope/
    // record order as project_logs. No owned row objects or protobuf scalar decoding loop.
    let mut groups = Vec::new();
    let mut column_bytes = vec![0usize; values.len()];
    let mut bytes = values
        .len()
        .checked_mul(
            batch
                .num_rows()
                .checked_add(1)
                .and_then(|n| n.checked_mul(8))
                .ok_or(StorageError::Invalid)?,
        )
        .ok_or(StorageError::Invalid)?;
    let mut rows = 0usize;
    for group in &logs.message().resource_logs {
        let count = group.scope_logs.iter().try_fold(0usize, |n, scope| {
            n.checked_add(scope.log_records.len())
                .ok_or(StorageError::Invalid)
        })?;
        if count == 0 {
            continue;
        }
        rows = rows.checked_add(count).ok_or(StorageError::Invalid)?;
        let mut strings = Vec::with_capacity(values.len());
        for (index, value) in values.iter().enumerate() {
            let string = selected(group.resource.as_ref(), &value.attribute_key)?;
            let allocation = string
                .map_or(0, str::len)
                .checked_mul(count)
                .and_then(|n| n.checked_add(count))
                .ok_or(StorageError::Invalid)?;
            bytes = bytes
                .checked_add(allocation)
                .filter(|n| *n <= MAX_PROMOTED_BYTES)
                .ok_or(StorageError::Invalid)?;
            column_bytes[index] = column_bytes[index]
                .checked_add(
                    string
                        .map_or(0, str::len)
                        .checked_mul(count)
                        .ok_or(StorageError::Invalid)?,
                )
                .ok_or(StorageError::Invalid)?;
            strings.push(string);
        }
        groups.push((count, strings));
    }
    if rows != batch.num_rows() {
        return Err(StorageError::Invalid);
    }
    let mut columns = batch.columns().to_vec();
    let mut fields = batch.schema().fields().to_vec();
    for (index, value) in values.iter().enumerate() {
        let mut builder = StringBuilder::with_capacity(batch.num_rows(), column_bytes[index]);
        for (count, strings) in &groups {
            for _ in 0..*count {
                builder.append_option(strings[index]);
            }
        }
        let column: ArrayRef = Arc::new(builder.finish());
        fields.push(Arc::new(
            schema
                .field_with_name(&value.column_name)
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

#[cfg(test)]
mod tests;
