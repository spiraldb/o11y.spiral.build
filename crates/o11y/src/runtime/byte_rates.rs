//! Operator-only input effort policy; these byte counts are not usage or billing records.
use std::ffi::OsString;

use o11y_admission::{ByteRate, ByteRateLimits};
use o11y_ingest::IntakeLimits;
use serde::Deserialize;

use super::RuntimeError;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RateSetting {
    bytes_per_second: u64,
    burst_bytes: u64,
}
impl From<RateSetting> for ByteRate {
    fn from(value: RateSetting) -> Self {
        Self {
            bytes_per_second: value.bytes_per_second,
            burst_bytes: value.burst_bytes,
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct InputRates {
    global: RateSetting,
    per_installation: RateSetting,
    // Require an explicit policy; omitting a field must not silently disable a scope cap.
    #[serde(deserialize_with = "Option::deserialize")]
    per_sink: Option<RateSetting>,
}

pub(super) fn intake_limits(value: Option<&OsString>) -> Result<IntakeLimits, RuntimeError> {
    let limits = IntakeLimits::default();
    let Some(value) = value else {
        return Ok(limits);
    };
    let text = value
        .to_str()
        .filter(|value| value.len() <= 8192)
        .ok_or(RuntimeError::Configuration)?;
    let rates: InputRates = serde_json::from_str(text).map_err(|_| RuntimeError::Configuration)?;
    limits
        .with_byte_rate_limits(ByteRateLimits {
            global: rates.global.into(),
            per_installation: rates.per_installation.into(),
            per_sink: rates.per_sink.map(Into::into),
            max_installations: 1024,
            max_sinks: 4096,
        })
        .map_err(|_| RuntimeError::Configuration)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn policy() -> Value {
        let rate = |rate| json!({"bytesPerSecond": rate, "burstBytes": 1048581});
        json!({"global": rate(3), "perInstallation": rate(2), "perSink": rate(1)})
    }
    fn parse(value: &Value) -> Result<IntakeLimits, RuntimeError> {
        intake_limits(Some(&OsString::from(value.to_string())))
    }
    #[test]
    fn defaults_and_explicit_ordered_scope_policies_are_accepted() {
        assert!(intake_limits(None).is_ok());
        assert!(parse(&policy()).is_ok());
        let mut value = policy();
        value["perSink"] = Value::Null;
        assert!(parse(&value).is_ok());
    }
    #[test]
    fn invalid_or_ambiguous_operator_settings_fail_closed() {
        for text in ["", "{}", "null", "[]", "false", "{\"unknown\": true}"] {
            assert!(matches!(
                intake_limits(Some(&OsString::from(text))),
                Err(RuntimeError::Configuration)
            ));
        }
        assert!(intake_limits(Some(&OsString::from(" ".repeat(8193)))).is_err());
        let mut value = policy();
        value.as_object_mut().unwrap().remove("perSink");
        assert!(parse(&value).is_err());
        for (key, invalid) in [
            ("bytesPerSecond", json!(0)),
            ("bytesPerSecond", json!(-1)),
            ("bytesPerSecond", json!(1.5)),
            ("burstBytes", json!(1048580)),
            ("extra", json!(1)),
        ] {
            let mut value = policy();
            value["perSink"][key] = invalid;
            assert!(parse(&value).is_err());
        }
        let mut value = policy();
        value["perInstallation"]["bytesPerSecond"] = json!(4);
        assert!(parse(&value).is_err());
    }
}
