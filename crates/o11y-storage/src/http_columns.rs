//! App-owned HTTP semantics expressed as generic protobuf Derived Columns.
use crate::expression::to_wire;
use spiral::{Expression, SchemaChange, Table};
use vortex_array::dtype::Nullability;
use vortex_array::expr::{col, lit};
use vortex_array::scalar::Scalar;

use crate::{StorageError, storage_error};

pub const HTTP_METHOD_COLUMN: &str = "http_request_method";
pub const HTTP_STATUS_COLUMN: &str = "http_response_status_code";
const DESCRIPTOR: &[u8] = include_bytes!("../proto/otlp-logs.fds");

/// Exact typed OTLP attribute expressions; missing keys and other AnyValue arms are null.
/// Duplicate keys select the first occurrence, matching ordinary attribute queries.
pub fn http_log_column_definitions() -> Result<Vec<(String, Expression)>, StorageError> {
    [
        (
            HTTP_METHOD_COLUMN,
            "attributes[key=\"http.request.method\"].value.string_value",
        ),
        (
            HTTP_STATUS_COLUMN,
            "attributes[key=\"http.response.status_code\"].value.int_value",
        ),
    ]
    .into_iter()
    .map(|(name, path)| {
        let expression = Expression::call(
            "spql.proto.get",
            vec![
                to_wire(col("log_record_proto")).map_err(|_| StorageError::Invalid)?,
                to_wire(lit(Scalar::binary(
                    DESCRIPTOR.to_vec(),
                    Nullability::NonNullable,
                )))
                .map_err(|_| StorageError::Invalid)?,
                to_wire(lit("opentelemetry.proto.logs.v1.LogRecord"))
                    .map_err(|_| StorageError::Invalid)?,
                to_wire(lit(path)).map_err(|_| StorageError::Invalid)?,
            ],
        )
        .map_err(|_| StorageError::Invalid)?;
        Ok((name.to_owned(), expression))
    })
    .collect()
}

/// Declare missing HTTP Derived Columns without rewriting stored telemetry. The caller must
/// stage and publish the returned Table; exact reads evaluate historical rows before any fill.
/// Existing names are used as ordinary columns, regardless of their stored or derived role.
pub async fn ensure_http_log_columns(table: &Table) -> Result<Table, StorageError> {
    let schema = table.schema().await.map_err(storage_error)?;
    let changes = http_log_column_definitions()?
        .into_iter()
        .filter(|(name, _)| schema.field_with_name(name).is_err())
        .map(|(name, expression)| SchemaChange::AddDerivedColumn { name, expression });
    table.alter_schema(changes).await.map_err(storage_error)
}
