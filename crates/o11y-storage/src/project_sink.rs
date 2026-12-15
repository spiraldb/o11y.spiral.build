//! Sinks on the hosted collector: a Project whose main branch names its signal Tables `logs`,
//! `traces` and `metrics`. The collector writes them; setup creates and reads them.

use arrow_schema::{DataType, Schema};
use o11y_model::Signal;

use crate::{SignalLayout, StorageError};

/// The branch the hosted collector writes.
pub const PROJECT_SINK_BRANCH: &str = "main";
/// A Project sink's signals, in the order setup creates their Tables.
pub const PROJECT_SINK_SIGNALS: [Signal; 3] = [Signal::Logs, Signal::Traces, Signal::Metrics];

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

/// The field metadata key that maps a logs column to the resource attribute it holds.
pub const RESOURCE_ATTRIBUTE_KEY: &str = "o11y.resource_attribute";
/// The resource columns a Project sink's views read, as the app's own sinks allow.
pub const MAX_RESOURCE_COLUMNS: usize = 16;

/// The logs Table's resource columns as `(column, attribute key)`, in schema order: nullable
/// UTF-8 `attr_` columns whose field metadata names an attribute, as the hosted collector
/// writes them. Only the first [`MAX_RESOURCE_COLUMNS`] are returned.
pub fn resource_columns(schema: &Schema) -> Vec<(String, String)> {
    schema
        .fields()
        .iter()
        .filter(|field| {
            field.name().starts_with("attr_")
                && field.is_nullable()
                && *field.data_type() == DataType::Utf8
        })
        .filter_map(|field| {
            let key = field.metadata().get(RESOURCE_ATTRIBUTE_KEY)?;
            (!key.is_empty()).then(|| (field.name().clone(), key.clone()))
        })
        .take(MAX_RESOURCE_COLUMNS)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use arrow_schema::Field;

    use super::*;

    const INGESTED_AT: &str = "ingested_at_unix_nano";

    #[test]
    fn resource_columns_are_annotated_nullable_utf8_attr_columns() {
        let annotated = |name: &str, data_type: DataType, nullable: bool, key: &str| {
            Field::new(name, data_type, nullable).with_metadata(HashMap::from([(
                RESOURCE_ATTRIBUTE_KEY.to_owned(),
                key.to_owned(),
            )]))
        };
        let mut fields = vec![
            annotated("attr_region", DataType::Utf8, true, "cloud.region"),
            Field::new("attr_plain", DataType::Utf8, true),
            annotated("attr_count", DataType::Int64, true, "count"),
            annotated("attr_required", DataType::Utf8, false, "required"),
            annotated("region", DataType::Utf8, true, "host.name"),
        ];
        fields.extend((0..20).map(|i| {
            annotated(
                &format!("attr_{i:02}"),
                DataType::Utf8,
                true,
                &format!("k{i}"),
            )
        }));
        let columns = resource_columns(&Schema::new(fields));
        assert_eq!(columns.len(), MAX_RESOURCE_COLUMNS);
        assert_eq!(
            columns[0],
            ("attr_region".to_owned(), "cloud.region".to_owned())
        );
        assert_eq!(columns[1].0, "attr_00");
    }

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
