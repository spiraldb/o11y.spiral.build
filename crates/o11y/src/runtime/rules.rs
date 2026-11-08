//! Installation-authorized durable rule jobs. Leases recover crashes; no external effects.
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::{StreamExt, future::BoxFuture, stream::FuturesUnordered};
use o11y_auth::{AdmissionError, InstallationAdmission};
use o11y_model::{ClientId, DomainError, Signal, SinkLifecycle};
use o11y_query::{InstantQuery, QueryError, QueryHost, QuerySource};
use o11y_rules::{
    AlertSample, EvaluationFailure, EvaluationOutcome, SourceProvenance, SuccessEvaluation,
};
use o11y_state::{PostgresRuleDirectory, RuleClaim};
use o11y_storage::MetricsInputBinding;
use spiral::Error as SdkError;
use spiral_contract::call::CallError;
use tokio::time::{sleep_until, timeout, timeout_at};

use super::{DynamicInstallationAdmission, InstallationClients};

const CLAIM_WAIT: Duration = Duration::from_secs(2);
const JOB_WAIT: Duration = Duration::from_secs(25);
const FINALIZE_RESERVE: Duration = Duration::from_secs(3);
const POLL_WAIT: Duration = Duration::from_secs(1);

trait Directory: Clone + Send + Sync + 'static {
    fn claim<'a>(
        &'a self,
        busy: &'a [ClientId],
    ) -> BoxFuture<'a, Result<Option<RuleClaim>, DomainError>>;
    fn finish<'a>(
        &'a self,
        claim: &'a RuleClaim,
        outcome: EvaluationOutcome,
    ) -> BoxFuture<'a, Result<(), DomainError>>;
}
impl Directory for PostgresRuleDirectory {
    fn claim<'a>(
        &'a self,
        busy: &'a [ClientId],
    ) -> BoxFuture<'a, Result<Option<RuleClaim>, DomainError>> {
        Box::pin(self.claim_due(busy))
    }
    fn finish<'a>(
        &'a self,
        claim: &'a RuleClaim,
        outcome: EvaluationOutcome,
    ) -> BoxFuture<'a, Result<(), DomainError>> {
        Box::pin(async move { self.finalize(claim, outcome).await.map(|_| ()) })
    }
}
trait Evaluator: Send + Sync + 'static {
    fn evaluate<'a>(
        &'a self,
        claim: &'a RuleClaim,
        deadline: Instant,
    ) -> BoxFuture<'a, Result<SuccessEvaluation, EvaluationFailure>>;
}
struct InstallationEvaluator {
    clients: Arc<InstallationClients>,
    host: QueryHost,
}
impl Evaluator for InstallationEvaluator {
    fn evaluate<'a>(
        &'a self,
        claim: &'a RuleClaim,
        deadline: Instant,
    ) -> BoxFuture<'a, Result<SuccessEvaluation, EvaluationFailure>> {
        Box::pin(async move {
            validate_claim(claim)?;
            let snapshot = &claim.sink.sink.snapshot;
            let permit = DynamicInstallationAdmission(self.clients.clone())
                .current(snapshot)
                .await
                .map_err(admission_error)?;
            if permit.scope != snapshot.installation {
                return Err(EvaluationFailure::NotFound);
            }
            let binding = claim
                .sink
                .binding(&Signal::Metrics)
                .ok_or(EvaluationFailure::NotFound)?;
            binding.validate().map_err(|_| EvaluationFailure::Corrupt)?;
            let destination = snapshot
                .destinations
                .iter()
                .find(|d| d.signal == Signal::Metrics)
                .ok_or(EvaluationFailure::NotFound)?;
            let client = self
                .clients
                .client(&snapshot.installation.installation_id)
                .map_err(|_| EvaluationFailure::Unavailable)?;
            let project = client.project(&binding.project_id).map_err(sdk_error)?;
            let branch = project.branch(&binding.branch).await.map_err(sdk_error)?;
            let table = branch.table(&binding.path).await.map_err(sdk_error)?;
            if table.identity().resource_id != destination.table_id.0 {
                return Err(EvaluationFailure::NotFound);
            }
            let metadata = client
                .tables()
                .get_version(destination.table_id.clone(), table.identity().version_id)
                .await
                .map_err(sdk_error)?;
            if metadata.project_id != binding.project_id {
                return Err(EvaluationFailure::NotFound);
            }
            let result = self
                .host
                .execute_instant(
                    project,
                    QuerySource {
                        branch: binding.branch.clone(),
                        path: binding.path.clone(),
                        binding: MetricsInputBinding {
                            installation: snapshot.installation.clone(),
                            sink_id: snapshot.reference.id.clone(),
                            table_id: destination.table_id.clone(),
                        },
                        snapshot: snapshot.clone(),
                    },
                    InstantQuery {
                        raw_metric_name: claim.rule.spec.metric_name.clone(),
                        service_name: claim.rule.spec.service_name.clone(),
                        query: claim.rule.spec.query.clone(),
                        time_ms: claim.evaluation_time_ms,
                        deadline: deadline.min(Instant::now() + Duration::from_secs(20)),
                    },
                )
                .await
                .map_err(query_error)?;
            if result.table_id != destination.table_id
                || result
                    .vector
                    .iter()
                    .any(|sample| sample.timestamp_ms != claim.evaluation_time_ms)
            {
                return Err(EvaluationFailure::Corrupt);
            }
            Ok(SuccessEvaluation {
                source: SourceProvenance {
                    sink_revision: snapshot.reference.revision.0.0,
                    table_id: result.table_id.0,
                    version_id: result.version_id.0,
                    protocol_version: result.protocol_version,
                    engine: result.engine.into(),
                    mapping: result.mapping.into(),
                },
                samples: result
                    .vector
                    .into_iter()
                    .map(|sample| AlertSample {
                        labels: sample.metric,
                        value: sample.value,
                    })
                    .collect(),
                warnings: result.warnings,
                infos: result.infos,
            })
        })
    }
}
fn validate_claim(claim: &RuleClaim) -> Result<(), EvaluationFailure> {
    claim
        .rule
        .validate()
        .map_err(|_| EvaluationFailure::Invalid)?;
    let snapshot = &claim.sink.sink.snapshot;
    snapshot
        .validate()
        .map_err(|_| EvaluationFailure::Corrupt)?;
    if claim.rule.sink_id != snapshot.reference.id.0 || claim.evaluation_time_ms < 0 {
        return Err(EvaluationFailure::Corrupt);
    }
    if !claim.rule.spec.is_enabled || claim.sink.sink.lifecycle != SinkLifecycle::Active {
        return Err(EvaluationFailure::Inactive);
    }
    Ok(())
}
fn admission_error(error: AdmissionError) -> EvaluationFailure {
    match error {
        AdmissionError::Unauthorized | AdmissionError::NotFound => EvaluationFailure::NotFound,
        AdmissionError::Unavailable | AdmissionError::Configuration => {
            EvaluationFailure::Unavailable
        }
    }
}
fn remote_error<E>(error: &CallError<E>) -> EvaluationFailure {
    let status = match error {
        CallError::Service(value) => Some(value.status()),
        CallError::UnknownRemote(value) => Some(value.status()),
        _ => None,
    };
    match status {
        Some(401 | 403 | 404) => EvaluationFailure::NotFound,
        _ => EvaluationFailure::Unavailable,
    }
}
fn sdk_error(error: SdkError) -> EvaluationFailure {
    match error {
        SdkError::NotFound(_) => EvaluationFailure::NotFound,
        SdkError::Arbor(value) => remote_error(&value),
        SdkError::Catalog(value) => remote_error(&value),
        SdkError::Project(value) => remote_error(&value),
        SdkError::Rejected { status, .. } if matches!(status.as_u16(), 401 | 403 | 404) => {
            EvaluationFailure::NotFound
        }
        _ => EvaluationFailure::Unavailable,
    }
}
fn query_error(error: QueryError) -> EvaluationFailure {
    match error {
        QueryError::Invalid => EvaluationFailure::Invalid,
        QueryError::Unsupported => EvaluationFailure::Unsupported,
        QueryError::NotFound => EvaluationFailure::NotFound,
        QueryError::BudgetExceeded => EvaluationFailure::BudgetExceeded,
        QueryError::Unavailable => EvaluationFailure::Unavailable,
        QueryError::DeadlineExceeded => EvaluationFailure::DeadlineExceeded,
        QueryError::Corrupt => EvaluationFailure::Corrupt,
    }
}

/// Stop claiming on shutdown, then drain bounded jobs while the Tokio runtime stays alive.
/// A separate host keeps background evaluation out of interactive query admission.
pub(super) async fn run(
    directory: PostgresRuleDirectory,
    clients: Arc<InstallationClients>,
    host: QueryHost,
    shutdown: impl Future<Output = ()> + Send,
) {
    run_loop(
        directory,
        Arc::new(InstallationEvaluator { clients, host }),
        shutdown,
    )
    .await;
}

async fn job<D: Directory, E: Evaluator>(
    directory: D,
    evaluator: Arc<E>,
    claim: RuleClaim,
    deadline: Instant,
) {
    let evaluation_deadline = deadline - FINALIZE_RESERVE;
    let outcome = match timeout_at(
        evaluation_deadline.into(),
        evaluator.evaluate(&claim, evaluation_deadline),
    )
    .await
    {
        Ok(Ok(success)) => EvaluationOutcome::Success(success),
        Ok(Err(error)) => EvaluationOutcome::Failure(error),
        Err(_) => EvaluationOutcome::Failure(EvaluationFailure::DeadlineExceeded),
    };
    // No retry inside a lease: uncertain finalization is recovered by the database lease.
    if !matches!(
        timeout_at(deadline.into(), directory.finish(&claim, outcome)).await,
        Ok(Ok(()))
    ) {
        eprintln!("rule finalization unavailable; lease recovery required");
    }
}
async fn run_loop<D: Directory, E: Evaluator>(
    directory: D,
    evaluator: Arc<E>,
    shutdown: impl Future<Output = ()> + Send,
) {
    tokio::pin!(shutdown);
    let mut jobs = FuturesUnordered::<BoxFuture<'static, ClientId>>::new();
    let mut busy = Vec::new();
    let mut next_poll = Instant::now();
    loop {
        tokio::select! {
            biased;
            () = &mut shutdown => break,
            Some(installation) = jobs.next(), if !jobs.is_empty() => {
                busy.retain(|id| id != &installation);
                next_poll = Instant::now();
            }
            () = sleep_until(next_poll.into()), if jobs.len() < 2 => {
                let deadline = Instant::now() + JOB_WAIT;
                let claim = tokio::select! {
                    biased;
                    () = &mut shutdown => break,
                    result = timeout(CLAIM_WAIT, directory.claim(&busy)) => result,
                };
                next_poll = Instant::now() + POLL_WAIT;
                match claim {
                    Ok(Ok(Some(claim))) => {
                        let installation = claim.sink.sink.snapshot.installation.installation_id.clone();
                        if busy.contains(&installation) {
                            eprintln!("rule directory returned busy installation; lease recovery required");
                            continue;
                        }
                        busy.push(installation.clone());
                        let task = tokio::spawn(job(directory.clone(), evaluator.clone(), claim, deadline));
                        jobs.push(Box::pin(async move {
                            if task.await.is_err() { eprintln!("rule job failed; lease recovery required"); }
                            installation
                        }));
                        next_poll = Instant::now();
                    }
                    Ok(Ok(None)) => {}
                    _ => eprintln!("rule claim unavailable"),
                }
            }
        }
    }
    while jobs.next().await.is_some() {}
}

#[cfg(test)]
mod tests;
