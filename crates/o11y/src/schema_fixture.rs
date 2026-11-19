use std::collections::BTreeMap;

use spiral::TableSchema;
use spiral::api::scandal::{
    ArrowIpcSchema, DerivedColumnRecipe, PinnedExpression, StoredColumn, TableColumn,
    TableDescription,
};
use spiral::arrow_schema::Schema;
use uuid::Uuid;

pub(crate) fn table_description(schema: &Schema, derived: &[&str]) -> TableDescription {
    let definitions = o11y_storage::http_log_column_definitions().unwrap();
    let mut columns = BTreeMap::new();
    let fields = schema
        .fields()
        .iter()
        .map(|field| {
            let id = Uuid::new_v4().to_string();
            let role = if derived.contains(&field.name().as_str()) {
                TableColumn::Derived(DerivedColumnRecipe {
                    declared_expression: definitions
                        .iter()
                        .find(|(name, _)| name == field.name())
                        .map(|(_, expression)| expression.clone()),
                    semantics_version: 1,
                    expression: PinnedExpression("AQ==".into()),
                    inputs: BTreeMap::new(),
                })
            } else {
                TableColumn::Stored(StoredColumn {})
            };
            columns.insert(id.clone(), role);
            let mut metadata = field.metadata().clone();
            metadata.insert(TableSchema::FIELD_ID_METADATA_KEY.into(), id);
            field.as_ref().clone().with_metadata(metadata)
        })
        .collect::<Vec<_>>();
    let schema = Schema::new_with_metadata(fields, schema.metadata().clone());
    TableDescription {
        schema: ArrowIpcSchema::from_schema(&schema).unwrap(),
        columns,
    }
}
