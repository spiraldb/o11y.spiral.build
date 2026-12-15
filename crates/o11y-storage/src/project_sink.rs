//! Sinks on the hosted collector: a Project whose main branch names its signal Tables `logs`,
//! `traces` and `metrics`. The collector writes them; setup creates and reads them.

use arrow_schema::Schema;
use o11y_model::{DomainError, Signal};
use spiral::{ScanOptions, Table};
use vortex_expr::{col, gt_eq, lit};

use crate::expression::to_wire;
use crate::{SignalLayout, StorageError, storage_error};

/// The branch the hosted collector writes.
pub const PROJECT_SINK_BRANCH: &str = "main";
/// A Project sink's signals, in the order setup creates their Tables.
pub const PROJECT_SINK_SIGNALS: [Signal; 3] = [Signal::Logs, Signal::Traces, Signal::Metrics];
const INGESTED_AT: &str = "ingested_at_unix_nano";

/// The Catalog name of `signal`'s Table in a Project sink, as the hosted collector resolves it.
pub fn project_sink_table(signal: &Signal) -> Result<&'static str, StorageError> {
    match signal {
        Signal::Logs => Ok("logs"),
        Signal::Traces => Ok("traces"),
        Signal::Metrics => Ok("metrics"),
        _ => Err(StorageError::Invalid),
    }
}

impl SignalLayout {
    /// Whether a Table with `schema` can take this signal's rows: it has every column of the
    /// layout, with the same type. Added columns, such as logs resource columns, are allowed.
    pub fn accepts(&self, schema: &Schema) -> bool {
        self.schema.fields().iter().all(|field| {
            schema
                .field_with_name(field.name())
                .is_ok_and(|existing| existing.data_type() == field.data_type())
        })
    }
}

/// Whether `table` holds a row the collector ingested at or after `since_unix_nanos`. Ingest
/// segments become visible once the Table's fold Automation appends them to main.
pub async fn has_rows_ingested_since(
    table: &Table,
    since_unix_nanos: u64,
) -> Result<bool, DomainError> {
    let filter = to_wire(gt_eq(col(INGESTED_AT), lit(since_unix_nanos)))
        .map_err(|_| DomainError::Invalid)?;
    let mut stream = table
        .scan(ScanOptions {
            columns: Some(vec![INGESTED_AT.into()]),
            filter: Some(filter),
            limit: Some(1),
            ..Default::default()
        })
        .await
        .map_err(read_error)?
        .into_stream();
    while let Some(batch) = stream.next_batch().await {
        if batch.map_err(read_error)?.num_rows() > 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

fn read_error(error: spiral::Error) -> DomainError {
    match storage_error(error) {
        StorageError::NotFound => DomainError::NotFound,
        _ => DomainError::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use arrow_schema::{DataType, Field};

    use super::*;

    #[test]
    fn a_layout_accepts_its_own_schema_with_added_columns_but_not_a_changed_type() {
        let layout = SignalLayout::new(&Signal::Logs).unwrap();
        let mut fields: Vec<Field> = layout
            .schema
            .fields()
            .iter()
            .map(|field| field.as_ref().clone())
            .collect();
        assert!(layout.accepts(&Schema::new(fields.clone())));
        fields.push(Field::new("attr_region", DataType::Utf8, true));
        assert!(layout.accepts(&Schema::new(fields.clone())));
        let index = fields
            .iter()
            .position(|field| field.name() == INGESTED_AT)
            .unwrap();
        fields[index] = Field::new(INGESTED_AT, DataType::Utf8, true);
        assert!(!layout.accepts(&Schema::new(fields.clone())));
        fields.remove(index);
        assert!(!layout.accepts(&Schema::new(fields)));
        // A spans Table is not a logs Table.
        assert!(!layout.accepts(&SignalLayout::new(&Signal::Traces).unwrap().schema));
    }
}
