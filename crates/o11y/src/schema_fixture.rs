use base64::Engine;
use prost::Message;
use spiral::api::scandal::{ArrowIpcSchema, TableDescription};
use spiral::arrow_schema::{DataType, Field, Schema};
use spiral::scandal::schema::{self, column::Role};
use uuid::Uuid;

pub(crate) fn table_description(schema: &Schema, derived: &[&str]) -> TableDescription {
    let metadata = schema::TableMetadata {
        fields: schema
            .fields()
            .iter()
            .map(|field| field_metadata(field, derived.contains(&field.name().as_str())))
            .collect(),
    };
    TableDescription {
        schema: ArrowIpcSchema::from_schema(schema).unwrap(),
        metadata: base64::engine::general_purpose::STANDARD.encode(metadata.encode_to_vec()),
    }
}

fn field_metadata(field: &Field, derived: bool) -> schema::Column {
    schema::Column {
        identity: Some(field_identity(field)),
        role: Some(if derived {
            Role::Derived(schema::Derived {
                semantics_version: 1,
                expression: vec![1],
                inputs: vec![],
            })
        } else {
            Role::Stored(schema::Stored {})
        }),
    }
}

fn field_identity(field: &Field) -> schema::FieldIdentity {
    let children = if field.metadata().contains_key("ARROW:extension:name") {
        vec![]
    } else {
        match field.data_type() {
            DataType::Struct(fields) => fields.iter().map(|field| field_identity(field)).collect(),
            DataType::List(item)
            | DataType::LargeList(item)
            | DataType::ListView(item)
            | DataType::LargeListView(item)
            | DataType::FixedSizeList(item, _) => vec![field_identity(item)],
            _ => vec![],
        }
    };
    schema::FieldIdentity {
        field_id: Uuid::new_v4().as_bytes().to_vec(),
        children,
    }
}
