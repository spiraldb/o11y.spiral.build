//! App-owned HTTP semantics expressed as generic protobuf Derived Columns.
use crate::expression::to_wire;
use o11y_model::HttpColumnIds;
use spiral::arrow_schema::DataType;
use spiral::scandal::schema::column::Role;
use spiral::{Expression, NamedExpression, Table, TableSchema};
use uuid::Uuid;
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

/// Return the identities of the typed built-ins. Accept these identities only after an
/// authorized canonical declaration; descriptions alone do not establish recipe ownership.
pub fn http_log_column_ids(description: &TableSchema) -> Result<HttpColumnIds, StorageError> {
    let schema = description.schema().map_err(storage_error)?;
    let id = |name: &str, dtype: DataType| {
        let index = schema
            .index_of(name)
            .map_err(|_| StorageError::Unavailable)?;
        let field = schema.field(index);
        let column = &description.as_proto().fields[index];
        if field.data_type() != &dtype
            || !field.is_nullable()
            || field.metadata().contains_key("ARROW:extension:name")
            || !matches!(&column.role, Some(Role::Derived(recipe)) if recipe.semantics_version == 1)
        {
            return Err(StorageError::Unavailable);
        }
        Uuid::from_slice(
            &column
                .identity
                .as_ref()
                .ok_or(StorageError::Unavailable)?
                .field_id,
        )
        .map_err(|_| StorageError::Unavailable)
    };
    let ids = HttpColumnIds {
        method: id(HTTP_METHOD_COLUMN, DataType::Utf8)?,
        status: id(HTTP_STATUS_COLUMN, DataType::Int64)?,
    };
    ids.validate().map_err(|_| StorageError::Unavailable)?;
    Ok(ids)
}
