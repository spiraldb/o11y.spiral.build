//! App-owned HTTP semantics expressed as generic protobuf Derived Columns.
use spiral::api::scandal::{DerivedColumnDefinition, SchemaDefinitionRequest};
use spiral::{Expression, NamedExpression, ScanOptions, Table};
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
                Expression::new(col("log_record_proto")).map_err(|_| StorageError::Invalid)?,
                Expression::new(lit(Scalar::binary(
                    DESCRIPTOR.to_vec(),
                    Nullability::NonNullable,
                )))
                .map_err(|_| StorageError::Invalid)?,
                Expression::new(lit("opentelemetry.proto.logs.v1.LogRecord"))
                    .map_err(|_| StorageError::Invalid)?,
                Expression::new(lit(path)).map_err(|_| StorageError::Invalid)?,
            ],
        )
        .map_err(|_| StorageError::Invalid)?;
        Ok((name.to_owned(), expression))
    })
    .collect()
}

/// Declare missing HTTP Derived Columns without rewriting stored telemetry. The caller must
/// stage and publish the returned Table; exact reads evaluate historical rows before any fill.
/// Existing built-in names must be Derived Columns with these exact Host-bound recipes.
pub async fn ensure_http_log_columns(table: &Table) -> Result<Table, StorageError> {
    let definitions = http_log_column_definitions()?
        .into_iter()
        .map(|(name, expression)| NamedExpression::new(name, expression))
        .collect();
    table
        .ensure_derived_columns(definitions)
        .await
        .map_err(storage_error)
}

/// Read-only assertion of the recipes at an exact Table version. A replacement, unavailable
/// Host function or lost authority fails the read; it never changes a definition.
pub(crate) async fn validate_http_log_column_definitions(
    table: &Table,
) -> Result<(), StorageError> {
    let expected_derived_columns = http_log_column_definitions()?
        .into_iter()
        .map(|(name, expression)| DerivedColumnDefinition { name, expression })
        .collect();
    let scan = table
        .scan(ScanOptions {
            limit: Some(0),
            schema_definition: Some(SchemaDefinitionRequest {
                expected_derived_columns,
            }),
            ..Default::default()
        })
        .await
        .map_err(storage_error)?;
    if !scan.derived_columns().is_some_and(|names| {
        [HTTP_METHOD_COLUMN, HTTP_STATUS_COLUMN]
            .iter()
            .all(|name| names.iter().any(|present| present == name))
    }) {
        return Err(StorageError::Unavailable);
    }
    Ok(())
}
