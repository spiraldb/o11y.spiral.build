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

/// Why the hosted collector refuses a logs Table's resource columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceColumnFault {
    /// The column is not nullable UTF-8.
    NotNullableString,
    /// The column is named only `resource.`.
    EmptyKey,
    /// The attribute key is longer than 1024 bytes.
    KeyTooLong,
    /// The attribute key holds a control character.
    ControlCharacter,
    /// Another column has the same name.
    Duplicate,
    /// The column is the seventeenth, past [`MAX_RESOURCE_COLUMNS`].
    TooMany,
}

/// The first resource column that makes a logs Table's set misconfigured, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MisconfiguredResourceColumn {
    pub column: String,
    pub fault: ResourceColumnFault,
}

/// The logs Table's resource columns as `(column, attribute key)`, in schema order: every
/// column named `resource.<attribute key>`. As the hosted collector reads them, one column that
/// is not nullable UTF-8, has an empty, overlong or control-character key, repeats a name, or
/// is past [`MAX_RESOURCE_COLUMNS`] misconfigures the set: no row can be written to the Table.
pub fn resource_columns(
    schema: &Schema,
) -> Result<Vec<(String, String)>, MisconfiguredResourceColumn> {
    let mut columns: Vec<(String, String)> = Vec::new();
    for field in schema.fields() {
        let Some(key) = field.name().strip_prefix(RESOURCE_COLUMN_PREFIX) else {
            continue;
        };
        let fault = if !field.is_nullable() || *field.data_type() != DataType::Utf8 {
            Some(ResourceColumnFault::NotNullableString)
        } else if let Err(fault) = attribute_key_fault(key) {
            Some(fault)
        } else if columns.iter().any(|(name, _)| name == field.name()) {
            Some(ResourceColumnFault::Duplicate)
        } else if columns.len() == MAX_RESOURCE_COLUMNS {
            Some(ResourceColumnFault::TooMany)
        } else {
            None
        };
        if let Some(fault) = fault {
            return Err(MisconfiguredResourceColumn {
                column: field.name().clone(),
                fault,
            });
        }
        columns.push((field.name().clone(), key.to_owned()));
    }
    Ok(columns)
}

fn attribute_key_fault(key: &str) -> Result<(), ResourceColumnFault> {
    if key.is_empty() {
        Err(ResourceColumnFault::EmptyKey)
    } else if key.len() > MAX_ATTRIBUTE_KEY_BYTES {
        Err(ResourceColumnFault::KeyTooLong)
    } else if key.chars().any(char::is_control) {
        Err(ResourceColumnFault::ControlCharacter)
    } else {
        Ok(())
    }
}

/// The logs column that holds resource attribute `attribute_key`.
pub fn resource_column(attribute_key: &str) -> Result<Field, StorageError> {
    attribute_key_fault(attribute_key).map_err(|_| StorageError::Invalid)?;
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
        for (name, data_type, nullable, fault) in [
            (
                "resource.count",
                DataType::Int64,
                true,
                ResourceColumnFault::NotNullableString,
            ),
            (
                "resource.required",
                DataType::Utf8,
                false,
                ResourceColumnFault::NotNullableString,
            ),
            (
                "resource.",
                DataType::Utf8,
                true,
                ResourceColumnFault::EmptyKey,
            ),
            (
                overlong.as_str(),
                DataType::Utf8,
                true,
                ResourceColumnFault::KeyTooLong,
            ),
            (
                "resource.a\u{7}b",
                DataType::Utf8,
                true,
                ResourceColumnFault::ControlCharacter,
            ),
            (
                "resource.a\u{7f}b",
                DataType::Utf8,
                true,
                ResourceColumnFault::ControlCharacter,
            ),
            (
                "resource.a\u{85}b",
                DataType::Utf8,
                true,
                ResourceColumnFault::ControlCharacter,
            ),
            (
                "resource.cloud.region",
                DataType::Utf8,
                true,
                ResourceColumnFault::Duplicate,
            ),
        ] {
            let mut fields = base();
            fields.push(Field::new(name, data_type, nullable));
            assert_eq!(
                resource_columns(&Schema::new(fields)),
                Err(MisconfiguredResourceColumn {
                    column: name.to_owned(),
                    fault
                }),
            );
        }
        assert_eq!(
            resource_columns(&Schema::new(full)),
            Err(MisconfiguredResourceColumn {
                column: "resource.k16".to_owned(),
                fault: ResourceColumnFault::TooMany
            }),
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
