use std::collections::BTreeMap;

use serde_json::json;
use uuid::Uuid;

use crate::validation::{MAX_STATE_BYTES, SUCCESS_STATE_BYTES, encoded_size, validate_state};
use crate::*;

fn definition(for_seconds: u32) -> RuleDefinition {
    RuleDefinition {
        id: Uuid::from_u128(1),
        revision: 1,
        sink_id: Uuid::from_u128(2),
        spec: RuleSpec {
            name: "Temperature".into(),
            metric_name: "temperature".into(),
            service_name: Some(" 雪_checkout ".into()),
            query: "temperature > 10".into(),
            interval_seconds: 15,
            for_seconds,
            is_enabled: true,
        },
    }
}
fn source() -> SourceProvenance {
    SourceProvenance {
        sink_revision: 2,
        table_id: Uuid::from_u128(3),
        version_id: Uuid::from_u128(4),
        protocol_version: 1,
        engine: "prometheus-v0.316.0".into(),
        mapping: "otlp-underscore-suffix-v1".into(),
    }
}
fn sample(id: &str, value: &str) -> AlertSample {
    AlertSample {
        labels: BTreeMap::from([
            ("instance".into(), id.into()),
            ("地域".into(), " west_雪 ".into()),
        ]),
        value: value.into(),
    }
}
fn input(time: i64, samples: Vec<AlertSample>) -> EvaluationInput {
    EvaluationInput {
        evaluation_time_ms: time,
        completed_at_ms: time + 10,
        missed_slots: 0,
        outcome: EvaluationOutcome::Success(SuccessEvaluation {
            source: source(),
            samples,
            warnings: vec!["annotation".into()],
            infos: vec!["detail".into()],
        }),
    }
}
fn run(
    def: &RuleDefinition,
    state: &EvaluationState,
    time: i64,
    samples: Vec<AlertSample>,
) -> EvaluationState {
    let next = apply_evaluation(def, state, input(time, samples)).unwrap();
    validate_state(&next).unwrap();
    assert_eq!(
        encoded_size(&next, SUCCESS_STATE_BYTES).unwrap(),
        serde_json::to_vec(&next).unwrap().len()
    );
    next
}
#[test]
fn pending_fires_at_logical_boundary_and_vector_presence_keeps_zero_special_values() {
    let def = definition(30);
    let values = ["0", "-0", "NaN", "+Inf", "-Inf"];
    let samples: Vec<_> = values
        .iter()
        .enumerate()
        .map(|(i, value)| sample(&i.to_string(), value))
        .collect();
    let pending = run(&def, &EvaluationState::default(), 1000, samples.clone());
    assert!(
        pending
            .instances
            .iter()
            .all(|i| i.condition == AlertCondition::Pending
                && i.active_since_ms == 1000
                && i.firing_since_ms.is_none())
    );
    let waiting = run(&def, &pending, 30_999, samples.clone());
    assert!(
        waiting
            .instances
            .iter()
            .all(|i| i.condition == AlertCondition::Pending)
    );
    let firing = run(&def, &waiting, 31_000, samples);
    assert!(
        firing
            .instances
            .iter()
            .all(|i| i.condition == AlertCondition::Firing && i.firing_since_ms == Some(31_000))
    );
    assert_eq!(
        firing
            .instances
            .iter()
            .map(|i| i.value.as_str())
            .collect::<Vec<_>>(),
        values
    );
    assert_eq!(firing.health, EvaluationHealth::Ok);
}
#[test]
fn absence_resolves_and_reappearance_starts_a_new_episode() {
    let def = definition(0);
    let fired = run(
        &def,
        &EvaluationState::default(),
        0,
        vec![sample("a", "-0")],
    );
    assert_eq!(fired.instances[0].firing_since_ms, Some(0));
    let resolved = run(&def, &fired, 15_000, vec![]);
    assert_eq!(resolved.instances[0].condition, AlertCondition::Resolved);
    assert_eq!(resolved.instances[0].resolved_at_ms, Some(15_000));
    assert_eq!(resolved.instances[0].last_seen_ms, 0);
    let stable = run(&def, &resolved, 30_000, vec![]);
    assert_eq!(stable.instances, resolved.instances);
    let reappeared = run(&def, &stable, 45_000, vec![sample("a", "0")]);
    assert_eq!(reappeared.instances[0].condition, AlertCondition::Firing);
    assert_eq!(reappeared.instances[0].active_since_ms, 45_000);
    assert_eq!(reappeared.instances[0].firing_since_ms, Some(45_000));
    assert_eq!(reappeared.instances[0].resolved_at_ms, None);
}
#[test]
fn error_and_restart_preserve_episodes_source_values_and_pending_duration() {
    let def = definition(30);
    let initial = run(
        &def,
        &EvaluationState::default(),
        1000,
        vec![sample("a", "0")],
    );
    let failure = EvaluationInput {
        evaluation_time_ms: 16_000,
        completed_at_ms: 16_010,
        missed_slots: 3,
        outcome: EvaluationOutcome::Failure(EvaluationFailure::NotFound),
    };
    let failed = apply_evaluation(&def, &initial, failure).unwrap();
    assert_eq!(failed.health, EvaluationHealth::Error);
    assert_eq!(failed.error, Some(EvaluationFailure::NotFound));
    assert_eq!(failed.instances, initial.instances);
    assert_eq!(failed.source, initial.source);
    assert_eq!(failed.warnings, initial.warnings);
    assert_eq!(failed.infos, initial.infos);
    assert_eq!(failed.last_success_time_ms, Some(1000));
    assert_eq!(failed.missed_evaluations, 3);
    let restarted: EvaluationState =
        serde_json::from_slice(&serde_json::to_vec(&failed).unwrap()).unwrap();
    validate_state(&restarted).unwrap();
    assert_eq!(restarted, failed);
    let recovered = run(&def, &restarted, 31_000, vec![sample("a", "-0")]);
    assert_eq!(recovered.instances[0].condition, AlertCondition::Firing);
    assert_eq!(recovered.instances[0].active_since_ms, 1000);
    assert_eq!(recovered.error, None);
    assert_eq!(recovered.missed_evaluations, 3);
    for failure in [
        EvaluationFailure::Invalid,
        EvaluationFailure::Inactive,
        EvaluationFailure::Unsupported,
        EvaluationFailure::BudgetExceeded,
        EvaluationFailure::DeadlineExceeded,
        EvaluationFailure::Unavailable,
        EvaluationFailure::Corrupt,
    ] {
        let failed = apply_evaluation(
            &def,
            &recovered,
            EvaluationInput {
                evaluation_time_ms: 46_000,
                completed_at_ms: 46_001,
                missed_slots: 0,
                outcome: EvaluationOutcome::Failure(failure),
            },
        )
        .unwrap();
        assert_eq!(failed.instances, recovered.instances);
        assert_eq!(failed.source, recovered.source);
        validate_state(&failed).unwrap();
    }
}
#[test]
fn retries_are_noops_older_slots_are_stale_and_first_failure_has_no_success() {
    let def = definition(0);
    let state = run(
        &def,
        &EvaluationState::default(),
        15_000,
        vec![sample("a", "1")],
    );
    let mut duplicate = input(15_000, vec![sample("b", "2")]);
    duplicate.missed_slots = u64::MAX;
    assert_eq!(apply_evaluation(&def, &state, duplicate), Ok(state.clone()));
    assert_eq!(
        apply_evaluation(&def, &state, input(14_999, vec![])),
        Err(RuleError::StaleEvaluation)
    );
    let failed = apply_evaluation(
        &def,
        &EvaluationState::default(),
        EvaluationInput {
            evaluation_time_ms: 0,
            completed_at_ms: 0,
            missed_slots: 1,
            outcome: EvaluationOutcome::Failure(EvaluationFailure::Inactive),
        },
    )
    .unwrap();
    validate_state(&failed).unwrap();
    assert_eq!(failed.last_success_time_ms, None);
    assert_eq!(failed.source, None);
    assert!(failed.instances.is_empty());
    let mut saturated = state.clone();
    saturated.missed_evaluations = u64::MAX;
    let mut next = input(30_000, vec![]);
    next.missed_slots = 1;
    assert_eq!(
        apply_evaluation(&def, &saturated, next),
        Err(RuleError::BudgetExceeded)
    );
}
#[test]
fn active_capacity_is_atomic_and_only_old_resolved_instances_are_evicted() {
    let def = definition(0);
    let samples = |prefix: &str, count: usize| {
        (0..count)
            .map(|i| sample(&format!("{prefix}{i:04}"), "1"))
            .collect()
    };
    let a = run(&def, &EvaluationState::default(), 0, samples("a", 600));
    let a = run(&def, &a, 15_000, vec![]);
    let b = run(&def, &a, 30_000, samples("b", 400));
    let b = run(&def, &b, 45_000, vec![]);
    let c = run(&def, &b, 60_000, samples("c", 700));
    assert_eq!(c.instances.len(), MAX_INSTANCES);
    assert_eq!(
        c.instances
            .iter()
            .filter(|i| i.condition == AlertCondition::Firing)
            .count(),
        700
    );
    let historical: Vec<_> = c
        .instances
        .iter()
        .filter(|i| i.condition == AlertCondition::Resolved)
        .collect();
    assert_eq!(historical.len(), 300);
    assert!(
        historical
            .iter()
            .all(|i| i.labels["instance"].starts_with('b'))
    );
    assert_eq!(historical[0].labels["instance"], "b0000");
    assert_eq!(historical[299].labels["instance"], "b0299");
    let before = c.clone();
    assert_eq!(
        apply_evaluation(&def, &c, input(75_000, samples("d", 1001))),
        Err(RuleError::BudgetExceeded)
    );
    assert_eq!(c, before);
    assert_eq!(
        apply_evaluation(
            &def,
            &c,
            input(75_000, vec![sample("same", "1"), sample("same", "2")])
        ),
        Err(RuleError::Invalid)
    );
    // An unlabeled vector sample remains a valid distinct constant-vector instance.
    let constant = run(
        &def,
        &EvaluationState::default(),
        0,
        vec![AlertSample {
            labels: BTreeMap::new(),
            value: "0".into(),
        }],
    );
    assert_eq!(constant.instances.len(), 1);
}
#[test]
fn escaped_actual_state_bytes_bound_active_data_and_resolved_history_with_failure_reserve() {
    let def = definition(0);
    let large = |prefix: &str, count: usize| {
        (0..count)
            .map(|i| AlertSample {
                labels: BTreeMap::from([
                    ("instance".into(), format!("{prefix}{i:03}")),
                    ("payload".into(), "\0".repeat(4096)),
                ]),
                value: "0".into(),
            })
            .collect()
    };
    let state = run(&def, &EvaluationState::default(), 0, large("a", 80));
    assert!(serde_json::to_vec(&state).unwrap().len() < SUCCESS_STATE_BYTES);
    assert_eq!(
        apply_evaluation(&def, &state, input(15_000, large("b", 90))),
        Err(RuleError::BudgetExceeded)
    );
    let next = run(&def, &state, 15_000, large("b", 80));
    assert_eq!(
        next.instances
            .iter()
            .filter(|i| i.condition == AlertCondition::Firing)
            .count(),
        80
    );
    let retained = next
        .instances
        .iter()
        .filter(|i| i.condition == AlertCondition::Resolved)
        .count();
    assert!(retained > 0 && retained < 80);
    let failure = apply_evaluation(
        &def,
        &next,
        EvaluationInput {
            evaluation_time_ms: i64::MAX - 1,
            completed_at_ms: i64::MAX,
            missed_slots: u64::MAX,
            outcome: EvaluationOutcome::Failure(EvaluationFailure::DeadlineExceeded),
        },
    )
    .unwrap();
    assert_eq!(failure.instances, next.instances);
    assert!(serde_json::to_vec(&failure).unwrap().len() <= MAX_STATE_BYTES);
    validate_state(&failure).unwrap();
}
#[test]
fn invalid_definitions_samples_sources_and_state_fail_closed() {
    for for_seconds in [0, 604800] {
        definition(for_seconds).validate().unwrap();
    }
    let mut invalid = definition(0);
    invalid.id = Uuid::nil();
    assert_eq!(invalid.validate(), Err(RuleError::Invalid));
    for revision in [0, i64::MAX as u64 + 1, u64::MAX] {
        let mut def = definition(0);
        def.revision = revision;
        assert_eq!(def.validate(), Err(RuleError::Invalid));
    }
    for name in [
        String::new(),
        " \t\n".into(),
        "a".repeat(257),
        "name\0".into(),
    ] {
        let mut def = definition(0);
        def.spec.name = name;
        assert_eq!(def.validate(), Err(RuleError::Invalid));
    }
    for interval in [0, 14, 3601] {
        let mut def = definition(0);
        def.spec.interval_seconds = interval;
        assert_eq!(def.validate(), Err(RuleError::Invalid));
    }
    let mut def = definition(604801);
    assert_eq!(def.validate(), Err(RuleError::Invalid));
    def = definition(0);
    def.spec.is_enabled = false;
    assert_eq!(
        apply_evaluation(&def, &EvaluationState::default(), input(0, vec![])),
        Err(RuleError::Invalid)
    );
    for value in ["", "infinity", "NaN ", "1e999", "not-a-number"] {
        assert_eq!(
            apply_evaluation(
                &definition(0),
                &EvaluationState::default(),
                input(0, vec![sample("a", value)])
            ),
            Err(RuleError::Invalid)
        );
    }
    let mut invalid_input = input(0, vec![]);
    if let EvaluationOutcome::Success(ref mut result) = invalid_input.outcome {
        result.source.table_id = Uuid::nil();
    }
    assert_eq!(
        apply_evaluation(&definition(0), &EvaluationState::default(), invalid_input),
        Err(RuleError::Invalid)
    );
    let mut state = run(
        &definition(0),
        &EvaluationState::default(),
        0,
        vec![sample("a", "1")],
    );
    state.instances[0].resolved_at_ms = Some(0);
    assert_eq!(validate_state(&state), Err(RuleError::Invalid));
    state = EvaluationState::default();
    state.health = EvaluationHealth::Ok;
    assert_eq!(validate_state(&state), Err(RuleError::Invalid));
}
#[test]
fn label_annotation_budgets_and_strict_serialization_preserve_native_utf8() {
    let def = definition(0);
    for labels in [
        BTreeMap::from([("x".repeat(1025), "v".into())]),
        BTreeMap::from([("x".into(), "v".repeat(4097))]),
        (0..257).map(|i| (format!("k{i}"), String::new())).collect(),
        (0..17)
            .map(|i| (format!("k{i}"), "v".repeat(4096)))
            .collect(),
    ] {
        assert_eq!(
            apply_evaluation(
                &def,
                &EvaluationState::default(),
                input(
                    0,
                    vec![AlertSample {
                        labels,
                        value: "1".into()
                    }]
                )
            ),
            Err(RuleError::BudgetExceeded)
        );
    }
    for warnings in [
        vec!["x".repeat(4097)],
        vec!["x".into(); 129],
        vec!["x".repeat(4096); 17],
    ] {
        let mut input = input(0, vec![]);
        if let EvaluationOutcome::Success(ref mut result) = input.outcome {
            result.warnings = warnings;
        }
        assert_eq!(
            apply_evaluation(&def, &EvaluationState::default(), input),
            Err(RuleError::BudgetExceeded)
        );
    }
    let state = run(
        &def,
        &EvaluationState::default(),
        0,
        vec![sample("a", "NaN")],
    );
    let value = serde_json::to_value(&state).unwrap();
    assert_eq!(value["health"], "ok");
    assert_eq!(value["instances"][0]["condition"], "firing");
    assert!(value.get("evaluationTimeMs").is_some());
    let mut unknown = value.clone();
    unknown["unknown"] = json!(true);
    assert!(serde_json::from_value::<EvaluationState>(unknown).is_err());
    assert!(
        serde_json::from_str::<AlertSample>(r#"{"labels":{"x":"a","x":"b"},"value":"0"}"#).is_err()
    );
    let encoded = serde_json::to_string(&def).unwrap();
    let decoded: RuleDefinition = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, def);
    assert_eq!(decoded.spec.service_name.as_deref(), Some(" 雪_checkout "));
}

#[test]
fn deserialization_does_not_replace_persisted_semantic_validation() {
    let state = run(
        &definition(0),
        &EvaluationState::default(),
        15_000,
        vec![sample("a", "1")],
    );
    let original = serde_json::to_value(&state).unwrap();
    for (field, value) in [
        ("source", json!(null)),
        ("lastSuccessTimeMs", json!(16000)),
        ("completedAtMs", json!(14999)),
        ("error", json!("unavailable")),
    ] {
        let mut corrupted = original.clone();
        corrupted[field] = value;
        let decoded: EvaluationState = serde_json::from_value(corrupted).unwrap();
        assert_eq!(decoded.validate(), Err(RuleError::Invalid));
    }
    let mut duplicate = state.clone();
    duplicate.instances.push(duplicate.instances[0].clone());
    assert_eq!(duplicate.validate(), Err(RuleError::Invalid));
    let mut impossible = state.clone();
    impossible.instances[0].firing_since_ms = None;
    assert_eq!(impossible.validate(), Err(RuleError::Invalid));
    impossible = state.clone();
    impossible.instances[0].active_since_ms = 15_001;
    assert_eq!(impossible.validate(), Err(RuleError::Invalid));
    let mut spec = definition(604800);
    spec.revision = i64::MAX as u64;
    spec.spec.interval_seconds = 3600;
    spec.spec.name = "é".repeat(128);
    spec.spec.metric_name = "雪".repeat(341);
    spec.spec.query = "x".repeat(16 * 1024);
    spec.spec.service_name = Some("é".repeat(512));
    spec.validate().unwrap();
    spec.spec.name.push('a');
    assert_eq!(spec.validate(), Err(RuleError::Invalid));
}

#[test]
fn persisted_success_requires_the_failure_header_reserve() {
    let mut state = run(
        &definition(0),
        &EvaluationState::default(),
        0,
        (0..80)
            .map(|i| AlertSample {
                labels: BTreeMap::from([
                    ("instance".into(), i.to_string()),
                    ("payload".into(), "\0".repeat(4096)),
                ]),
                value: "1".into(),
            })
            .collect(),
    );
    // Build otherwise-valid state between the successful and failure byte ceilings.
    for i in 0..20 {
        let bytes = serde_json::to_vec(&state).unwrap().len();
        if bytes > SUCCESS_STATE_BYTES {
            break;
        }
        let count = ((MAX_STATE_BYTES - 1024 - bytes - 32) / 6).min(4096);
        assert!(count > 0);
        state.instances[0]
            .labels
            .insert(format!("padding{i}"), "\0".repeat(count));
    }
    let bytes = serde_json::to_vec(&state).unwrap().len();
    assert!(bytes > SUCCESS_STATE_BYTES && bytes < MAX_STATE_BYTES);
    assert_eq!(state.validate(), Err(RuleError::BudgetExceeded));
    // The same serialized data may be a failure preserving the previous successful state.
    state.health = EvaluationHealth::Error;
    state.error = Some(EvaluationFailure::Unavailable);
    assert!(serde_json::to_vec(&state).unwrap().len() < MAX_STATE_BYTES);
    state.validate().unwrap();
}

#[test]
fn standalone_episode_validation_keeps_the_additional_state_success_time_boundary() {
    let mut state = run(
        &definition(0),
        &EvaluationState::default(),
        15_000,
        vec![sample("a", "0")],
    );
    let mut instance = state.instances[0].clone();
    instance.condition = AlertCondition::Resolved;
    instance.resolved_at_ms = Some(15_001);
    instance.validate().unwrap();
    state.instances = vec![instance.clone()];
    assert_eq!(state.validate(), Err(RuleError::Invalid));
    state.evaluation_time_ms = Some(15_001);
    state.last_success_time_ms = Some(15_001);
    state.validate().unwrap();
    instance.firing_since_ms = Some(instance.active_since_ms - 1);
    assert_eq!(instance.validate(), Err(RuleError::Invalid));
    instance = state.instances[0].clone();
    instance.labels.insert("large".into(), "x".repeat(4097));
    assert_eq!(instance.validate(), Err(RuleError::BudgetExceeded));
}
