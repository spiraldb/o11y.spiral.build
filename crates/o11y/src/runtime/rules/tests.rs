use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};

use o11y_model::{
    ContractVersion, CurrentSink, InstallationScope, OrgId, ProcessingRevision, SignalDestination,
    SinkId, SinkReference, SinkRevision, SinkSnapshot, TableId,
};
use o11y_rules::{RuleDefinition, RuleSpec};
use o11y_state::{NamedSink, TableBinding};
use parking_lot::Mutex;
use tokio::sync::{Notify, oneshot};
use uuid::Uuid;

use super::*;

fn claim(installation: &str) -> RuleClaim {
    let sink_id = Uuid::new_v4();
    RuleClaim {
        rule: RuleDefinition {
            id: Uuid::new_v4(),
            revision: 1,
            sink_id,
            spec: RuleSpec {
                name: "test".into(),
                metric_name: "requests".into(),
                service_name: None,
                query: "requests > 0".into(),
                interval_seconds: 60,
                for_seconds: 0,
                is_enabled: true,
            },
        },
        sink: NamedSink {
            http_column_ids: None,
            name: "test".into(),
            logs_binding: None,
            traces_binding: None,
            metrics_binding: Some(TableBinding {
                project_id: "test-project".into(),
                branch: "main".into(),
                path: "metrics".into(),
            }),
            log_resource_columns: vec![],
            sink: CurrentSink {
                lifecycle: SinkLifecycle::Active,
                snapshot: SinkSnapshot {
                    version: ContractVersion::V1,
                    reference: SinkReference {
                        id: SinkId(sink_id),
                        revision: SinkRevision(1.into()),
                    },
                    installation: InstallationScope {
                        organization_id: OrgId::from("org_test"),
                        installation_id: ClientId::from(installation),
                    },
                    destinations: vec![SignalDestination {
                        signal: Signal::Metrics,
                        table_id: TableId(Uuid::new_v4()),
                        processing: ProcessingRevision {
                            schema: Uuid::new_v4(),
                            processor: Uuid::new_v4(),
                        },
                    }],
                    allowed_producer_ids: vec![],
                },
            },
        },
        lease_token: Uuid::new_v4(),
        evaluation_time_ms: 1_700_000_000_000,
        missed_slots: 0,
    }
}
#[derive(Clone, Default)]
struct FakeDirectory {
    pending: Arc<Mutex<VecDeque<RuleClaim>>>,
    finished: Arc<Mutex<Vec<EvaluationOutcome>>>,
    calls: Arc<AtomicUsize>,
}
impl Directory for FakeDirectory {
    fn claim<'a>(
        &'a self,
        busy: &'a [ClientId],
    ) -> BoxFuture<'a, Result<Option<RuleClaim>, DomainError>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let mut pending = self.pending.lock();
            let index = pending.iter().position(|claim| {
                !busy.contains(&claim.sink.sink.snapshot.installation.installation_id)
            });
            Ok(index.and_then(|index| pending.remove(index)))
        })
    }
    fn finish<'a>(
        &'a self,
        _: &'a RuleClaim,
        outcome: EvaluationOutcome,
    ) -> BoxFuture<'a, Result<(), DomainError>> {
        Box::pin(async move {
            self.finished.lock().push(outcome);
            Ok(())
        })
    }
}
#[derive(Default)]
struct BlockingEvaluator {
    started: Mutex<Vec<ClientId>>,
    release: Notify,
}
impl Evaluator for BlockingEvaluator {
    fn evaluate<'a>(
        &'a self,
        claim: &'a RuleClaim,
        _: Instant,
    ) -> BoxFuture<'a, Result<SuccessEvaluation, EvaluationFailure>> {
        Box::pin(async move {
            self.started.lock().push(
                claim
                    .sink
                    .sink
                    .snapshot
                    .installation
                    .installation_id
                    .clone(),
            );
            self.release.notified().await;
            Err(EvaluationFailure::Unsupported)
        })
    }
}
async fn wait_for(mut predicate: impl FnMut() -> bool) {
    timeout(Duration::from_secs(2), async {
        while !predicate() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn two_installations_progress_but_same_installation_waits_and_shutdown_drains() {
    let directory = FakeDirectory::default();
    directory
        .pending
        .lock()
        .extend([claim("inst_a"), claim("inst_a"), claim("inst_b")]);
    let evaluator = Arc::new(BlockingEvaluator::default());
    let (stop, shutdown) = oneshot::channel();
    let task = tokio::spawn(run_loop(directory.clone(), evaluator.clone(), async {
        let _ = shutdown.await;
    }));
    wait_for(|| evaluator.started.lock().len() == 2).await;
    assert_eq!(
        *evaluator.started.lock(),
        [ClientId::from("inst_a"), ClientId::from("inst_b")]
    );
    assert_eq!(directory.pending.lock().len(), 1);
    stop.send(()).unwrap();
    // Shutdown must not discard running jobs or claim the third job.
    tokio::task::yield_now().await;
    assert!(!task.is_finished());
    evaluator.release.notify_waiters();
    timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(directory.pending.lock().len(), 1);
    assert_eq!(directory.finished.lock().len(), 2);
    assert!(directory.finished.lock().iter().all(|outcome| matches!(
        outcome,
        EvaluationOutcome::Failure(EvaluationFailure::Unsupported)
    )));
}

#[tokio::test]
async fn completed_job_releases_installation_for_next_claim() {
    let directory = FakeDirectory::default();
    directory
        .pending
        .lock()
        .extend([claim("inst_a"), claim("inst_a")]);
    let evaluator = Arc::new(BlockingEvaluator::default());
    let (stop, shutdown) = oneshot::channel();
    let task = tokio::spawn(run_loop(directory.clone(), evaluator.clone(), async {
        let _ = shutdown.await;
    }));
    wait_for(|| evaluator.started.lock().len() == 1).await;
    evaluator.release.notify_one();
    wait_for(|| evaluator.started.lock().len() == 2).await;
    stop.send(()).unwrap();
    evaluator.release.notify_one();
    task.await.unwrap();
    assert_eq!(directory.finished.lock().len(), 2);
}

#[tokio::test]
async fn evaluation_timeout_is_failure_and_still_finalizes() {
    let directory = FakeDirectory::default();
    let evaluator = Arc::new(BlockingEvaluator::default());
    job(
        directory.clone(),
        evaluator,
        claim("inst_a"),
        Instant::now() + FINALIZE_RESERVE + Duration::from_millis(10),
    )
    .await;
    assert!(matches!(
        directory.finished.lock().as_slice(),
        [EvaluationOutcome::Failure(
            EvaluationFailure::DeadlineExceeded
        )]
    ));
}

#[tokio::test]
async fn already_stopped_worker_does_not_claim() {
    let directory = FakeDirectory::default();
    directory.pending.lock().push_back(claim("inst_a"));
    run_loop(
        directory.clone(),
        Arc::new(BlockingEvaluator::default()),
        async {},
    )
    .await;
    assert_eq!(directory.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn rejects_corrupt_binding_and_inactive_claims_before_query_effect() {
    let mut claim = claim("inst_a");
    assert_eq!(validate_claim(&claim), Ok(()));
    claim.sink.sink.lifecycle = SinkLifecycle::Suspended;
    assert_eq!(validate_claim(&claim), Err(EvaluationFailure::Inactive));
    claim.sink.sink.lifecycle = SinkLifecycle::Active;
    claim.rule.sink_id = Uuid::new_v4();
    assert_eq!(validate_claim(&claim), Err(EvaluationFailure::Corrupt));
}

#[test]
fn query_errors_are_not_successful_empty_vectors() {
    for (error, expected) in [
        (QueryError::Invalid, EvaluationFailure::Invalid),
        (QueryError::Unsupported, EvaluationFailure::Unsupported),
        (QueryError::NotFound, EvaluationFailure::NotFound),
        (
            QueryError::BudgetExceeded,
            EvaluationFailure::BudgetExceeded,
        ),
        (QueryError::Unavailable, EvaluationFailure::Unavailable),
        (
            QueryError::DeadlineExceeded,
            EvaluationFailure::DeadlineExceeded,
        ),
        (QueryError::Corrupt, EvaluationFailure::Corrupt),
    ] {
        assert_eq!(query_error(error), expected);
    }
}
