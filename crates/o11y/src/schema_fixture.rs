use base64::Engine;
use prost::Message;
use spiral::api::scandal::TableDescription;
use spiral::arrow_schema::{DataType, Field, Schema};
use spiral::scandal::schema::dtype::{PType, d_type::DtypeType};
use spiral::scandal::schema::{self, column::Role, dtype};
use uuid::Uuid;

pub(crate) fn table_schema(schema: &Schema, derived: &[&str]) -> schema::TableSchema {
    schema::TableSchema {
        dtype: Some(dtype::DType {
            dtype_type: Some(DtypeType::Struct(dtype::Struct {
                names: schema
                    .fields()
                    .iter()
                    .map(|field| field.name().clone())
                    .collect(),
                dtypes: schema
                    .fields()
                    .iter()
                    .map(|field| field_dtype(field))
                    .collect(),
                nullable: false,
            })),
        }),
        fields: schema
            .fields()
            .iter()
            .map(|field| field_metadata(field, derived.contains(&field.name().as_str())))
            .collect(),
    }
}

pub(crate) fn table_description(schema: &Schema, derived: &[&str]) -> TableDescription {
    TableDescription {
        schema: base64::engine::general_purpose::STANDARD
            .encode(table_schema(schema, derived).encode_to_vec()),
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
    schema::FieldIdentity {
        field_id: Uuid::new_v4().as_bytes().to_vec(),
        children: match field.data_type() {
            DataType::List(item) => vec![field_identity(item)],
            _ => vec![],
        },
    }
}

fn field_dtype(field: &Field) -> dtype::DType {
    let nullable = field.is_nullable();
    let dtype_type = match field.data_type() {
        DataType::Boolean => DtypeType::Bool(dtype::Bool { nullable }),
        DataType::Utf8 => DtypeType::Utf8(dtype::Utf8 { nullable }),
        DataType::Binary => DtypeType::Binary(dtype::Binary { nullable }),
        DataType::List(item) => DtypeType::List(Box::new(dtype::List {
            element_type: Some(Box::new(field_dtype(item))),
            nullable,
        })),
        dtype => {
            let r#type = match dtype {
                DataType::Int32 => PType::PtypeI32 as i32,
                DataType::Int64 => PType::PtypeI64 as i32,
                DataType::UInt32 => PType::PtypeU32 as i32,
                DataType::UInt64 => PType::PtypeU64 as i32,
                DataType::Float64 => PType::PtypeF64 as i32,
                _ => panic!("unsupported fixture dtype {dtype:?}"),
            };
            DtypeType::Primitive(dtype::Primitive { r#type, nullable })
        }
    };
    let storage = dtype::DType {
        dtype_type: Some(dtype_type),
    };
    match field.metadata().get("ARROW:extension:name") {
        Some(id) => dtype::DType {
            dtype_type: Some(DtypeType::Extension(Box::new(dtype::Extension {
                id: id.clone(),
                storage_dtype: Some(Box::new(storage)),
                metadata: field
                    .metadata()
                    .get("ARROW:extension:metadata")
                    .map(|value| value.as_bytes().to_vec()),
            }))),
        },
        None => storage,
    }
}
