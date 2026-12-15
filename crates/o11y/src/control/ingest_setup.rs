//! A sink's Table folds, proposed as Spiral Actions for the user to approve.
//!
//! An installation cannot create Task Triggers, so the app proposes each Table's fold and
//! maintenance Automations through Spiral Actions and the user approves them in Studio, where
//! Spiral creates them with the user's own authority. Spiral names the Automations after the
//! Table, so approving a Table again keeps the ones it has. Intake writes a Table through ingest
//! segments only once an approved request has reported its fold (`DynamicPublisher`).
//!
//! Actions accepts only an installation caller, so these two routes are the interactive paths
//! that use installation authority. Each first checks the delegated user's current access to
//! the sink; the proposal itself changes nothing until the user approves it.
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use o11y_api::objects::{
    IngestProposal, IngestRequest, IngestRequestStatus, O11yError, SinkId, SinkIngest,
    SinkProjectChoice, TableFold as WireTableFold,
};
use o11y_model::{ClientId, Signal, TableId};
use o11y_state::{IngestOutcome, IngestRequestRecord, NamedSink, PostgresSinkStore, TableFold};
use ring::digest::{SHA256, digest};
use spiral::resources::actions::{
    ActionCompleted, ActionOutcome, ActionRequest, ActionStepOutput, ActionsError,
    CreateActionRequest, ProposeCreateProjectStep, ProposeTableIngestStep, ProposedActionStep,
    ProposedStepOperation,
};
use spiral_contract::auth::AuthHeader;
use spiral_contract::call::CallError;
use uuid::Uuid;

use super::{ControlPlane, ControlResult, auth_error, configuration, state_error, unavailable};

/// Recommended schedule for each new sink Table. Studio reviews the effective intervals.
const SUGGESTED_MAINTENANCE_SECONDS: u32 = 60 * 60;
const REASON: &str = "Keep this sink’s Tables up to date.";
/// The browser page Studio offers after the request ends; it opens the sink named by `state`.
const RETURN_PATH: &str = "/ingest-setup";
/// A rejected request answers its key with the same rejection, so each proposal after one
/// uses the next attempt's key. Two rounds cover a rejection the app had not yet observed.
const PROPOSAL_ROUNDS: usize = 2;

/// Spiral Action requests made with an installation's own authority.
#[async_trait]
pub trait InstallationActions: Send + Sync {
    async fn create_action_request(
        &self,
        installation: &ClientId,
        request: CreateActionRequest,
    ) -> Result<ActionRequest, CallError<ActionsError>>;

    async fn get_action_request(
        &self,
        installation: &ClientId,
        request_id: Uuid,
    ) -> Result<ActionRequest, CallError<ActionsError>>;
}

/// Where proposals are sent, and the browser origin Studio returns the user to.
pub(super) struct IngestSetup {
    pub(super) actions: Arc<dyn InstallationActions>,
    pub(super) browser_origin: String,
}

/// One sink Table without a recorded fold.
struct ProposedTable {
    step_id: &'static str,
    project_id: String,
    table_id: TableId,
}

impl ControlPlane {
    pub(super) fn ingest_setup(&self) -> ControlResult<&IngestSetup> {
        self.ingest_setup.as_ref().ok_or_else(unavailable)
    }

    /// A repeat POST retrieves the same installation-scoped Action, including its terminal
    /// receipt. Never fetch an arbitrary request ID or trust a Project named by a redirect.
    pub(super) async fn choose_sink_project_inner(
        &self,
        auth: AuthHeader,
        attempt_id: Uuid,
    ) -> ControlResult<SinkProjectChoice> {
        if attempt_id.is_nil() {
            return Err(super::invalid());
        }
        let context = self.context(&auth).await?;
        let scope = context.require_installation().map_err(auth_error)?;
        let setup = self.ingest_setup()?;
        let origin = setup.browser_origin.trim_end_matches('/');
        let binding = format!("{}:{attempt_id}", context.user_id());
        let key = super::hex_id(digest(&SHA256, binding.as_bytes()).as_ref());
        let request = CreateActionRequest {
            idempotency_key: format!("o11y-project-{key}"),
            steps: vec![ProposedActionStep {
                id: "destination".into(),
                operation: ProposedStepOperation::CreateProject(ProposeCreateProjectStep {
                    allow_existing: Some(true),
                    suggested_id_prefix: Some("observability".into()),
                    suggested_description: None,
                }),
            }],
            state: Some(attempt_id.to_string()),
            reason: Some("Choose where to store this sink’s logs.".into()),
            return_uri: origin
                .starts_with("https://")
                .then(|| format!("{origin}/setup")),
        };
        let response = setup
            .actions
            .create_action_request(&scope.installation_id, request)
            .await
            .map_err(proposal_error)?;
        let mut choice = SinkProjectChoice {
            request_id: response.id,
            studio_url: None,
            project_id: None,
            rejected: false,
        };
        match response.outcome {
            None => choice.studio_url = response.interaction.map(|link| link.studio_url),
            // A failed Project step ends the choice as a decline does: the user chooses again.
            Some(ActionOutcome::Rejected(_) | ActionOutcome::Failed(_)) => choice.rejected = true,
            Some(ActionOutcome::Completed(completed)) => {
                if completed.outputs.len() != 1 {
                    return Err(unavailable());
                }
                let project_id = match completed.outputs.get("destination") {
                    Some(ActionStepOutput::PickedProject(p)) => &p.project_id,
                    Some(ActionStepOutput::Project(p)) => &p.project_id,
                    _ => return Err(unavailable()),
                };
                // Require fresh delegated visibility even when replaying an installation receipt.
                context
                    .client()
                    .map_err(auth_error)?
                    .project(project_id)
                    .map_err(|_| super::not_found())?
                    .branch("main")
                    .await
                    .map_err(super::sdk_error)?;
                choice.project_id = Some(project_id.clone());
            }
            Some(ActionOutcome::Unknown { tag, .. }) => {
                tracing::warn!(request_id = %response.id, tag, "unknown Action outcome");
                return Err(unavailable());
            }
        }
        Ok(choice)
    }

    pub(super) async fn get_sink_ingest_inner(
        &self,
        auth: AuthHeader,
        id: SinkId,
    ) -> ControlResult<SinkIngest> {
        let context = self.context(&auth).await?;
        let (named, _) = self.load(&context, id.clone()).await?;
        let scope = context.require_installation().map_err(auth_error)?;
        let store = self.database.installation(scope.clone());
        let latest = match store
            .latest_ingest_request(&id)
            .await
            .map_err(state_error)?
        {
            Some(record) if record.outcome.is_none() => {
                let status = match self.ingest_setup() {
                    Ok(setup) => {
                        reconcile(setup, &store, &named, &scope.installation_id, &record).await
                    }
                    Err(error) => Err(error),
                };
                // The recorded folds stay readable while Spiral's answer is unavailable.
                let status = status.unwrap_or_else(|error| {
                    tracing::warn!(request_id = %record.request_id, ?error, "Action request outcome unavailable");
                    IngestRequestStatus::Pending
                });
                Some(IngestRequest {
                    id: record.request_id,
                    status,
                })
            }
            Some(record) => Some(IngestRequest {
                id: record.request_id,
                status: wire_status(&record),
            }),
            None => None,
        };
        let tables = sink_tables(&named)?;
        let folds = store
            .table_folds(&id)
            .await
            .map_err(state_error)?
            .into_iter()
            .filter(|fold| tables.iter().any(|table| table.table_id == fold.table_id))
            .map(|fold| WireTableFold {
                table_id: fold.table_id.0,
                fold_trigger_id: fold.fold_trigger_id,
                maintenance_trigger_id: fold.maintenance_trigger_id,
                recorded_at: (fold.recorded_at_ms as u64).into(),
            })
            .collect();
        Ok(SinkIngest {
            folds,
            latest_request: latest,
        })
    }

    pub(super) async fn propose_sink_ingest_inner(
        &self,
        auth: AuthHeader,
        id: SinkId,
    ) -> ControlResult<IngestProposal> {
        let context = self.context(&auth).await?;
        let (named, tables) = self.load(&context, id.clone()).await?;
        self.authorize_write(&context, &tables).await?;
        let setup = self.ingest_setup()?;
        let scope = context.require_installation().map_err(auth_error)?;
        let store = self.database.installation(scope.clone());
        let folds = store.table_folds(&id).await.map_err(state_error)?;
        let mut missing: Vec<ProposedTable> = sink_tables(&named)?
            .into_iter()
            .filter(|table| !folds.iter().any(|fold| fold.table_id == table.table_id))
            .collect();
        if missing.is_empty() {
            return Err(O11yError::Conflict {});
        }
        missing.sort_by_key(|table| table.table_id.0);
        let table_ids: Vec<TableId> = missing.iter().map(|table| table.table_id.clone()).collect();
        for _ in 0..PROPOSAL_ROUNDS {
            let attempt = store
                .rejected_ingest_requests(&id, &table_ids)
                .await
                .map_err(state_error)?;
            let request = proposal(&id, &missing, attempt, &setup.browser_origin);
            let idempotency_key = request.idempotency_key.clone();
            let response = setup
                .actions
                .create_action_request(&scope.installation_id, request)
                .await
                .map_err(proposal_error)?;
            let record = IngestRequestRecord {
                request_id: response.id,
                sink_id: id.clone(),
                idempotency_key,
                table_ids: table_ids.clone(),
                created_at_ms: now_ms(),
                outcome: None,
            };
            store
                .record_ingest_request(&record)
                .await
                .map_err(state_error)?;
            let status = match response.outcome {
                None => {
                    return Ok(IngestProposal {
                        request: IngestRequest {
                            id: response.id,
                            status: IngestRequestStatus::Pending,
                        },
                        studio_url: response.interaction.map(|link| link.studio_url),
                    });
                }
                Some(outcome) => record_outcome(&store, &named, &record, outcome).await?,
            };
            if status != IngestRequestStatus::Rejected {
                return Ok(IngestProposal {
                    request: IngestRequest {
                        id: response.id,
                        status,
                    },
                    studio_url: None,
                });
            }
        }
        Err(unavailable())
    }
}

/// The sink's signal Tables and the step IDs that propose them.
fn sink_tables(named: &NamedSink) -> ControlResult<Vec<ProposedTable>> {
    named
        .sink
        .snapshot
        .destinations
        .iter()
        .map(|destination| {
            let (binding, _) = configuration(named, destination.signal.clone())?;
            let step_id = match destination.signal {
                Signal::Logs => "logs",
                Signal::Traces => "traces",
                Signal::Metrics => "metrics",
                _ => return Err(unavailable()),
            };
            Ok(ProposedTable {
                step_id,
                project_id: binding.project_id.clone(),
                table_id: destination.table_id.clone(),
            })
        })
        .collect()
}

/// The request for `tables`. Its key hashes everything it proposes and the attempt, so a retry
/// returns the same request and a changed proposal never conflicts with an earlier one.
fn proposal(
    sink: &SinkId,
    tables: &[ProposedTable],
    attempt: u64,
    browser_origin: &str,
) -> CreateActionRequest {
    let mut request = CreateActionRequest {
        steps: tables
            .iter()
            .map(|table| ProposedActionStep {
                id: table.step_id.to_owned(),
                operation: ProposedStepOperation::ScheduleTableIngest(ProposeTableIngestStep {
                    project_id: table.project_id.clone(),
                    table_id: table.table_id.0,
                    suggested_maintenance_interval_seconds: Some(SUGGESTED_MAINTENANCE_SECONDS),
                }),
            })
            .collect(),
        idempotency_key: String::new(),
        state: Some(sink.0.to_string()),
        reason: Some(REASON.to_owned()),
        // Studio returns only to HTTPS pages.
        return_uri: browser_origin
            .starts_with("https://")
            .then(|| format!("{}{RETURN_PATH}", browser_origin.trim_end_matches('/'))),
    };
    let mut content = serde_json::to_vec(&request).unwrap_or_default();
    content.extend_from_slice(&attempt.to_be_bytes());
    let hash = digest(&SHA256, &content);
    request.idempotency_key = format!(
        "o11y-ingest-{}",
        hash.as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    request
}

/// Read a pending request's outcome from Spiral and record it.
async fn reconcile(
    setup: &IngestSetup,
    store: &PostgresSinkStore,
    named: &NamedSink,
    installation: &ClientId,
    record: &IngestRequestRecord,
) -> ControlResult<IngestRequestStatus> {
    match setup
        .actions
        .get_action_request(installation, record.request_id)
        .await
    {
        Ok(response) => match response.outcome {
            None => Ok(IngestRequestStatus::Pending),
            Some(outcome) => record_outcome(store, named, record, outcome).await,
        },
        // Spiral no longer retains the request, so it can never complete.
        Err(CallError::Service(failure))
            if matches!(failure.declared(), Some(ActionsError::ActionNotFound {})) =>
        {
            store
                .reject_ingest_request(record.request_id)
                .await
                .map_err(state_error)?;
            Ok(IngestRequestStatus::Rejected)
        }
        Err(_) => Err(unavailable()),
    }
}

async fn record_outcome(
    store: &PostgresSinkStore,
    named: &NamedSink,
    record: &IngestRequestRecord,
    outcome: ActionOutcome,
) -> ControlResult<IngestRequestStatus> {
    match outcome {
        ActionOutcome::Completed(completed) => {
            let folds = reported_folds(named, record, &completed)?;
            store
                .complete_ingest_request(record.request_id, &folds)
                .await
                .map_err(state_error)?;
            Ok(IngestRequestStatus::Completed)
        }
        // The status reports a failed step as rejected, as its contract documents.
        ActionOutcome::Rejected(_) | ActionOutcome::Failed(_) => {
            store
                .reject_ingest_request(record.request_id)
                .await
                .map_err(state_error)?;
            Ok(IngestRequestStatus::Rejected)
        }
        ActionOutcome::Unknown { tag, .. } => {
            tracing::warn!(request_id = %record.request_id, tag, "unknown Action outcome");
            Err(unavailable())
        }
    }
}

/// The folds a completed request reported for Tables it proposed that are still this sink's
/// Tables in the same Project. Any other output is ignored.
fn reported_folds(
    named: &NamedSink,
    record: &IngestRequestRecord,
    completed: &ActionCompleted,
) -> ControlResult<Vec<TableFold>> {
    let tables = sink_tables(named)?;
    let recorded_at_ms = now_ms();
    Ok(completed
        .outputs
        .values()
        .filter_map(|output| match output {
            ActionStepOutput::TableIngest(result) => Some(result),
            _ => None,
        })
        .filter(|result| {
            record.table_ids.iter().any(|id| id.0 == result.table_id)
                && tables.iter().any(|table| {
                    table.table_id.0 == result.table_id && table.project_id == result.project_id
                })
        })
        .map(|result| TableFold {
            table_id: TableId(result.table_id),
            request_id: record.request_id,
            fold_trigger_id: result.fold_trigger_id,
            maintenance_trigger_id: result.maintenance_trigger_id,
            recorded_at_ms,
        })
        .collect())
}

fn wire_status(record: &IngestRequestRecord) -> IngestRequestStatus {
    match record.outcome {
        None => IngestRequestStatus::Pending,
        Some(IngestOutcome::Completed) => IngestRequestStatus::Completed,
        Some(IngestOutcome::Rejected) => IngestRequestStatus::Rejected,
    }
}

/// Spiral refuses a proposal whose Project the installation does not reach or whose Table it
/// cannot see.
pub(super) fn proposal_error(error: CallError<ActionsError>) -> O11yError {
    match &error {
        CallError::Service(failure) => match failure.declared() {
            Some(
                ActionsError::InvalidActionInputs {} | ActionsError::ActionInstallationRequired {},
            ) => O11yError::IngestSetupRefused {},
            Some(ActionsError::ActionIdempotencyConflict {}) => O11yError::Conflict {},
            _ => unavailable(),
        },
        _ => unavailable(),
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}
