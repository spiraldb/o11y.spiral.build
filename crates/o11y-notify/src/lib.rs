//! Pure Alertmanager v2 preparation; no network, destination, credentials or delivery authority.
//!
//! The [official v2 contract](https://github.com/prometheus/alertmanager/blob/v0.28.1/api/v2/openapi.yaml)
//! defines an array of alerts with labels, annotations and RFC3339 `startsAt`/`endsAt`.
//! Following Prometheus v0.316.0 `rules.SendAlerts` (`rules/manager.go`), `startsAt` is the
//! firing timestamp, not the start of pending. Firing snapshots expire 180 seconds after the
//! caller's clock; resolved snapshots are eligible through 300 seconds after resolution.
//! Timestamps use nonnegative Unix milliseconds through year 9999; sub-millisecond values
//! and leap-second representations are outside this component's supported time domain.
//! Callers must refresh independently of long rule intervals, recheck current installation
//! and destination authority, and own persistence/retries. Preparation is not delivery.
//!
//! Every original label is preserved. Conflicting `alertname`/`spiral_alert_id` labels move
//! to the first unused `exported_` prefix chain. `spiral_label_renames` records that reversible
//! mapping as JSON. Only the rule name and a versioned episode identity are injected as labels;
//! no severity, generator URL, credentials or caller configuration are inferred.
mod encoding;

use std::collections::BTreeMap;

use chrono::{DateTime, SecondsFormat, Utc};
use o11y_rules::{
    AlertCondition, AlertInstance, EvaluationState, MAX_INSTANCES, RuleDefinition, RuleError,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use encoding::encode_batch;

pub const MAX_BATCH_ALERTS: usize = 1000;
pub const MAX_BATCH_BYTES: usize = 1024 * 1024;
/// Conservative serialized preparation ceiling: the domain's 2 MiB state plus at most
/// 8 KiB per instance for injected labels/annotations, exported-name growth and timestamps.
/// The 8 KiB allowance includes a maximally escaped 256-byte rule name and both bounded
/// rename chains. Transport batches have their separate, smaller byte limit.
pub const MAX_PREPARED_BYTES: usize = 2 * 1024 * 1024 + MAX_INSTANCES * 8192;
pub const FIRING_REFRESH_MILLIS: i64 = 180_000;
pub const RESOLVED_RESEND_MILLIS: i64 = 300_000;
const MAX_TIME_MILLIS: i64 = 253_402_300_799_999;
const IDENTITY_DOMAIN: &[u8] = b"o11y/alertmanager-episode/v1";

/// The supported third-party v2 alert shape. No app-owned HTTP DTO or destination is defined.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AlertmanagerAlert {
    pub labels: BTreeMap<String, String>,
    pub annotations: BTreeMap<String, String>,
    pub starts_at: String,
    pub ends_at: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NotifyError {
    #[error("invalid alert notification input")]
    Invalid,
    #[error("alert notification exceeds budget")]
    BudgetExceeded,
}
fn domain_error(error: RuleError) -> NotifyError {
    match error {
        RuleError::BudgetExceeded => NotifyError::BudgetExceeded,
        RuleError::Invalid | RuleError::StaleEvaluation => NotifyError::Invalid,
    }
}
fn timestamp(time: i64) -> Result<DateTime<Utc>, NotifyError> {
    if !(0..=MAX_TIME_MILLIS).contains(&time) {
        return Err(NotifyError::Invalid);
    }
    DateTime::from_timestamp_millis(time).ok_or(NotifyError::Invalid)
}
fn format_time(time: i64) -> Result<String, NotifyError> {
    Ok(timestamp(time)?.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// Stable SHA-256 episode identity, 64 lowercase hexadecimal characters. V1 hashes the
/// length-prefixed domain tag, rule UUID bytes, big-endian revision, sink UUID bytes,
/// big-endian signed active-since milliseconds, label count and sorted complete original
/// label name/value bytes. Every field has a big-endian u64 byte-length prefix. Values,
/// current time, condition and transport-renamed labels are deliberately not identity fields.
/// Different definition revisions or episodes cannot share the old episode's protocol labels.
pub fn alert_identity(
    def: &RuleDefinition,
    instance: &AlertInstance,
) -> Result<String, NotifyError> {
    def.validate().map_err(domain_error)?;
    instance.validate().map_err(domain_error)?;
    for time in [
        Some(instance.active_since_ms),
        Some(instance.last_seen_ms),
        instance.firing_since_ms,
        instance.resolved_at_ms,
    ]
    .into_iter()
    .flatten()
    {
        timestamp(time)?;
    }
    Ok(identity(def, instance))
}
fn identity(def: &RuleDefinition, instance: &AlertInstance) -> String {
    fn frame(hash: &mut Sha256, bytes: &[u8]) {
        // All framed fields are bounded domain strings, UUIDs or fixed-width integers.
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
    }
    let mut hash = Sha256::new();
    frame(&mut hash, IDENTITY_DOMAIN);
    frame(&mut hash, def.id.as_bytes());
    frame(&mut hash, &def.revision.to_be_bytes());
    frame(&mut hash, def.sink_id.as_bytes());
    frame(&mut hash, &instance.active_since_ms.to_be_bytes());
    frame(&mut hash, &(instance.labels.len() as u64).to_be_bytes());
    for (name, value) in &instance.labels {
        frame(&mut hash, name.as_bytes());
        frame(&mut hash, value.as_bytes());
    }
    format!("{:x}", hash.finalize())
}

/// Prepare every eligible firing or recently resolved snapshot, or return an error without
/// a partial result. This complete preparation may need multiple transport batches; each
/// individual alert must fit one batch. Error health retains firing conditions; pending and never-fired
/// resolved instances emit nothing. Disabled definitions remain valid for explicit withdrawals;
/// selecting the correct historical definition and deciding notification policy belong to callers.
pub fn alerts_for_state(
    def: &RuleDefinition,
    state: &EvaluationState,
    now_ms: i64,
) -> Result<Vec<AlertmanagerAlert>, NotifyError> {
    def.validate().map_err(domain_error)?;
    state.validate().map_err(domain_error)?;
    timestamp(now_ms)?;
    if state
        .completed_at_ms
        .is_some_and(|completed| now_ms < completed)
    {
        return Err(NotifyError::Invalid);
    }
    let mut alerts = Vec::new();
    let mut prepared_bytes = 2usize; // Account for a JSON array, without allocating that encoding.
    for instance in &state.instances {
        let ends_at = match instance.condition {
            AlertCondition::Pending => continue,
            AlertCondition::Firing => now_ms
                .checked_add(FIRING_REFRESH_MILLIS)
                .ok_or(NotifyError::Invalid)?,
            AlertCondition::Resolved => {
                if instance.firing_since_ms.is_none() {
                    continue;
                }
                let resolved = instance.resolved_at_ms.ok_or(NotifyError::Invalid)?;
                let cutoff = resolved
                    .checked_add(RESOLVED_RESEND_MILLIS)
                    .ok_or(NotifyError::Invalid)?;
                if now_ms > cutoff {
                    continue;
                }
                resolved
            }
        };
        let alert = prepare_alert(def, instance, ends_at)?;
        encoding::validate_alert(&alert)?;
        let alert_bytes = encoding::encoded_len(&alert)?;
        if alert_bytes
            .checked_add(2)
            .is_none_or(|size| size > MAX_BATCH_BYTES)
        {
            return Err(NotifyError::BudgetExceeded);
        }
        let cost = alert_bytes
            .checked_add(usize::from(!alerts.is_empty()))
            .ok_or(NotifyError::BudgetExceeded)?;
        prepared_bytes = prepared_bytes
            .checked_add(cost)
            .filter(|size| *size <= MAX_PREPARED_BYTES)
            .ok_or(NotifyError::BudgetExceeded)?;
        alerts.push(alert);
    }
    Ok(alerts)
}
fn prepare_alert(
    def: &RuleDefinition,
    instance: &AlertInstance,
    ends_at: i64,
) -> Result<AlertmanagerAlert, NotifyError> {
    let starts_at = format_time(instance.firing_since_ms.ok_or(NotifyError::Invalid)?)?;
    let ends_at = format_time(ends_at)?;
    let mut labels = instance.labels.clone();
    let mut renames = BTreeMap::new();
    for reserved in ["alertname", "spiral_alert_id"] {
        if let Some(value) = labels.remove(reserved) {
            let mut exported = format!("exported_{reserved}");
            while labels.contains_key(&exported) {
                exported = format!("exported_{exported}");
            }
            labels.insert(exported.clone(), value);
            renames.insert(reserved, exported);
        }
    }
    labels.insert("alertname".into(), def.spec.name.clone());
    labels.insert("spiral_alert_id".into(), identity(def, instance));
    let mut annotations = BTreeMap::from([
        ("spiral_rule_id".into(), def.id.to_string()),
        ("spiral_rule_revision".into(), def.revision.to_string()),
        ("spiral_sink_id".into(), def.sink_id.to_string()),
        ("value".into(), instance.value.clone()),
    ]);
    if !renames.is_empty() {
        annotations.insert(
            "spiral_label_renames".into(),
            serde_json::to_string(&renames).map_err(|_| NotifyError::Invalid)?,
        );
    }
    Ok(AlertmanagerAlert {
        labels,
        annotations,
        starts_at,
        ends_at,
    })
}

#[cfg(test)]
mod tests;
