use std::{
    collections::BTreeMap,
    io::{self, Write},
};

use chrono::{DateTime, Datelike};
use serde::Serialize;

use crate::{AlertmanagerAlert, MAX_BATCH_ALERTS, MAX_BATCH_BYTES, MAX_TIME_MILLIS, NotifyError};

fn map_bounds(
    map: &BTreeMap<String, String>,
    count: usize,
    key_bytes: usize,
    total_bytes: usize,
) -> Result<(), NotifyError> {
    if map.len() > count {
        return Err(NotifyError::BudgetExceeded);
    }
    let mut bytes = 0usize;
    for (name, value) in map {
        if name.is_empty() {
            return Err(NotifyError::Invalid);
        }
        if name.len() > key_bytes || value.len() > 4096 {
            return Err(NotifyError::BudgetExceeded);
        }
        bytes = bytes
            .checked_add(name.len())
            .and_then(|size| size.checked_add(value.len()))
            .filter(|size| *size <= total_bytes)
            .ok_or(NotifyError::BudgetExceeded)?;
    }
    Ok(())
}
fn time_value(value: &str) -> Result<i64, NotifyError> {
    if value.len() > 64 {
        return Err(NotifyError::Invalid);
    }
    let time = DateTime::parse_from_rfc3339(value).map_err(|_| NotifyError::Invalid)?;
    if !(1970..=9999).contains(&time.year())
        || !(0..=MAX_TIME_MILLIS).contains(&time.timestamp_millis())
        || time.timestamp_subsec_nanos() >= 1_000_000_000
        || time.timestamp_subsec_nanos() % 1_000_000 != 0
    {
        return Err(NotifyError::Invalid);
    }
    Ok(time.timestamp_millis())
}
pub(crate) fn validate_alert(alert: &AlertmanagerAlert) -> Result<(), NotifyError> {
    if alert.labels.is_empty() {
        return Err(NotifyError::Invalid);
    }
    // Original domain labels allow 256 names <=1024 bytes and 64 KiB total. Injection can add two
    // labels; an occupied exported_ chain can extend a moved name slightly beyond 1024 bytes.
    map_bounds(&alert.labels, 258, 2048, 128 * 1024)?;
    map_bounds(&alert.annotations, 5, 1024, 16 * 1024)?;
    if time_value(&alert.starts_at)? > time_value(&alert.ends_at)? {
        return Err(NotifyError::Invalid);
    }
    Ok(())
}
struct BoundedWriter {
    bytes: usize,
    output: Option<Vec<u8>>,
    exceeded: bool,
}
impl Write for BoundedWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let Some(size) = self
            .bytes
            .checked_add(bytes.len())
            .filter(|size| *size <= MAX_BATCH_BYTES)
        else {
            self.exceeded = true;
            return Err(io::Error::other("alert batch exceeds limit"));
        };
        if let Some(output) = &mut self.output {
            output.extend_from_slice(bytes);
        }
        self.bytes = size;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn serialize<T: Serialize + ?Sized>(
    value: &T,
    writer: &mut BoundedWriter,
) -> Result<(), NotifyError> {
    serde_json::to_writer(&mut *writer, value).map_err(|_| {
        if writer.exceeded {
            NotifyError::BudgetExceeded
        } else {
            NotifyError::Invalid
        }
    })
}
pub(crate) fn encoded_len<T: Serialize + ?Sized>(value: &T) -> Result<usize, NotifyError> {
    let mut writer = BoundedWriter {
        bytes: 0,
        output: None,
        exceeded: false,
    };
    serialize(value, &mut writer)?;
    Ok(writer.bytes)
}
/// Encode a structural, bounded Alertmanager v2 batch, including actual JSON escaping.
/// This does not validate authorization, route labels or grant destination/sending authority.
/// A counting pass precedes one exactly sized output buffer; no partial buffer escapes on error.
pub fn encode_batch(alerts: &[AlertmanagerAlert]) -> Result<Vec<u8>, NotifyError> {
    if alerts.len() > MAX_BATCH_ALERTS {
        return Err(NotifyError::BudgetExceeded);
    }
    for alert in alerts {
        validate_alert(alert)?;
    }
    let bytes = encoded_len(alerts)?;
    let mut writer = BoundedWriter {
        bytes: 0,
        output: Some(Vec::with_capacity(bytes)),
        exceeded: false,
    };
    serialize(alerts, &mut writer)?;
    writer.output.ok_or(NotifyError::Invalid)
}
