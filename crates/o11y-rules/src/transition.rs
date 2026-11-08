use std::collections::{BTreeMap, BTreeSet};

use crate::validation::{
    MAX_STATE_BYTES, SUCCESS_STATE_BYTES, encoded_size, validate_annotations, validate_labels,
    validate_source, validate_state, validate_value,
};
use crate::{
    AlertCondition, AlertInstance, EvaluationHealth, EvaluationInput, EvaluationOutcome,
    EvaluationState, MAX_INSTANCES, RuleDefinition, RuleError, SuccessEvaluation,
};

/// Finalize one logical evaluation slot. Repeating the finalized slot returns its state
/// unchanged, even if another attempt produced a different outcome; earlier slots are stale.
/// Definitions must be enabled. Callers reset state on definition edits and enforce current
/// authority, ownership, leases and source identity outside this pure transition function.
/// Successful vector presence drives alerts, including zero, negative zero, NaN and infinities.
/// Errors preserve episodes/source/annotations; successful absence resolves them. Resolved
/// history is retained newest-first within count/serialized-byte bounds, never at active expense.
pub fn apply_evaluation(
    def: &RuleDefinition,
    previous: &EvaluationState,
    input: EvaluationInput,
) -> Result<EvaluationState, RuleError> {
    def.validate()?;
    validate_state(previous)?;
    if !def.spec.is_enabled
        || input.evaluation_time_ms < 0
        || input.completed_at_ms < input.evaluation_time_ms
    {
        return Err(RuleError::Invalid);
    }
    if let Some(finalized) = previous.evaluation_time_ms {
        if input.evaluation_time_ms < finalized {
            return Err(RuleError::StaleEvaluation);
        }
        if input.evaluation_time_ms == finalized {
            return Ok(previous.clone());
        }
    }
    let missed = previous
        .missed_evaluations
        .checked_add(input.missed_slots)
        .ok_or(RuleError::BudgetExceeded)?;
    let mut next = EvaluationState {
        evaluation_time_ms: Some(input.evaluation_time_ms),
        completed_at_ms: Some(input.completed_at_ms),
        missed_evaluations: missed,
        ..EvaluationState::default()
    };
    match input.outcome {
        EvaluationOutcome::Failure(failure) => {
            next.health = EvaluationHealth::Error;
            next.error = Some(failure);
            next.last_success_time_ms = previous.last_success_time_ms;
            next.source = previous.source.clone();
            next.warnings = previous.warnings.clone();
            next.infos = previous.infos.clone();
            next.instances = previous.instances.clone();
            encoded_size(&next, MAX_STATE_BYTES)?;
        }
        EvaluationOutcome::Success(success) => {
            successful_state(def, previous, &mut next, success, input.evaluation_time_ms)?;
        }
    }
    Ok(next)
}
fn successful_state(
    def: &RuleDefinition,
    previous: &EvaluationState,
    next: &mut EvaluationState,
    success: SuccessEvaluation,
    time: i64,
) -> Result<(), RuleError> {
    if success.samples.len() > MAX_INSTANCES {
        return Err(RuleError::BudgetExceeded);
    }
    validate_source(&success.source)?;
    validate_annotations(&success.warnings, &success.infos)?;
    let mut seen = BTreeSet::new();
    for sample in &success.samples {
        validate_labels(&sample.labels)?;
        validate_value(&sample.value)?;
        if !seen.insert(&sample.labels) {
            return Err(RuleError::Invalid);
        }
    }
    // Bound the incoming known representation before copying any prior episode history.
    encoded_size(&success, SUCCESS_STATE_BYTES)?;
    let mut old: BTreeMap<_, _> = previous
        .instances
        .iter()
        .map(|instance| (&instance.labels, instance))
        .collect();
    let mut active = Vec::with_capacity(success.samples.len());
    for sample in success.samples {
        let existing = old.remove(&sample.labels);
        let mut instance =
            match existing.filter(|instance| instance.condition != AlertCondition::Resolved) {
                Some(instance) => instance.clone(),
                None => AlertInstance {
                    labels: sample.labels,
                    condition: AlertCondition::Pending,
                    active_since_ms: time,
                    firing_since_ms: None,
                    resolved_at_ms: None,
                    last_seen_ms: time,
                    value: sample.value.clone(),
                },
            };
        instance.last_seen_ms = time;
        instance.value = sample.value;
        if instance.condition == AlertCondition::Pending
            && i128::from(time) - i128::from(instance.active_since_ms)
                >= i128::from(def.spec.for_seconds) * 1000
        {
            instance.condition = AlertCondition::Firing;
            instance.firing_since_ms = Some(time);
        }
        active.push(instance);
    }
    let mut resolved: Vec<_> = old
        .into_values()
        .map(|instance| {
            let mut instance = instance.clone();
            if instance.condition != AlertCondition::Resolved {
                instance.condition = AlertCondition::Resolved;
                instance.resolved_at_ms = Some(time);
            }
            instance
        })
        .collect();
    resolved.sort_by(|a, b| {
        b.resolved_at_ms
            .cmp(&a.resolved_at_ms)
            .then_with(|| a.labels.cmp(&b.labels))
    });
    next.health = EvaluationHealth::Ok;
    next.source = Some(success.source);
    next.last_success_time_ms = Some(time);
    next.warnings = success.warnings;
    next.infos = success.infos;
    next.instances = active;
    // Active state is all-or-nothing. Only historical resolved episodes can be discarded.
    let mut bytes = encoded_size(next, SUCCESS_STATE_BYTES)?;
    for instance in resolved {
        if next.instances.len() == MAX_INSTANCES {
            break;
        }
        let additional = encoded_size(&instance, SUCCESS_STATE_BYTES)?
            .checked_add(usize::from(!next.instances.is_empty()))
            .ok_or(RuleError::BudgetExceeded)?;
        let Some(total) = bytes
            .checked_add(additional)
            .filter(|size| *size <= SUCCESS_STATE_BYTES)
        else {
            break;
        };
        bytes = total;
        next.instances.push(instance);
    }
    next.instances.sort_by(|a, b| a.labels.cmp(&b.labels));
    Ok(())
}
