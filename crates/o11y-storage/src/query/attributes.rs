//! OTLP attribute columns and filters, read from the stored protobuf payloads with the
//! server-side `spql.proto.decode` / `spql.proto.get` functions. Only the projected attributes
//! are decoded, and filters run inside the scan before its row limit.
use crate::VortexExpressionExt;
use std::collections::HashSet;

use arrow_array::{
    Array, BinaryArray, BooleanArray, Float64Array, Int64Array, RecordBatch, StringArray,
    StructArray,
};
use o11y_model::DomainError;
use spiral::{Expression, NamedExpression};
use vortex_array::dtype::{DType, Nullability};
use vortex_array::expr::{col, lit};
use vortex_array::scalar::Scalar;

/// Compiled from the `.proto` files of the locked `opentelemetry-proto` crate that encodes
/// the stored payloads. `scripts/otlp_descriptor.py --check` keeps it current.
const OTLP_LOGS_DESCRIPTOR: &[u8] = include_bytes!("../../proto/otlp-logs.fds");

pub const MAX_ATTRIBUTE_COLUMNS: usize = 16;
pub const MAX_ATTRIBUTE_FILTERS: usize = 8;
const MAX_ATTRIBUTE_KEY_BYTES: usize = 1024;
const MAX_ATTRIBUTE_VALUE_BYTES: usize = 1024;

/// Which stored OTLP message holds the attribute.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AttributeSource {
    /// `LogRecord.attributes` in `log_record_proto`.
    Record,
    /// `Resource.attributes` in `resource_proto`; null when the record had no Resource.
    Resource,
    /// `InstrumentationScope.attributes` in `scope_proto`; null when the record had no Scope.
    Scope,
}
impl AttributeSource {
    const ALL: [Self; 3] = [Self::Record, Self::Resource, Self::Scope];

    fn column(self) -> &'static str {
        match self {
            Self::Record => "log_record_proto",
            Self::Resource => "resource_proto",
            Self::Scope => "scope_proto",
        }
    }
    fn message(self) -> &'static str {
        match self {
            Self::Record => "opentelemetry.proto.logs.v1.LogRecord",
            Self::Resource => "opentelemetry.proto.resource.v1.Resource",
            Self::Scope => "opentelemetry.proto.common.v1.InstrumentationScope",
        }
    }
    fn output(self) -> &'static str {
        match self {
            Self::Record => "__o11y_record_attributes",
            Self::Resource => "__o11y_resource_attributes",
            Self::Scope => "__o11y_scope_attributes",
        }
    }
}

/// One exact attribute key. When a key repeats, the first occurrence in wire order is used,
/// even when it has no scalar value.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AttributeRef {
    pub source: AttributeSource,
    pub key: String,
}

/// A typed literal. A filter matches only values of the same OTLP type, so the integer 200
/// does not match the string "200". Doubles are finite.
#[derive(Clone, Debug, PartialEq)]
pub enum AttributeLiteral {
    String(String),
    Int(i64),
    Double(f64),
    Bool(bool),
}

/// How the stored value compares with the literal. Strings and booleans support only
/// `Eq` and `Neq`; numbers support all six.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttributeOperator {
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
}
impl AttributeOperator {
    fn function(self) -> &'static str {
        match self {
            Self::Eq => "spql.eq",
            Self::Neq => "spql.neq",
            Self::Lt => "spql.lt",
            Self::Lte => "spql.lte",
            Self::Gt => "spql.gt",
            Self::Gte => "spql.gte",
        }
    }
}

/// A null extraction (absent key, absent message or another value type) never matches,
/// including for `Neq`.
#[derive(Clone, Debug, PartialEq)]
pub struct AttributeFilter {
    pub attribute: AttributeRef,
    pub operator: AttributeOperator,
    pub value: AttributeLiteral,
}

/// The first value stored for a requested key.
#[derive(Clone, Debug, PartialEq)]
pub enum AttributeValue {
    /// No element has the key, or the message itself is absent.
    Absent,
    String(String),
    Int(i64),
    Double(f64),
    Bool(bool),
    Bytes(Vec<u8>),
    /// The key is present with an array, key/value list or empty value; the OTLP inspector
    /// shows it in full.
    Other,
}

pub(super) fn validate(
    columns: &[AttributeRef],
    filters: &[AttributeFilter],
) -> Result<(), DomainError> {
    let mut unique = HashSet::new();
    let valid_key = |attribute: &AttributeRef| {
        !attribute.key.is_empty() && attribute.key.len() <= MAX_ATTRIBUTE_KEY_BYTES
    };
    if columns.len() > MAX_ATTRIBUTE_COLUMNS
        || filters.len() > MAX_ATTRIBUTE_FILTERS
        || columns
            .iter()
            .any(|column| !valid_key(column) || !unique.insert(column))
        || filters.iter().any(|filter| {
            let ordered = !matches!(
                filter.operator,
                AttributeOperator::Eq | AttributeOperator::Neq
            );
            !valid_key(&filter.attribute)
                || match &filter.value {
                    AttributeLiteral::String(v) => ordered || v.len() > MAX_ATTRIBUTE_VALUE_BYTES,
                    AttributeLiteral::Bool(_) => ordered,
                    AttributeLiteral::Double(v) => !v.is_finite(),
                    AttributeLiteral::Int(_) => false,
                }
        })
    {
        return Err(DomainError::Invalid);
    }
    Ok(())
}

/// The scalar arms of OTLP `AnyValue`, plus the matched `key` to tell a present key from an
/// absent one. Field names are the decode output names.
const ARMS: [(&str, &str); 6] = [
    ("key", "key"),
    ("string", "value.string_value"),
    ("int", "value.int_value"),
    ("double", "value.double_value"),
    ("bool", "value.bool_value"),
    ("bytes", "value.bytes_value"),
];

fn selector(key: &str) -> String {
    // The selector compares against a JSON string literal.
    format!("attributes[key={}]", serde_json::Value::from(key))
}

fn invalid<E>(_: E) -> DomainError {
    DomainError::Invalid
}

fn proto_call(
    function: &str,
    source: AttributeSource,
    selection: Scalar,
) -> Result<Expression, DomainError> {
    Expression::call(
        function,
        vec![
            Expression::new(col(source.column())).map_err(invalid)?,
            Expression::new(lit(Scalar::binary(
                OTLP_LOGS_DESCRIPTOR.to_vec(),
                Nullability::NonNullable,
            )))
            .map_err(invalid)?,
            Expression::new(lit(source.message())).map_err(invalid)?,
            Expression::new(lit(selection)).map_err(invalid)?,
        ],
    )
    .map_err(invalid)
}

fn field_name(index: usize, arm: &str) -> String {
    format!("c{index}_{arm}")
}

/// One `spql.proto.decode` per payload column that has requested attributes.
pub(super) fn projections(columns: &[AttributeRef]) -> Result<Vec<NamedExpression>, DomainError> {
    let mut outputs = Vec::new();
    for source in AttributeSource::ALL {
        let mut names = Vec::new();
        let mut paths = Vec::new();
        for (index, column) in columns.iter().enumerate() {
            if column.source != source {
                continue;
            }
            let prefix = selector(&column.key);
            for (arm, suffix) in ARMS {
                names.push(field_name(index, arm));
                paths.push(Scalar::from(format!("{prefix}.{suffix}")));
            }
        }
        if names.is_empty() {
            continue;
        }
        let dtype = DType::struct_(
            names
                .iter()
                .map(|name| (name.as_str(), DType::Utf8(Nullability::NonNullable))),
            Nullability::NonNullable,
        );
        outputs.push(NamedExpression::new(
            source.output(),
            proto_call("spql.proto.decode", source, Scalar::struct_(dtype, paths))?,
        ));
    }
    Ok(outputs)
}

/// Comparison on the attribute's typed `AnyValue` arm; nulls do not match.
pub(super) fn filter(filter: &AttributeFilter) -> Result<Expression, DomainError> {
    let (arm, value) = match &filter.value {
        AttributeLiteral::String(value) => ("string_value", Scalar::from(value.clone())),
        AttributeLiteral::Int(value) => ("int_value", Scalar::from(*value)),
        AttributeLiteral::Double(value) => ("double_value", Scalar::from(*value)),
        AttributeLiteral::Bool(value) => ("bool_value", Scalar::from(*value)),
    };
    let path = format!("{}.value.{arm}", selector(&filter.attribute.key));
    let extracted = proto_call(
        "spql.proto.get",
        filter.attribute.source,
        Scalar::from(path),
    )?;
    Expression::call(
        filter.operator.function(),
        vec![extracted, Expression::new(lit(value)).map_err(invalid)?],
    )
    .map_err(invalid)
}

/// Typed views over the decode outputs of one batch, in request column order.
pub(super) struct AttributeBatch<'a> {
    columns: Vec<AttributeArms<'a>>,
}
struct AttributeArms<'a> {
    present: &'a StructArray,
    key: &'a StringArray,
    string: &'a StringArray,
    int: &'a Int64Array,
    double: &'a Float64Array,
    boolean: &'a BooleanArray,
    bytes: &'a BinaryArray,
}

fn child<'a, T: 'static>(parent: &'a StructArray, name: &str) -> Result<&'a T, DomainError> {
    parent
        .column_by_name(name)
        .and_then(|v| v.as_any().downcast_ref())
        .ok_or(DomainError::Unavailable)
}

impl<'a> AttributeBatch<'a> {
    pub(super) fn new(
        batch: &'a RecordBatch,
        columns: &[AttributeRef],
    ) -> Result<Self, DomainError> {
        let columns = columns
            .iter()
            .enumerate()
            .map(|(index, column)| {
                let present: &StructArray = batch
                    .column_by_name(column.source.output())
                    .and_then(|v| v.as_any().downcast_ref())
                    .ok_or(DomainError::Unavailable)?;
                let arm = |name| field_name(index, name);
                Ok(AttributeArms {
                    present,
                    key: child(present, &arm("key"))?,
                    string: child(present, &arm("string"))?,
                    int: child(present, &arm("int"))?,
                    double: child(present, &arm("double"))?,
                    boolean: child(present, &arm("bool"))?,
                    bytes: child(present, &arm("bytes"))?,
                })
            })
            .collect::<Result<_, DomainError>>()?;
        Ok(Self { columns })
    }

    pub(super) fn values(&self, row: usize) -> Vec<AttributeValue> {
        self.columns.iter().map(|arms| arms.value(row)).collect()
    }
}
impl AttributeArms<'_> {
    fn value(&self, row: usize) -> AttributeValue {
        if self.present.is_null(row) || self.key.is_null(row) {
            AttributeValue::Absent
        } else if !self.string.is_null(row) {
            AttributeValue::String(self.string.value(row).to_owned())
        } else if !self.int.is_null(row) {
            AttributeValue::Int(self.int.value(row))
        } else if !self.double.is_null(row) {
            AttributeValue::Double(self.double.value(row))
        } else if !self.boolean.is_null(row) {
            AttributeValue::Bool(self.boolean.value(row))
        } else if !self.bytes.is_null(row) {
            AttributeValue::Bytes(self.bytes.value(row).to_vec())
        } else {
            AttributeValue::Other
        }
    }
}

/// Bytes a value can occupy in the JSON response, before the caller's escaping multiplier.
pub(super) fn value_len(value: &AttributeValue) -> usize {
    match value {
        AttributeValue::String(value) => value.len(),
        AttributeValue::Bytes(value) => value.len() * 2,
        AttributeValue::Int(_) | AttributeValue::Double(_) => 24,
        AttributeValue::Absent | AttributeValue::Bool(_) | AttributeValue::Other => 8,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selectors_quote_keys_as_json_strings() {
        assert_eq!(selector(r#"a"b\c.d"#), r#"attributes[key="a\"b\\c.d"]"#);
    }

    #[test]
    fn validation_bounds_columns_filters_and_keys() {
        let attribute = |key: &str| AttributeRef {
            source: AttributeSource::Record,
            key: key.into(),
        };
        assert!(validate(&[attribute("k")], &[]).is_ok());
        assert!(validate(&[attribute("")], &[]).is_err());
        assert!(validate(&[attribute("k"), attribute("k")], &[]).is_err());
        let resource = AttributeRef {
            source: AttributeSource::Resource,
            key: "k".into(),
        };
        assert!(validate(&[attribute("k"), resource], &[]).is_ok());
        let many: Vec<_> = (0..=MAX_ATTRIBUTE_COLUMNS)
            .map(|i| attribute(&i.to_string()))
            .collect();
        assert!(validate(&many, &[]).is_err());
        let filter = |operator, value| AttributeFilter {
            attribute: attribute("k"),
            operator,
            value,
        };
        let long = AttributeLiteral::String("x".repeat(MAX_ATTRIBUTE_VALUE_BYTES + 1));
        assert!(validate(&[], &[filter(AttributeOperator::Eq, long)]).is_err());
        // Ordering applies to numbers only, and doubles must be finite.
        let text = || AttributeLiteral::String("a".into());
        assert!(validate(&[], &[filter(AttributeOperator::Neq, text())]).is_ok());
        assert!(validate(&[], &[filter(AttributeOperator::Gt, text())]).is_err());
        let flag = AttributeLiteral::Bool(true);
        assert!(validate(&[], &[filter(AttributeOperator::Lt, flag)]).is_err());
        let ratio = AttributeLiteral::Double(1.5);
        assert!(validate(&[], &[filter(AttributeOperator::Gte, ratio)]).is_ok());
        let nan = AttributeLiteral::Double(f64::NAN);
        assert!(validate(&[], &[filter(AttributeOperator::Eq, nan)]).is_err());
    }

    #[test]
    fn projections_decode_each_payload_once() {
        let columns = [
            AttributeRef {
                source: AttributeSource::Record,
                key: "http.request.method".into(),
            },
            AttributeRef {
                source: AttributeSource::Resource,
                key: "host.name".into(),
            },
            AttributeRef {
                source: AttributeSource::Record,
                key: "http.response.status_code".into(),
            },
            AttributeRef {
                source: AttributeSource::Scope,
                key: "logger.kind".into(),
            },
        ];
        let outputs = projections(&columns).unwrap();
        assert_eq!(outputs.len(), 3);
        assert!(projections(&[]).unwrap().is_empty());
    }
}
