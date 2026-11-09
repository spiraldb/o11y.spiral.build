use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    io::{self, Write},
};

use serde::{
    Deserializer, Serialize,
    de::{Error as _, MapAccess, Visitor},
};

use crate::{
    AlertCondition, AlertInstance, EvaluationHealth, EvaluationState, MAX_INSTANCES, RuleError,
    RuleSpec, SourceProvenance,
};

pub(crate) const MAX_STATE_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const SUCCESS_STATE_BYTES: usize = MAX_STATE_BYTES - 4096;

pub(crate) fn valid_revision(revision: u64) -> bool {
    (1..=i64::MAX as u64).contains(&revision)
}
fn text(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.contains('\0')
}
pub(crate) fn validate_spec(spec: &RuleSpec) -> Result<(), RuleError> {
    if !text(&spec.name, 256)
        || spec.name.trim().is_empty()
        || !text(&spec.metric_name, 1024)
        || !text(&spec.query, 16 * 1024)
        || spec.service_name.as_ref().is_some_and(|v| !text(v, 1024))
        || !(15..=3600).contains(&spec.interval_seconds)
        || spec.for_seconds > 604800
    {
        return Err(RuleError::Invalid);
    }
    Ok(())
}
pub(crate) fn validate_source(source: &SourceProvenance) -> Result<(), RuleError> {
    if !valid_revision(source.sink_revision)
        || source.table_id.is_nil()
        || source.version_id.is_nil()
        || source.protocol_version == 0
        || !text(&source.engine, 256)
        || !text(&source.mapping, 256)
    {
        return Err(RuleError::Invalid);
    }
    Ok(())
}
pub(crate) fn validate_labels(labels: &BTreeMap<String, String>) -> Result<(), RuleError> {
    if labels.len() > 256 {
        return Err(RuleError::BudgetExceeded);
    }
    let mut bytes = 0usize;
    for (name, value) in labels {
        if name.is_empty() {
            return Err(RuleError::Invalid);
        }
        if name.len() > 1024 || value.len() > 4096 {
            return Err(RuleError::BudgetExceeded);
        }
        bytes = bytes
            .checked_add(name.len())
            .and_then(|n| n.checked_add(value.len()))
            .ok_or(RuleError::BudgetExceeded)?;
        if bytes > 64 * 1024 {
            return Err(RuleError::BudgetExceeded);
        }
    }
    Ok(())
}
pub(crate) fn validate_value(value: &str) -> Result<(), RuleError> {
    if value.len() > 128 {
        return Err(RuleError::BudgetExceeded);
    }
    if !(matches!(value, "NaN" | "+Inf" | "-Inf") || value.parse::<f64>().is_ok_and(f64::is_finite))
    {
        return Err(RuleError::Invalid);
    }
    Ok(())
}
pub(crate) fn validate_annotations(warnings: &[String], infos: &[String]) -> Result<(), RuleError> {
    if warnings.len() > 128
        || infos.len() > 128
        || warnings.iter().chain(infos).any(|s| s.len() > 4096)
        || warnings.iter().chain(infos).map(String::len).sum::<usize>() > 64 * 1024
    {
        return Err(RuleError::BudgetExceeded);
    }
    Ok(())
}
pub(crate) fn validate_instance(instance: &AlertInstance) -> Result<(), RuleError> {
    validate_labels(&instance.labels)?;
    validate_value(&instance.value)?;
    if instance.active_since_ms < 0
        || instance.active_since_ms > instance.last_seen_ms
        || instance
            .firing_since_ms
            .is_some_and(|time| time < instance.active_since_ms || time > instance.last_seen_ms)
        || instance
            .resolved_at_ms
            .is_some_and(|time| time < instance.last_seen_ms)
        || match instance.condition {
            AlertCondition::Pending => {
                instance.firing_since_ms.is_some() || instance.resolved_at_ms.is_some()
            }
            AlertCondition::Firing => {
                instance.firing_since_ms.is_none() || instance.resolved_at_ms.is_some()
            }
            AlertCondition::Resolved => instance.resolved_at_ms.is_none(),
        }
    {
        return Err(RuleError::Invalid);
    }
    Ok(())
}
pub(crate) fn validate_state(state: &EvaluationState) -> Result<(), RuleError> {
    if state.instances.len() > MAX_INSTANCES {
        return Err(RuleError::BudgetExceeded);
    }
    validate_annotations(&state.warnings, &state.infos)?;
    if let Some(source) = &state.source {
        validate_source(source)?;
    }
    match state.health {
        EvaluationHealth::Never => {
            if *state != EvaluationState::default() {
                return Err(RuleError::Invalid);
            }
        }
        EvaluationHealth::Ok | EvaluationHealth::Error => {
            let time = state.evaluation_time_ms.ok_or(RuleError::Invalid)?;
            if time < 0
                || state
                    .completed_at_ms
                    .is_none_or(|completed| completed < time)
                || (state.health == EvaluationHealth::Ok
                    && (state.error.is_some() || state.last_success_time_ms != Some(time)))
                || (state.health == EvaluationHealth::Error && state.error.is_none())
                || state
                    .last_success_time_ms
                    .is_some_and(|success| success < 0 || success > time)
                || (state.source.is_some() != state.last_success_time_ms.is_some())
            {
                return Err(RuleError::Invalid);
            }
            if state.last_success_time_ms.is_none()
                && (!state.instances.is_empty()
                    || !state.warnings.is_empty()
                    || !state.infos.is_empty())
            {
                return Err(RuleError::Invalid);
            }
        }
    }
    let mut seen = BTreeSet::new();
    for instance in &state.instances {
        instance.validate()?;
        let last_success = state.last_success_time_ms.ok_or(RuleError::Invalid)?;
        if instance.last_seen_ms > last_success
            || instance
                .resolved_at_ms
                .is_some_and(|time| time > last_success)
        {
            return Err(RuleError::Invalid);
        }
        if !seen.insert(&instance.labels) {
            return Err(RuleError::Invalid);
        }
    }
    let limit = if state.health == EvaluationHealth::Ok {
        SUCCESS_STATE_BYTES
    } else {
        MAX_STATE_BYTES
    };
    encoded_size(state, limit)?;
    Ok(())
}

/// Count the actual escaped JSON representation without allocating an unbounded output buffer.
pub(crate) fn encoded_size<T: Serialize>(value: &T, limit: usize) -> Result<usize, RuleError> {
    struct Counter {
        bytes: usize,
        limit: usize,
        exceeded: bool,
    }
    impl Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            match self
                .bytes
                .checked_add(bytes.len())
                .filter(|n| *n <= self.limit)
            {
                Some(size) => {
                    self.bytes = size;
                    Ok(bytes.len())
                }
                None => {
                    self.exceeded = true;
                    Err(io::Error::other("encoded alert state exceeds budget"))
                }
            }
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter {
        bytes: 0,
        limit,
        exceeded: false,
    };
    serde_json::to_writer(&mut counter, value).map_err(|_| {
        if counter.exceeded {
            RuleError::BudgetExceeded
        } else {
            RuleError::Invalid
        }
    })?;
    Ok(counter.bytes)
}

pub(crate) fn unique_labels<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    struct Labels;
    impl<'de> Visitor<'de> for Labels {
        type Value = BTreeMap<String, String>;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("unique alert labels")
        }
        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut labels = BTreeMap::new();
            while let Some((name, value)) = map.next_entry::<String, String>()? {
                if labels.insert(name, value).is_some() {
                    return Err(M::Error::custom("duplicate alert label"));
                }
            }
            Ok(labels)
        }
    }
    deserializer.deserialize_map(Labels)
}
