//! Bounded schema adaptation for customer-owned additive nullable fields.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use arrow_array::{RecordBatch, new_null_array};
use arrow_schema::{DataType, Field, SchemaRef};
use spiral::{Error as SdkError, Table};

use crate::{LOG_TIMESTAMP_COLUMN, StorageError, storage_error};

const MAX_FIELDS: usize = 256;
const MAX_DEPTH: usize = 8;
const MAX_SCHEMA_BYTES: usize = 64 * 1024;
const MAX_NULL_BYTES: usize = 16 * 1024 * 1024;

/// The stored columns this exact immutable handle accepts as write input. Unlike
/// [`Table::schema`], it carries no host field identities, which input batches never have.
#[expect(
    clippy::result_large_err,
    reason = "returns the SDK error unchanged so each caller keeps its own status mapping"
)]
pub async fn input_schema(table: &Table) -> Result<SchemaRef, SdkError> {
    table.schema_definition().await?.input_schema()
}

/// Resolve the schema of this exact immutable handle, without reopening its branch.
pub(crate) async fn align_append(
    table: &Table,
    batch: RecordBatch,
) -> Result<RecordBatch, StorageError> {
    let target = input_schema(table).await.map_err(storage_error)?;
    align_batch(batch, target)
}

pub(crate) fn align_batch(
    batch: RecordBatch,
    target: SchemaRef,
) -> Result<RecordBatch, StorageError> {
    let canonical = batch.schema();
    let mut budget = SchemaBudget::default();
    budget.metadata(target.metadata())?;
    let mut names = HashSet::new();
    let mut added_bytes = 0usize;
    // Validate everything before allocating null buffers or copying schema metadata.
    for field in target.fields() {
        if !names.insert(field.name()) {
            return Err(StorageError::Unavailable);
        }
        budget.field(field, 0)?;
        if let Ok(index) = canonical.index_of(field.name()) {
            let original = canonical.field(index);
            if original.data_type() != field.data_type()
                || original.is_nullable() != field.is_nullable()
                || original.metadata() != field.metadata()
            {
                return Err(StorageError::Unavailable);
            }
        } else {
            if !field.is_nullable() {
                return Err(StorageError::Unavailable);
            }
            added_bytes = added_bytes
                .checked_add(null_bytes(field.data_type(), batch.num_rows())?)
                .filter(|bytes| *bytes <= MAX_NULL_BYTES)
                .ok_or(StorageError::Unavailable)?;
        }
    }
    // A Table created before the log timestamp existed gains it before its next write; until
    // then, its writes leave the column out rather than fail.
    if canonical
        .fields()
        .iter()
        .any(|field| !names.contains(field.name()) && field.name().as_str() != LOG_TIMESTAMP_COLUMN)
    {
        return Err(StorageError::Unavailable);
    }
    // Every original array is retained as-is; only additions allocate typed all-null arrays.
    let columns = target
        .fields()
        .iter()
        .map(|field| {
            canonical.index_of(field.name()).map_or_else(
                |_| new_null_array(field.data_type(), batch.num_rows()),
                |index| Arc::clone(batch.column(index)),
            )
        })
        .collect();
    RecordBatch::try_new(target, columns).map_err(|_| StorageError::Unavailable)
}

#[derive(Default)]
struct SchemaBudget {
    fields: usize,
    bytes: usize,
}
impl SchemaBudget {
    fn bytes(&mut self, bytes: usize) -> Result<(), StorageError> {
        self.bytes = self
            .bytes
            .checked_add(bytes)
            .filter(|bytes| *bytes <= MAX_SCHEMA_BYTES)
            .ok_or(StorageError::Unavailable)?;
        Ok(())
    }
    fn metadata(&mut self, metadata: &HashMap<String, String>) -> Result<(), StorageError> {
        for (key, value) in metadata {
            self.bytes(key.len())?;
            self.bytes(value.len())?;
        }
        Ok(())
    }
    fn field(&mut self, field: &Field, depth: usize) -> Result<(), StorageError> {
        self.fields += 1;
        if self.fields > MAX_FIELDS
            || depth > MAX_DEPTH
            || field.name().is_empty()
            || field.metadata().contains_key("ARROW:extension:name")
        {
            return Err(StorageError::Unavailable);
        }
        self.bytes(field.name().len())?;
        self.metadata(field.metadata())?;
        match field.data_type() {
            DataType::Struct(fields) => {
                let mut names = HashSet::new();
                for child in fields {
                    if !names.insert(child.name()) {
                        return Err(StorageError::Unavailable);
                    }
                    self.field(child, depth + 1)?;
                }
            }
            DataType::List(child) | DataType::LargeList(child) => self.field(child, depth + 1)?,
            dtype => {
                scalar_bytes(dtype)?;
            }
        }
        Ok(())
    }
}

/// Upper bound for Arrow null buffers, including validity and empty list child arrays.
/// Fixed-size lists, dictionaries, unions and other unsupported layouts are refused.
fn null_bytes(dtype: &DataType, rows: usize) -> Result<usize, StorageError> {
    let payload = match dtype {
        DataType::Struct(fields) => fields.iter().try_fold(0usize, |total, field| {
            total
                .checked_add(null_bytes(field.data_type(), rows)?)
                .ok_or(StorageError::Unavailable)
        })?,
        DataType::List(child) | DataType::LargeList(child) => {
            // Eight bytes also covers the smaller List offset representation.
            rows.checked_add(1)
                .and_then(|n| n.checked_mul(8))
                .and_then(|bytes| bytes.checked_add(null_bytes(child.data_type(), 0).ok()?))
                .ok_or(StorageError::Unavailable)?
        }
        _ => rows
            .checked_mul(scalar_bytes(dtype)?)
            .ok_or(StorageError::Unavailable)?,
    };
    // One byte per row conservatively covers bit-packed validity; 64 covers buffer padding.
    payload
        .checked_add(rows)
        .and_then(|bytes| bytes.checked_add(64))
        .ok_or(StorageError::Unavailable)
}
fn scalar_bytes(dtype: &DataType) -> Result<usize, StorageError> {
    match dtype {
        DataType::Null => Ok(0),
        DataType::Boolean | DataType::Int8 | DataType::UInt8 => Ok(1),
        DataType::Int16 | DataType::UInt16 | DataType::Float16 => Ok(2),
        DataType::Int32 | DataType::UInt32 | DataType::Float32 => Ok(4),
        DataType::Int64 | DataType::UInt64 | DataType::Float64 | DataType::Timestamp(..) => Ok(8),
        // Empty binary/string buffers contain offsets only; include the final offset separately.
        DataType::Utf8 | DataType::LargeUtf8 | DataType::Binary | DataType::LargeBinary => Ok(16),
        _ => Err(StorageError::Unavailable),
    }
}

#[cfg(test)]
mod http_tests;
#[cfg(test)]
mod tests;
