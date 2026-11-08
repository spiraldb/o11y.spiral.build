use super::*;
use o11y_rules::{
    AlertCondition, AlertSample, EvaluationFailure, EvaluationHealth, EvaluationOutcome,
    EvaluationState, RuleSpec, SourceProvenance, SuccessEvaluation,
};
use o11y_state::RuleClaim;
use std::collections::BTreeMap;
use std::slice::from_ref;

fn spec() -> RuleSpec {
    RuleSpec {
        name: "errors".into(),
        metric_name: "errors".into(),
        service_name: None,
        query: "errors > 0".into(),
        interval_seconds: 15,
        for_seconds: 30,
        is_enabled: true,
    }
}
async fn fixture() -> (Database, PostgresSinkDatabase, PostgresSinkStore, NamedSink) {
    let db = Database::start().await;
    let database = PostgresSinkDatabase::open(db.client().await).await.unwrap();
    let tenant = scope();
    let store = database.installation(tenant.clone());
    let sink = sink(&tenant);
    store.create(sink.clone()).await.unwrap();
    (db, database, store, sink)
}
async fn due(db: &Database, id: Uuid, offset: i64) {
    db.client().await.execute("UPDATE o11y_state_rules SET next_evaluation_at_ms=floor(extract(epoch FROM clock_timestamp())*1000)::bigint-$2 WHERE rule_id=$1",&[&id,&offset]).await.unwrap();
}
fn success(claim: &RuleClaim, samples: bool) -> EvaluationOutcome {
    EvaluationOutcome::Success(SuccessEvaluation {
        source: SourceProvenance {
            sink_revision: claim.sink.sink.snapshot.reference.revision.0.0,
            table_id: claim
                .sink
                .sink
                .snapshot
                .destinations
                .iter()
                .find(|d| d.signal == Signal::Metrics)
                .unwrap()
                .table_id
                .0,
            version_id: Uuid::new_v4(),
            protocol_version: 1,
            engine: "prometheus-test".into(),
            mapping: "mapping-test".into(),
        },
        samples: if samples {
            vec![AlertSample {
                labels: BTreeMap::from([("service".into(), "checkout".into())]),
                value: "0".into(),
            }]
        } else {
            vec![]
        },
        warnings: vec![],
        infos: vec![],
    })
}

#[tokio::test]
async fn rule_scope_crud_retries_history_and_tombstones() {
    let (db, database, store, sink) = fixture().await;
    let rules = store.rules();
    let id = Uuid::new_v4();
    let first = rules
        .create(id, sink.sink.snapshot.reference.id.0, spec())
        .await
        .unwrap();
    assert_eq!(
        rules.create(id, first.sink_id, spec()).await.unwrap(),
        first
    );
    assert_eq!(rules.get(id).await.unwrap(), first);
    let other = database.installation(scope()).rules();
    for result in [
        other.get(id).await,
        other.create(id, first.sink_id, spec()).await,
        other.replace(id, 1, spec()).await,
    ] {
        assert_eq!(result, Err(DomainError::NotFound));
    }
    assert_eq!(other.status(id).await, Err(DomainError::NotFound));
    assert_eq!(other.delete(id, 1).await, Err(DomainError::NotFound));
    assert_eq!(
        other.list_for_sink(first.sink_id).await,
        Err(DomainError::NotFound)
    );
    let mut changed = spec();
    changed.name = "updated".into();
    let second = rules.replace(id, 1, changed.clone()).await.unwrap();
    assert_eq!(second.revision, 2);
    assert_eq!(rules.replace(id, 1, changed).await.unwrap(), second);
    assert_eq!(
        rules.replace(id, 1, spec()).await,
        Err(DomainError::Conflict)
    );
    assert_eq!(
        rules.list_for_sink(first.sink_id).await.unwrap(),
        vec![second.clone()]
    );
    let history=db.client().await.query("SELECT revision,name FROM o11y_state_rule_revisions WHERE rule_id=$1 ORDER BY revision",&[&id]).await.unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].get::<_, String>(1), "errors");
    assert_eq!(history[1].get::<_, String>(1), "updated");
    rules.delete(id, 2).await.unwrap();
    rules.delete(id, 2).await.unwrap();
    assert_eq!(rules.get(id).await, Err(DomainError::NotFound));
    assert_eq!(
        rules.create(id, first.sink_id, spec()).await,
        Err(DomainError::NotFound)
    );
    assert!(rules.list_for_sink(first.sink_id).await.unwrap().is_empty());
    let scope2 = sink.sink.snapshot.installation.clone();
    let reopened = PostgresSinkDatabase::open(db.client().await)
        .await
        .unwrap()
        .installation(scope2);
    assert_eq!(reopened.rules().get(id).await, Err(DomainError::NotFound));
}
#[tokio::test]
async fn rule_cap_is_atomic_across_connections() {
    let (db, _database, store, sink) = fixture().await;
    let rules = store.rules();
    let sink_id = sink.sink.snapshot.reference.id.0;
    for _ in 0..99 {
        rules.create(Uuid::new_v4(), sink_id, spec()).await.unwrap();
    }
    let second = PostgresSinkDatabase::open(db.client().await)
        .await
        .unwrap()
        .installation(sink.sink.snapshot.installation.clone())
        .rules();
    let (a, b) = tokio::join!(
        rules.create(Uuid::new_v4(), sink_id, spec()),
        second.create(Uuid::new_v4(), sink_id, spec())
    );
    assert_eq!([a.is_ok(), b.is_ok()].iter().filter(|v| **v).count(), 1);
    assert!([a, b].contains(&Err(DomainError::Invalid)));
    assert_eq!(rules.list_for_sink(sink_id).await.unwrap().len(), 100);
}
#[tokio::test]
async fn claims_compete_expire_recover_and_replayed_finalization_conflicts() {
    let (db, database, store, sink) = fixture().await;
    let id = Uuid::new_v4();
    store
        .rules()
        .create(id, sink.sink.snapshot.reference.id.0, spec())
        .await
        .unwrap();
    due(&db, id, 55_000).await;
    let directory = database.rule_directory();
    let reopened = PostgresSinkDatabase::open(db.client().await)
        .await
        .unwrap()
        .rule_directory();
    let (a, b) = tokio::join!(directory.claim_due(&[]), reopened.claim_due(&[]));
    let mut claims = vec![];
    claims.extend([a.unwrap(), b.unwrap()].into_iter().flatten());
    assert_eq!(claims.len(), 1);
    let old = claims.pop().unwrap();
    assert_eq!(old.rule.id, id);
    assert_eq!(old.sink, sink);
    assert!(old.missed_slots >= 3);
    assert!(store.rules().status(id).await.unwrap().is_evaluating);
    db.client().await.execute("UPDATE o11y_state_rules SET lease_until_ms=floor(extract(epoch FROM clock_timestamp())*1000)::bigint-1 WHERE rule_id=$1",&[&id]).await.unwrap();
    assert!(!store.rules().status(id).await.unwrap().is_evaluating);
    assert_eq!(
        directory
            .finalize(
                &old,
                EvaluationOutcome::Failure(EvaluationFailure::Unavailable)
            )
            .await,
        Err(DomainError::Conflict)
    );
    let claim = reopened.claim_due(&[]).await.unwrap().unwrap();
    assert_ne!(claim.lease_token, old.lease_token);
    let status = directory
        .finalize(&claim, success(&claim, true))
        .await
        .unwrap();
    assert_eq!(status.evaluation.health, EvaluationHealth::Ok);
    assert_eq!(
        status.evaluation.instances[0].condition,
        AlertCondition::Pending
    );
    assert!(!status.is_evaluating);
    assert_eq!(
        status.next_evaluation_at_ms,
        claim.evaluation_time_ms + 15_000
    );
    assert_eq!(
        reopened.finalize(&claim, success(&claim, false)).await,
        Err(DomainError::Conflict)
    );
    assert_eq!(store.rules().status(id).await.unwrap(), status);
}
#[tokio::test]
async fn edit_disable_and_busy_installation_invalidate_or_skip_claims() {
    let (db, database, store, sink) = fixture().await;
    let id = Uuid::new_v4();
    let rules = store.rules();
    rules
        .create(id, sink.sink.snapshot.reference.id.0, spec())
        .await
        .unwrap();
    due(&db, id, 1).await;
    let directory = database.rule_directory();
    assert!(
        directory
            .claim_due(from_ref(&sink.sink.snapshot.installation.installation_id))
            .await
            .unwrap()
            .is_none()
    );
    let claim = directory.claim_due(&[]).await.unwrap().unwrap();
    let mut changed = spec();
    changed.is_enabled = false;
    rules.replace(id, 1, changed).await.unwrap();
    assert_eq!(
        rules.status(id).await.unwrap().evaluation,
        EvaluationState::default()
    );
    assert_eq!(
        directory.finalize(&claim, success(&claim, true)).await,
        Err(DomainError::Conflict)
    );
    due(&db, id, 1).await;
    assert!(directory.claim_due(&[]).await.unwrap().is_none());
}
#[tokio::test]
async fn failed_evaluation_preserves_pending_restart_and_absence_resolves() {
    let (db, database, store, sink) = fixture().await;
    let id = Uuid::new_v4();
    store
        .rules()
        .create(id, sink.sink.snapshot.reference.id.0, spec())
        .await
        .unwrap();
    due(&db, id, 31_000).await;
    let directory = database.rule_directory();
    let first = directory.claim_due(&[]).await.unwrap().unwrap();
    let pending = directory
        .finalize(&first, success(&first, true))
        .await
        .unwrap();
    // Advance logical schedule without sleeping; DB clock remains the due/expiry/completion authority.
    due(&db, id, 1).await;
    let error_claim = directory.claim_due(&[]).await.unwrap().unwrap();
    let failure = directory
        .finalize(
            &error_claim,
            EvaluationOutcome::Failure(EvaluationFailure::Unavailable),
        )
        .await
        .unwrap();
    assert_eq!(failure.evaluation.instances, pending.evaluation.instances);
    assert_eq!(failure.evaluation.health, EvaluationHealth::Error);
    assert_eq!(failure.evaluation.source, pending.evaluation.source);
    let fresh = PostgresSinkDatabase::open(db.client().await).await.unwrap();
    assert_eq!(
        fresh
            .installation(sink.sink.snapshot.installation.clone())
            .rules()
            .status(id)
            .await
            .unwrap(),
        failure
    );
    due(&db, id, 1).await;
    let claim = fresh
        .rule_directory()
        .claim_due(&[])
        .await
        .unwrap()
        .unwrap();
    let resolved = fresh
        .rule_directory()
        .finalize(&claim, success(&claim, false))
        .await
        .unwrap();
    assert_eq!(
        resolved.evaluation.instances[0].condition,
        AlertCondition::Resolved
    );
    assert_eq!(resolved.evaluation.health, EvaluationHealth::Ok);
}

#[tokio::test]
async fn malformed_or_oversized_success_records_failure_and_advances_slot() {
    let (db, database, store, sink) = fixture().await;
    let id = Uuid::new_v4();
    store
        .rules()
        .create(id, sink.sink.snapshot.reference.id.0, spec())
        .await
        .unwrap();
    let directory = database.rule_directory();
    for expected in [
        EvaluationFailure::Corrupt,
        EvaluationFailure::BudgetExceeded,
    ] {
        due(&db, id, 1).await;
        let claim = directory.claim_due(&[]).await.unwrap().unwrap();
        let EvaluationOutcome::Success(mut value) = success(&claim, true) else {
            unreachable!()
        };
        if expected == EvaluationFailure::Corrupt {
            value.source.table_id = Uuid::new_v4();
        } else {
            value.samples = (0..1001)
                .map(|i| AlertSample {
                    labels: BTreeMap::from([("id".into(), i.to_string())]),
                    value: "1".into(),
                })
                .collect();
        }
        let status = directory
            .finalize(&claim, EvaluationOutcome::Success(value))
            .await
            .unwrap();
        assert_eq!(status.evaluation.error, Some(expected));
        assert_eq!(status.evaluation.health, EvaluationHealth::Error);
        assert!(status.evaluation.instances.is_empty());
        assert!(!status.is_evaluating);
        assert_eq!(
            status.next_evaluation_at_ms,
            claim.evaluation_time_ms + 15_000
        );
    }
    // Corrupt persisted state is not converted into invented defaults or an empty success.
    db.client()
        .await
        .execute(
            "UPDATE o11y_state_rules SET evaluation_payload=$2 WHERE rule_id=$1",
            &[&id, &b"{".to_vec()],
        )
        .await
        .unwrap();
    assert_eq!(
        store.rules().status(id).await,
        Err(DomainError::Unavailable)
    );
    let definition = store.rules().get(id).await.unwrap();
    let mut edited = definition.spec;
    edited.name = "repair".into();
    store
        .rules()
        .replace(id, definition.revision, edited)
        .await
        .unwrap();
    assert_eq!(
        store.rules().status(id).await.unwrap().evaluation,
        EvaluationState::default()
    );
}
#[tokio::test]
async fn inactive_parent_advances_and_does_not_starve_other_due_installation() {
    let (db, database, store, original) = fixture().await;
    let inactive = store
        .set_lifecycle(
            original.sink.snapshot.reference.clone(),
            SinkLifecycle::Suspended,
        )
        .await
        .unwrap();
    let id = Uuid::new_v4();
    store
        .rules()
        .create(id, inactive.sink.snapshot.reference.id.0, spec())
        .await
        .unwrap();
    due(&db, id, 1000).await;
    let other_scope = scope();
    let second = database.installation(other_scope.clone());
    let active = sink(&other_scope);
    second.create(active.clone()).await.unwrap();
    let second_id = Uuid::new_v4();
    second
        .rules()
        .create(second_id, active.sink.snapshot.reference.id.0, spec())
        .await
        .unwrap();
    due(&db, second_id, 500).await;
    let directory = database.rule_directory();
    let first = directory.claim_due(&[]).await.unwrap().unwrap();
    assert_eq!(first.rule.id, id);
    assert_eq!(first.sink.sink.lifecycle, SinkLifecycle::Suspended);
    directory
        .finalize(
            &first,
            EvaluationOutcome::Failure(EvaluationFailure::Inactive),
        )
        .await
        .unwrap();
    let next = directory.claim_due(&[]).await.unwrap().unwrap();
    assert_eq!(next.rule.id, second_id);
    second.rules().delete(second_id, 1).await.unwrap();
    assert_eq!(
        directory.finalize(&next, success(&next, true)).await,
        Err(DomainError::Conflict)
    );
}

#[tokio::test]
async fn corrupt_due_records_back_off_without_starving_healthy_rows() {
    for kind in ["evaluation", "definition", "parent"] {
        let (db, database, store, bad_sink) = fixture().await;
        let bad = Uuid::new_v4();
        store
            .rules()
            .create(bad, bad_sink.sink.snapshot.reference.id.0, spec())
            .await
            .unwrap();
        due(&db, bad, 1000).await;
        let other_scope = scope();
        let other = database.installation(other_scope.clone());
        let healthy_sink = sink(&other_scope);
        other.create(healthy_sink.clone()).await.unwrap();
        let healthy = Uuid::new_v4();
        other
            .rules()
            .create(healthy, healthy_sink.sink.snapshot.reference.id.0, spec())
            .await
            .unwrap();
        due(&db, healthy, 500).await;
        let client = db.client().await;
        match kind {
            "evaluation" => {
                client
                    .execute(
                        "UPDATE o11y_state_rules SET evaluation_payload=$2 WHERE rule_id=$1",
                        &[&bad, &b"{".to_vec()],
                    )
                    .await
                    .unwrap();
            }
            "definition" => {
                client
                    .execute(
                        "UPDATE o11y_state_rule_revisions SET name='' WHERE rule_id=$1",
                        &[&bad],
                    )
                    .await
                    .unwrap();
            }
            _ => {
                client
                    .execute(
                        "UPDATE o11y_state_sink_revisions SET payload=$2 WHERE sink_id=$1",
                        &[&bad_sink.sink.snapshot.reference.id.0, &b"{".to_vec()],
                    )
                    .await
                    .unwrap();
            }
        }
        let directory = database.rule_directory();
        let first = directory.claim_due(&[]).await;
        if kind == "evaluation" {
            let claim = first.unwrap().unwrap();
            assert_eq!(claim.rule.id, bad);
            assert_eq!(
                directory
                    .finalize(
                        &claim,
                        EvaluationOutcome::Failure(EvaluationFailure::Unavailable)
                    )
                    .await,
                Err(DomainError::Unavailable)
            );
        } else {
            assert!(matches!(first, Err(DomainError::Unavailable)));
        }
        let separate = PostgresSinkDatabase::open(db.client().await)
            .await
            .unwrap()
            .rule_directory();
        let next = separate.claim_due(&[]).await.unwrap().unwrap();
        assert_eq!(next.rule.id, healthy);
        let row=client.query_one("SELECT lease_until_ms>floor(extract(epoch FROM clock_timestamp())*1000)::bigint,next_evaluation_at_ms FROM o11y_state_rules WHERE rule_id=$1",&[&bad]).await.unwrap();
        assert!(row.get::<_, bool>(0));
    }
}
