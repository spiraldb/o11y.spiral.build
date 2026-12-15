//! Sinks on the hosted collector: a Project whose main branch names its signal Tables `logs`,
//! `traces` and `metrics`. The collector writes them; setup creates and reads them.

use arrow_schema::{DataType, Field, Schema};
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

/// The prefix that makes a logs column a resource column: `resource.<attribute key>` holds that
/// resource attribute's string value. The column name is the whole mapping, and Spiral stores
/// names verbatim.
pub const RESOURCE_COLUMN_PREFIX: &str = "resource.";
/// The resource columns a Project sink maps, as the app's own sinks allow.
pub const MAX_RESOURCE_COLUMNS: usize = 16;
/// The longest attribute key a resource column may name.
const MAX_ATTRIBUTE_KEY_BYTES: usize = 1024;

/// The logs Table's resource columns as `(column, attribute key)`, in schema order: every
/// column named `resource.<attribute key>`. As the hosted collector reads them, a schema whose
/// resource column is not nullable UTF-8, has an empty or overlong key, or that maps more than
/// [`MAX_RESOURCE_COLUMNS`], is misconfigured: no row can be written to it.
pub fn resource_columns(schema: &Schema) -> Result<Vec<(String, String)>, StorageError> {
    let mut columns = Vec::new();
    for field in schema.fields() {
        let Some(key) = field.name().strip_prefix(RESOURCE_COLUMN_PREFIX) else {
            continue;
        };
        if !field.is_nullable()
            || *field.data_type() != DataType::Utf8
            || key.is_empty()
            || key.len() > MAX_ATTRIBUTE_KEY_BYTES
            || columns.iter().any(|(name, _)| name == field.name())
        {
            return Err(StorageError::Invalid);
        }
        columns.push((field.name().clone(), key.to_owned()));
    }
    if columns.len() > MAX_RESOURCE_COLUMNS {
        return Err(StorageError::Invalid);
    }
    Ok(columns)
}

/// The logs column that holds resource attribute `attribute_key`.
pub fn resource_column(attribute_key: &str) -> Result<Field, StorageError> {
    if attribute_key.is_empty()
        || attribute_key.len() > MAX_ATTRIBUTE_KEY_BYTES
        || attribute_key.chars().any(char::is_control)
    {
        return Err(StorageError::Invalid);
    }
    Ok(Field::new(
        format!("{RESOURCE_COLUMN_PREFIX}{attribute_key}"),
        DataType::Utf8,
        true,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const INGESTED_AT: &str = "ingested_at_unix_nano";

    #[test]
    fn resource_columns_are_named_after_their_attribute_and_malformed_ones_are_refused() {
        let base = || {
            vec![
                Field::new("attr_region", DataType::Utf8, true),
                resource_column("cloud.region").unwrap(),
            ]
        };
        assert_eq!(
            resource_columns(&Schema::new(base())).unwrap(),
            [(
                "resource.cloud.region".to_owned(),
                "cloud.region".to_owned()
            )]
        );
        let mut full = base();
        full.extend((1..16).map(|i| resource_column(&format!("k{i:02}")).unwrap()));
        assert_eq!(
            resource_columns(&Schema::new(full.clone())).unwrap().len(),
            16
        );
        full.push(resource_column("k16").unwrap());
        let overlong = format!("resource.{}", "k".repeat(1025));
        for (name, data_type, nullable) in [
            ("resource.count", DataType::Int64, true),
            ("resource.required", DataType::Utf8, false),
            ("resource.", DataType::Utf8, true),
            (overlong.as_str(), DataType::Utf8, true),
        ] {
            let mut fields = base();
            fields.push(Field::new(name, data_type, nullable));
            assert!(resource_columns(&Schema::new(fields)).is_err(), "{name}");
        }
        assert!(
            resource_columns(&Schema::new(full)).is_err(),
            "seventeen columns"
        );
    }

    #[test]
    fn a_resource_column_needs_a_bounded_printable_key() {
        let field = resource_column("k8s.namespace.name").unwrap();
        assert_eq!(field.name(), "resource.k8s.namespace.name");
        assert!(field.is_nullable() && *field.data_type() == DataType::Utf8);
        for key in [String::new(), "a\nb".to_owned(), "k".repeat(1025)] {
            assert!(resource_column(&key).is_err(), "{key:?}");
        }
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
