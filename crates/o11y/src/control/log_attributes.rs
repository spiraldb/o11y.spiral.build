//! Wire forms of OTLP attribute columns and filters for log search and summary.
use base64::{Engine, engine::general_purpose::STANDARD};
use o11y_api::objects::{
    LogAttributeFilter, LogAttributeGap, LogAttributeLiteral, LogAttributeOperator,
    LogAttributeRef, LogAttributeSource, LogAttributeValue,
};
use o11y_storage::{
    AttributeFilter, AttributeLiteral, AttributeOperator, AttributeRef, AttributeSource,
    AttributeValue,
};

use super::{ControlResult, invalid};

fn reference(value: LogAttributeRef) -> ControlResult<AttributeRef> {
    let source = match value.source {
        LogAttributeSource::Record => AttributeSource::Record,
        LogAttributeSource::Resource => AttributeSource::Resource,
        LogAttributeSource::Scope => AttributeSource::Scope,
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
                LogAttributeLiteral::Double(value) => AttributeLiteral::Double(finite(&value)?),
                LogAttributeLiteral::Bool(value) => AttributeLiteral::Bool(value),
                LogAttributeLiteral::Unknown { .. } => return Err(invalid()),
            };
            let operator = match filter.operator {
                LogAttributeOperator::Eq => AttributeOperator::Eq,
                LogAttributeOperator::Neq => AttributeOperator::Neq,
                LogAttributeOperator::Lt => AttributeOperator::Lt,
                LogAttributeOperator::Lte => AttributeOperator::Lte,
                LogAttributeOperator::Gt => AttributeOperator::Gt,
                LogAttributeOperator::Gte => AttributeOperator::Gte,
                LogAttributeOperator::Unknown(_) => return Err(invalid()),
            };
            Ok(AttributeFilter {
                attribute: reference(filter.attribute)?,
                operator,
                value,
            })
        })
        .collect()
}

/// A finite decimal double literal; NaN and infinities are rejected.
fn finite(text: &str) -> ControlResult<f64> {
    let valid = !text.is_empty()
        && text.len() <= 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || b"+-.eE".contains(&byte));
    match text.parse::<f64>() {
        Ok(value) if valid && value.is_finite() => Ok(value),
        _ => Err(invalid()),
    }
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
    fn double_literals_are_finite_decimals() {
        assert_eq!(finite("1.5").unwrap(), 1.5);
        assert_eq!(finite("-2e3").unwrap(), -2000.0);
        for text in ["", "NaN", "inf", "Infinity", "1e999", "0x10", " 1"] {
            assert!(finite(text).is_err(), "{text}");
        }
    }

    #[test]
    fn unknown_wire_arms_are_rejected() {
        let unknown = LogAttributeRef {
            source: LogAttributeSource::Unknown("span".into()),
            key: "k".into(),
        };
        assert!(columns(Some(vec![unknown])).is_err());
    }
}
