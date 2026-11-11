//! OTLP JSON for the stored protobuf record and its optional context messages.

use base64::{Engine, engine::general_purpose::STANDARD};
use prost::Message;
use serde_json::{Map, Value};

use crate::otlp::{
    common::v1::{AnyValue, EntityRef, InstrumentationScope, KeyValue, any_value},
    logs::v1::LogRecord,
    resource::v1::Resource,
};

const MAX_ITEMS: usize = 32_768;
// A key/value list adds several JSON containers for each nested OTLP value. Leave room for
// the enclosing record and the API envelope within the standard JSON parser depth.
const MAX_VALUE_DEPTH: usize = 24;

pub struct LogPayloadJson {
    pub record: Value,
    pub resource: Option<Value>,
    pub scope: Option<Value>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum LogPayloadJsonError {
    #[error("stored OTLP protobuf is malformed")]
    Malformed,
    #[error("stored OTLP payload exceeds the JSON structure limit")]
    StructureLimit,
}

/// Decode the pinned official messages and render their known fields with OTLP JSON
/// encodings. The caller bounds the protobuf byte lengths before decoding.
pub fn decode_log_payload_json(
    record: &[u8],
    resource: Option<&[u8]>,
    scope: Option<&[u8]>,
) -> Result<LogPayloadJson, LogPayloadJsonError> {
    let mut budget = Budget(MAX_ITEMS);
    Ok(LogPayloadJson {
        record: log_record(decode(record)?, &mut budget)?,
        resource: resource
            .map(|bytes| resource_json(decode(bytes)?, &mut budget))
            .transpose()?,
        scope: scope
            .map(|bytes| scope_json(decode(bytes)?, &mut budget))
            .transpose()?,
    })
}

fn decode<T: Message + Default>(bytes: &[u8]) -> Result<T, LogPayloadJsonError> {
    T::decode(bytes).map_err(|_| LogPayloadJsonError::Malformed)
}

struct Budget(usize);
impl Budget {
    fn charge(&mut self, items: usize) -> Result<(), LogPayloadJsonError> {
        self.0 = self
            .0
            .checked_sub(items)
            .ok_or(LogPayloadJsonError::StructureLimit)?;
        Ok(())
    }
}

fn log_record(record: LogRecord, budget: &mut Budget) -> Result<Value, LogPayloadJsonError> {
    let LogRecord {
        time_unix_nano,
        observed_time_unix_nano,
        severity_number,
        severity_text,
        body,
        attributes,
        dropped_attributes_count,
        flags,
        trace_id,
        span_id,
        event_name,
    } = record;
    let mut fields = object([
        ("timeUnixNano", time_unix_nano.to_string().into()),
        (
            "observedTimeUnixNano",
            observed_time_unix_nano.to_string().into(),
        ),
        ("severityNumber", severity_number.into()),
        ("severityText", severity_text.into()),
        ("attributes", attributes_json(attributes, budget, 0)?),
        ("droppedAttributesCount", dropped_attributes_count.into()),
        ("flags", flags.into()),
        ("traceId", hex(&trace_id).into()),
        ("spanId", hex(&span_id).into()),
        ("eventName", event_name.into()),
    ]);
    if let Some(body) = body {
        fields.insert("body".into(), any_value_json(body, budget, 0)?);
    }
    Ok(Value::Object(fields))
}

fn resource_json(resource: Resource, budget: &mut Budget) -> Result<Value, LogPayloadJsonError> {
    let Resource {
        attributes,
        dropped_attributes_count,
        entity_refs,
    } = resource;
    budget.charge(entity_refs.len())?;
    let entity_refs = entity_refs
        .into_iter()
        .map(|entity| entity_json(entity, budget))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Value::Object(object([
        ("attributes", attributes_json(attributes, budget, 0)?),
        ("droppedAttributesCount", dropped_attributes_count.into()),
        ("entityRefs", Value::Array(entity_refs)),
    ])))
}

fn entity_json(entity: EntityRef, budget: &mut Budget) -> Result<Value, LogPayloadJsonError> {
    let EntityRef {
        schema_url,
        r#type,
        id_keys,
        description_keys,
    } = entity;
    budget.charge(id_keys.len() + description_keys.len())?;
    Ok(Value::Object(object([
        ("schemaUrl", schema_url.into()),
        ("type", r#type.into()),
        ("idKeys", id_keys.into()),
        ("descriptionKeys", description_keys.into()),
    ])))
}

fn scope_json(
    scope: InstrumentationScope,
    budget: &mut Budget,
) -> Result<Value, LogPayloadJsonError> {
    let InstrumentationScope {
        name,
        version,
        attributes,
        dropped_attributes_count,
    } = scope;
    Ok(Value::Object(object([
        ("name", name.into()),
        ("version", version.into()),
        ("attributes", attributes_json(attributes, budget, 0)?),
        ("droppedAttributesCount", dropped_attributes_count.into()),
    ])))
}

fn attributes_json(
    attributes: Vec<KeyValue>,
    budget: &mut Budget,
    depth: usize,
) -> Result<Value, LogPayloadJsonError> {
    budget.charge(attributes.len())?;
    let values = attributes
        .into_iter()
        .map(
            |KeyValue {
                 key,
                 value,
                 key_strindex,
             }| {
                let mut fields = object([("key", key.into())]);
                if let Some(value) = value {
                    fields.insert("value".into(), any_value_json(value, budget, depth)?);
                }
                if key_strindex != 0 {
                    fields.insert("keyStrindex".into(), key_strindex.into());
                }
                Ok(Value::Object(fields))
            },
        )
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Value::Array(values))
}

fn any_value_json(
    value: AnyValue,
    budget: &mut Budget,
    depth: usize,
) -> Result<Value, LogPayloadJsonError> {
    use any_value::Value::*;
    if depth > MAX_VALUE_DEPTH {
        return Err(LogPayloadJsonError::StructureLimit);
    }
    let pair = match value.value {
        None => return Ok(Value::Object(Map::new())),
        Some(StringValue(value)) => ("stringValue", value.into()),
        Some(BoolValue(value)) => ("boolValue", value.into()),
        Some(IntValue(value)) => ("intValue", value.to_string().into()),
        Some(DoubleValue(value)) if value.is_nan() => ("doubleValue", "NaN".into()),
        Some(DoubleValue(f64::INFINITY)) => ("doubleValue", "Infinity".into()),
        Some(DoubleValue(f64::NEG_INFINITY)) => ("doubleValue", "-Infinity".into()),
        Some(DoubleValue(value)) => ("doubleValue", value.into()),
        Some(BytesValue(value)) => ("bytesValue", STANDARD.encode(value).into()),
        Some(ArrayValue(array)) => {
            budget.charge(array.values.len())?;
            let values = array
                .values
                .into_iter()
                .map(|value| any_value_json(value, budget, depth + 1))
                .collect::<Result<Vec<_>, _>>()?;
            (
                "arrayValue",
                Value::Object(object([("values", Value::Array(values))])),
            )
        }
        Some(KvlistValue(list)) => (
            "kvlistValue",
            Value::Object(object([(
                "values",
                attributes_json(list.values, budget, depth + 1)?,
            )])),
        ),
        Some(StringValueStrindex(value)) => ("stringValueStrindex", value.into()),
    };
    Ok(Value::Object(object([pair])))
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> Map<String, Value> {
    fields
        .into_iter()
        .map(|(key, value)| (key.into(), value))
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(char::from(DIGITS[usize::from(byte >> 4)]));
        output.push(char::from(DIGITS[usize::from(byte & 0xf)]));
    }
    output
}

#[cfg(test)]
mod tests;
