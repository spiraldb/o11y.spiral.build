//! Wire forms of OTLP attribute columns and filters for log search and summary.
use base64::{Engine, engine::general_purpose::STANDARD};
use o11y_api::objects::{
    LogAttributeFilter, LogAttributeGap, LogAttributeLiteral, LogAttributeRef, LogAttributeSource,
    LogAttributeValue,
};
use o11y_storage::{
    AttributeFilter, AttributeLiteral, AttributeRef, AttributeSource, AttributeValue,
};

use super::{ControlResult, invalid};

fn reference(value: LogAttributeRef) -> ControlResult<AttributeRef> {
    let source = match value.source {
        LogAttributeSource::Record => AttributeSource::Record,
        LogAttributeSource::Resource => AttributeSource::Resource,
        LogAttributeSource::Unknown(_) => return Err(invalid()),
    };
    Ok(AttributeRef {
        source,
        key: value.key,
    })
}

pub(super) fn columns(values: Option<Vec<LogAttributeRef>>) -> ControlResult<Vec<AttributeRef>> {
    values
        .unwrap_or_default()
        .into_iter()
        .map(reference)
        .collect()
}

pub(super) fn filters(
    values: Option<Vec<LogAttributeFilter>>,
) -> ControlResult<Vec<AttributeFilter>> {
    values
        .unwrap_or_default()
        .into_iter()
        .map(|filter| {
            let value = match filter.value {
                LogAttributeLiteral::String(value) => AttributeLiteral::String(value),
                LogAttributeLiteral::Int(value) => AttributeLiteral::Int(value.into()),
                LogAttributeLiteral::Bool(value) => AttributeLiteral::Bool(value),
                LogAttributeLiteral::Unknown { .. } => return Err(invalid()),
            };
            Ok(AttributeFilter {
                attribute: reference(filter.attribute)?,
                value,
            })
        })
        .collect()
}

/// OTLP JSON spells non-finite doubles as strings; keep that spelling for every double.
fn double(value: f64) -> String {
    if value.is_nan() {
        "NaN".into()
    } else if value == f64::INFINITY {
        "Infinity".into()
    } else if value == f64::NEG_INFINITY {
        "-Infinity".into()
    } else {
        value.to_string()
    }
}

pub(super) fn value(value: AttributeValue) -> LogAttributeValue {
    match value {
        AttributeValue::Absent => LogAttributeValue::Gap(LogAttributeGap::Absent),
        AttributeValue::Other => LogAttributeValue::Gap(LogAttributeGap::NonScalar),
        AttributeValue::String(value) => LogAttributeValue::String(value),
        AttributeValue::Int(value) => LogAttributeValue::Int(value.into()),
        AttributeValue::Double(value) => LogAttributeValue::Double(double(value)),
        AttributeValue::Bool(value) => LogAttributeValue::Bool(value),
        AttributeValue::Bytes(value) => LogAttributeValue::Bytes(STANDARD.encode(value)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doubles_keep_otlp_json_spelling() {
        assert_eq!(double(1.5), "1.5");
        assert_eq!(double(-0.0), "-0");
        assert_eq!(double(f64::NAN), "NaN");
        assert_eq!(double(f64::NEG_INFINITY), "-Infinity");
    }

    #[test]
    fn unknown_wire_arms_are_rejected() {
        let unknown = LogAttributeRef {
            source: LogAttributeSource::Unknown("scope".into()),
            key: "k".into(),
        };
        assert!(columns(Some(vec![unknown])).is_err());
    }
}
