use std::collections::{BTreeMap, BTreeSet};

use o11y_rules::{
    AlertCondition, AlertSample, EvaluationFailure, EvaluationHealth, EvaluationInput,
    EvaluationOutcome, EvaluationState, RuleDefinition, RuleSpec, SourceProvenance,
    SuccessEvaluation, apply_evaluation,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::*;

fn definition(for_seconds: u32) -> RuleDefinition {
    RuleDefinition {
        id: Uuid::from_u128(1),
        revision: 1,
        sink_id: Uuid::from_u128(2),
        spec: RuleSpec {
            name: "Temperature alert".into(),
            metric_name: "temperature".into(),
            service_name: None,
            query: "temperature > 10".into(),
            interval_seconds: 60,
            for_seconds,
            is_enabled: true,
        },
    }
}
fn sample(id: &str, value: &str) -> AlertSample {
    AlertSample {
        labels: BTreeMap::from([("instance".into(), id.into())]),
        value: value.into(),
    }
}
fn evaluate(
    def: &RuleDefinition,
    previous: &EvaluationState,
    time: i64,
    samples: Vec<AlertSample>,
) -> EvaluationState {
    apply_evaluation(
        def,
        previous,
        EvaluationInput {
            evaluation_time_ms: time,
            completed_at_ms: time,
            missed_slots: 0,
            outcome: EvaluationOutcome::Success(SuccessEvaluation {
                source: SourceProvenance {
                    sink_revision: 1,
                    table_id: Uuid::from_u128(3),
                    version_id: Uuid::from_u128(4),
                    protocol_version: 1,
                    engine: "prometheus-v0.316.0".into(),
                    mapping: "otlp-underscore-suffix-v1".into(),
                },
                samples,
                warnings: vec![],
                infos: vec![],
            }),
        },
    )
    .unwrap()
}
fn firing() -> (RuleDefinition, EvaluationState) {
    let def = definition(30);
    let pending = evaluate(
        &def,
        &EvaluationState::default(),
        1000,
        vec![sample("a", "0")],
    );
    let state = evaluate(&def, &pending, 31_000, vec![sample("a", "0")]);
    (def, state)
}
#[test]
fn starts_at_is_firing_not_pending_and_refresh_keeps_protocol_identity() {
    let (def, state) = firing();
    let first = alerts_for_state(&def, &state, 31_000).unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].starts_at, "1970-01-01T00:00:31.000Z");
    assert_eq!(first[0].ends_at, "1970-01-01T00:03:31.000Z");
    assert_eq!(first[0].annotations["value"], "0");
    let refresh = alerts_for_state(&def, &state, 32_001).unwrap();
    assert_eq!(refresh[0].labels, first[0].labels);
    assert_eq!(refresh[0].starts_at, first[0].starts_at);
    assert_eq!(refresh[0].ends_at, "1970-01-01T00:03:32.001Z");
    assert_eq!(refresh[0].labels["alertname"], def.spec.name);
    assert_eq!(
        refresh[0].labels["spiral_alert_id"],
        alert_identity(&def, &state.instances[0]).unwrap()
    );
}
#[test]
fn never_pending_and_never_fired_resolved_emit_nothing_but_errors_preserve_firing() {
    let def = definition(30);
    assert!(
        alerts_for_state(&def, &EvaluationState::default(), 0)
            .unwrap()
            .is_empty()
    );
    let pending = evaluate(
        &def,
        &EvaluationState::default(),
        1000,
        vec![sample("a", "0")],
    );
    assert!(alerts_for_state(&def, &pending, 1000).unwrap().is_empty());
    let resolved = evaluate(&def, &pending, 16_000, vec![]);
    assert_eq!(resolved.instances[0].condition, AlertCondition::Resolved);
    assert!(resolved.instances[0].firing_since_ms.is_none());
    assert!(
        alerts_for_state(&def, &resolved, 16_000)
            .unwrap()
            .is_empty()
    );
    let (mut def, state) = firing();
    let failed = apply_evaluation(
        &def,
        &state,
        EvaluationInput {
            evaluation_time_ms: 46_000,
            completed_at_ms: 46_001,
            missed_slots: 0,
            outcome: EvaluationOutcome::Failure(EvaluationFailure::Unavailable),
        },
    )
    .unwrap();
    assert_eq!(failed.health, EvaluationHealth::Error);
    let alerts = alerts_for_state(&def, &failed, 46_001).unwrap();
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].starts_at, "1970-01-01T00:00:31.000Z");
    def.spec.is_enabled = false;
    assert_eq!(alerts_for_state(&def, &failed, 46_001).unwrap(), alerts); // Caller owns current notification policy.
}
#[test]
fn resolved_resends_include_exact_five_minute_boundary_and_disabled_withdrawals() {
    let (mut def, state) = firing();
    let resolved = evaluate(&def, &state, 61_000, vec![]);
    let initial = alerts_for_state(&def, &resolved, 61_000).unwrap();
    assert_eq!(initial[0].starts_at, "1970-01-01T00:00:31.000Z");
    assert_eq!(initial[0].ends_at, "1970-01-01T00:01:01.000Z");
    assert_eq!(alerts_for_state(&def, &resolved, 361_000).unwrap(), initial);
    assert!(
        alerts_for_state(&def, &resolved, 361_001)
            .unwrap()
            .is_empty()
    );
    def.spec.is_enabled = false;
    assert_eq!(alerts_for_state(&def, &resolved, 61_000).unwrap(), initial);
    assert_eq!(
        alerts_for_state(&def, &resolved, 60_999),
        Err(NotifyError::Invalid)
    );
}
#[test]
fn episode_hash_is_versioned_framed_stable_and_sensitive_to_labels_revision_and_episode() {
    let (def, state) = firing();
    let original = &state.instances[0];
    let id = alert_identity(&def, original).unwrap();
    assert_eq!(
        id,
        "e88e5d2c2f9f1fa5b92b6e235d1608ee64516d0eb63625afa49e22ec9126b327"
    );
    assert_eq!(id.len(), 64);
    assert!(
        id.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    );
    let mut changed = original.clone();
    changed.value = "NaN".into();
    changed.last_seen_ms += 1;
    assert_eq!(alert_identity(&def, &changed).unwrap(), id);
    changed.condition = AlertCondition::Resolved;
    changed.resolved_at_ms = Some(changed.last_seen_ms);
    assert_eq!(alert_identity(&def, &changed).unwrap(), id);
    changed = original.clone();
    changed.labels.insert("zone".into(), "west".into());
    assert_ne!(alert_identity(&def, &changed).unwrap(), id);
    let mut revision = def.clone();
    revision.revision += 1;
    assert_ne!(alert_identity(&revision, original).unwrap(), id);
    changed = original.clone();
    changed.active_since_ms += 1;
    assert_ne!(alert_identity(&def, &changed).unwrap(), id);
    let mut framed = original.clone();
    framed.labels = BTreeMap::from([("ab".into(), "c".into())]);
    let a = alert_identity(&def, &framed).unwrap();
    framed.labels = BTreeMap::from([("a".into(), "bc".into())]);
    assert_ne!(alert_identity(&def, &framed).unwrap(), a);
    let mut left = original.clone();
    left.labels = BTreeMap::from([("z".into(), "雪".into()), ("a".into(), "".into())]);
    let mut right = left.clone();
    right.labels = left
        .labels
        .iter()
        .rev()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    assert_eq!(alert_identity(&def, &left), alert_identity(&def, &right));
}
#[test]
fn reserved_collision_chains_preserve_every_original_label_reversibly() {
    let def = definition(0);
    let labels = BTreeMap::from([
        ("alertname".into(), "customer alert".into()),
        ("exported_alertname".into(), "first".into()),
        ("exported_exported_alertname".into(), "second".into()),
        ("spiral_alert_id".into(), "customer id".into()),
        ("exported_spiral_alert_id".into(), "existing id".into()),
        ("地域".into(), " 雪 ".into()),
        ("severity".into(), "customer severity".into()),
    ]);
    let state = evaluate(
        &def,
        &EvaluationState::default(),
        0,
        vec![AlertSample {
            labels: labels.clone(),
            value: "-0".into(),
        }],
    );
    let alert = alerts_for_state(&def, &state, 0).unwrap().remove(0);
    assert_eq!(
        alert.labels["exported_exported_exported_alertname"],
        "customer alert"
    );
    assert_eq!(
        alert.labels["exported_exported_spiral_alert_id"],
        "customer id"
    );
    let renames: BTreeMap<String, String> =
        serde_json::from_str(&alert.annotations["spiral_label_renames"]).unwrap();
    assert_eq!(
        renames,
        BTreeMap::from([
            (
                "alertname".into(),
                "exported_exported_exported_alertname".into()
            ),
            (
                "spiral_alert_id".into(),
                "exported_exported_spiral_alert_id".into()
            )
        ])
    );
    let mut reconstructed = alert.labels.clone();
    reconstructed.remove("alertname");
    reconstructed.remove("spiral_alert_id");
    for (name, external) in renames {
        let value = reconstructed.remove(&external).unwrap();
        assert!(reconstructed.insert(name, value).is_none());
    }
    assert_eq!(reconstructed, labels);
    assert_eq!(alert.annotations["value"], "-0");
    assert_eq!(alert.annotations["spiral_rule_id"], def.id.to_string());
    assert_eq!(alert.annotations["spiral_rule_revision"], "1");
    assert_eq!(alert.annotations["spiral_sink_id"], def.sink_id.to_string());
}
#[test]
fn special_numeric_values_are_exact_annotations_and_protocol_json_has_no_extra_fields() {
    let def = definition(0);
    let values = ["0", "-0", "NaN", "+Inf", "-Inf"];
    let state = evaluate(
        &def,
        &EvaluationState::default(),
        0,
        values
            .iter()
            .enumerate()
            .map(|(i, v)| sample(&i.to_string(), v))
            .collect(),
    );
    let alerts = alerts_for_state(&def, &state, 0).unwrap();
    let actual: BTreeMap<_, _> = alerts
        .iter()
        .map(|a| (a.labels["instance"].clone(), a.annotations["value"].clone()))
        .collect();
    assert_eq!(
        actual,
        values
            .into_iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v.to_owned()))
            .collect()
    );
    let bytes = encode_batch(&alerts).unwrap();
    let wire: Vec<Value> = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        wire[0]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["labels", "annotations", "startsAt", "endsAt"])
    );
    assert!(wire[0].get("generatorURL").is_none());
    assert_eq!(wire[0]["annotations"]["value"], json!("0"));
    assert_eq!(
        serde_json::from_value::<AlertmanagerAlert>(wire[0].clone()).unwrap(),
        alerts[0]
    );
    let mut unknown = wire[0].clone();
    unknown["generatorURL"] = json!("https://not-configured.invalid");
    assert!(serde_json::from_value::<AlertmanagerAlert>(unknown).is_err());
}
#[test]
fn exact_rfc3339_year_limit_and_all_timestamp_arithmetic_fail_closed() {
    let def = definition(0);
    let state = evaluate(
        &def,
        &EvaluationState::default(),
        MAX_TIME_MILLIS - FIRING_REFRESH_MILLIS,
        vec![sample("a", "1")],
    );
    let alert = alerts_for_state(&def, &state, MAX_TIME_MILLIS - FIRING_REFRESH_MILLIS)
        .unwrap()
        .remove(0);
    assert_eq!(alert.ends_at, "9999-12-31T23:59:59.999Z");
    encode_batch(&[alert]).unwrap();
    assert_eq!(
        alerts_for_state(&def, &state, MAX_TIME_MILLIS - FIRING_REFRESH_MILLIS + 1),
        Err(NotifyError::Invalid)
    );
    for now in [-1, i64::MAX] {
        assert_eq!(
            alerts_for_state(&def, &EvaluationState::default(), now),
            Err(NotifyError::Invalid)
        );
    }
    let (def, state) = firing();
    let original = alerts_for_state(&def, &state, 31_000).unwrap().remove(0);
    for time in [
        "2023-02-29T00:00:00.000Z",
        "+10000-01-01T00:00:00Z",
        "1970-01-01T00:00:31.000001Z",
        "2016-12-31T23:59:60.000Z",
        "invalid",
    ] {
        let mut bad = original.clone();
        bad.starts_at = time.into();
        assert_eq!(encode_batch(&[bad]), Err(NotifyError::Invalid));
    }
    let mut bad = original;
    bad.ends_at = "1970-01-01T00:00:00.000Z".into();
    assert_eq!(encode_batch(&[bad]), Err(NotifyError::Invalid));
}
#[test]
fn complete_preparation_can_span_batches_while_each_escaped_transport_batch_is_bounded() {
    let def = definition(0);
    let large = (0..50)
        .map(|i| AlertSample {
            labels: BTreeMap::from([
                ("instance".into(), i.to_string()),
                ("payload".into(), "\0".repeat(4096)),
            ]),
            value: "0".into(),
        })
        .collect();
    let state = evaluate(&def, &EvaluationState::default(), 0, large);
    state.validate().unwrap();
    let prepared = alerts_for_state(&def, &state, 0).unwrap();
    assert_eq!(prepared.len(), 50);
    let total = serde_json::to_vec(&prepared).unwrap().len();
    assert!(total > MAX_BATCH_BYTES && total < MAX_PREPARED_BYTES);
    assert_eq!(encode_batch(&prepared), Err(NotifyError::BudgetExceeded));
    let mut reconstructed = Vec::new();
    for batch in prepared.chunks(25) {
        let bytes = encode_batch(batch).unwrap();
        assert!(bytes.len() <= MAX_BATCH_BYTES);
        reconstructed.extend(serde_json::from_slice::<Vec<AlertmanagerAlert>>(&bytes).unwrap());
    }
    assert_eq!(reconstructed, prepared);

    let one = evaluate(
        &def,
        &EvaluationState::default(),
        0,
        vec![AlertSample {
            labels: BTreeMap::from([("payload".into(), "\0".repeat(4096))]),
            value: "0".into(),
        }],
    );
    let alert = alerts_for_state(&def, &one, 0).unwrap().remove(0);
    let good = vec![alert.clone(); 20];
    let bytes = encode_batch(&good).unwrap();
    assert_eq!(bytes, serde_json::to_vec(&good).unwrap());
    assert!(bytes.len() < MAX_BATCH_BYTES);
    assert_eq!(
        encode_batch(&vec![alert; 50]),
        Err(NotifyError::BudgetExceeded)
    );
    let (def, state) = firing();
    let small = alerts_for_state(&def, &state, 31_000).unwrap().remove(0);
    assert!(
        encode_batch(&vec![small.clone(); MAX_BATCH_ALERTS])
            .unwrap()
            .len()
            <= MAX_BATCH_BYTES
    );
    assert_eq!(
        encode_batch(&vec![small; MAX_BATCH_ALERTS + 1]),
        Err(NotifyError::BudgetExceeded)
    );
    assert_eq!(encode_batch(&[]).unwrap(), b"[]");
}
#[test]
fn malformed_domain_or_manual_protocol_values_are_rejected_statically() {
    let (mut def, mut state) = firing();
    def.revision = 0;
    assert_eq!(
        alerts_for_state(&def, &state, 31_000),
        Err(NotifyError::Invalid)
    );
    def = definition(30);
    state.instances[0].firing_since_ms = None;
    assert_eq!(
        alerts_for_state(&def, &state, 31_000),
        Err(NotifyError::Invalid)
    );
    assert_eq!(
        alert_identity(&def, &state.instances[0]),
        Err(NotifyError::Invalid)
    );
    let (def, state) = firing();
    let original = alerts_for_state(&def, &state, 31_000).unwrap().remove(0);
    let mut invalid = original.clone();
    invalid.labels.clear();
    assert_eq!(encode_batch(&[invalid]), Err(NotifyError::Invalid));
    let mut over = original;
    over.annotations.insert("large".into(), "x".repeat(4097));
    assert_eq!(encode_batch(&[over]), Err(NotifyError::BudgetExceeded));
    assert_eq!(
        NotifyError::Invalid.to_string(),
        "invalid alert notification input"
    );
}

#[test]
fn a_full_occupied_export_chain_can_extend_beyond_the_original_name_bound_without_loss() {
    let def = definition(0);
    let mut labels = BTreeMap::from([("alertname".into(), "original".into())]);
    let mut name = "exported_alertname".to_owned();
    while name.len() <= 1024 {
        labels.insert(name.clone(), "occupied".into());
        name = format!("exported_{name}");
    }
    let state = evaluate(
        &def,
        &EvaluationState::default(),
        0,
        vec![AlertSample {
            labels: labels.clone(),
            value: "0".into(),
        }],
    );
    let alert = alerts_for_state(&def, &state, 0).unwrap().remove(0);
    assert!(name.len() > 1024);
    assert_eq!(alert.labels[&name], "original");
    for (key, value) in labels.iter().filter(|(key, _)| key.as_str() != "alertname") {
        assert_eq!(alert.labels[key], *value);
    }
    encode_batch(&[alert]).unwrap();
}
