//! Ingest setup through Spiral Actions, with a fake Actions service and the generated client.
use std::collections::{BTreeMap, HashMap, VecDeque};

use o11y_api::objects::IngestRequestStatus;
use parking_lot::Mutex;
use spiral::resources::actions::{
    ActionCompleted, ActionInteraction, ActionOutcome, ActionRequest, ActionStepOutput,
    ActionsError, CreateActionRequest, Empty, ProposedStepOperation, ScheduleTableIngestV1Result,
};

use super::*;

/// Answers each idempotency key with one request ID, and each new request with the next queued
/// outcome; reads answer with `read_outcome`.
#[derive(Default)]
pub(crate) struct FakeActions {
    pub(super) proposed: Mutex<Vec<CreateActionRequest>>,
    requests: Mutex<HashMap<String, Uuid>>,
    pub(super) create_outcomes: Mutex<VecDeque<Option<ActionOutcome>>>,
    read_outcome: Mutex<Option<ActionOutcome>>,
}

#[async_trait]
impl InstallationActions for FakeActions {
    async fn create_action_request(
        &self,
        installation: &ClientId,
        request: CreateActionRequest,
    ) -> Result<ActionRequest, CallError<ActionsError>> {
        assert_eq!(installation, &scope().installation_id);
        let id = *self
            .requests
            .lock()
            .entry(request.idempotency_key.clone())
            .or_insert_with(Uuid::new_v4);
        self.proposed.lock().push(request);
        Ok(ActionRequest {
            id,
            interaction: Some(ActionInteraction {
                studio_url: format!("https://studio.example/actions/{id}"),
                expires_at: "2026-12-15T00:00:00Z".into(),
            }),
            outcome: self.create_outcomes.lock().pop_front().flatten(),
        })
    }

    async fn get_action_request(
        &self,
        installation: &ClientId,
        request_id: Uuid,
    ) -> Result<ActionRequest, CallError<ActionsError>> {
        assert_eq!(installation, &scope().installation_id);
        if !self.requests.lock().values().any(|id| *id == request_id) {
            return Err(ActionsError::ActionNotFound {}.into());
        }
        Ok(ActionRequest {
            id: request_id,
            interaction: None,
            outcome: self.read_outcome.lock().clone(),
        })
    }
}

#[tokio::test]
async fn project_choice_resumes_only_the_callers_proposal_and_accepts_either_receipt() {
    use spiral::resources::actions::{CreateProjectV1Result, PickedProject};
    let fixture = Fixture::new().await;
    let id = Uuid::new_v4();
    let choose = |actor| fixture.client.choose_sink_project(auth(actor), id);
    let first = choose("delegate-a").await.unwrap();
    assert!(first.studio_url.is_some());
    assert_eq!(first.project_id, None);
    assert_ne!(
        choose("delegate-b").await.unwrap().request_id,
        first.request_id
    );
    {
        let calls = fixture.actions.proposed.lock();
        let call = &calls[0];
        assert_eq!(
            call.return_uri.as_deref(),
            Some("https://o11y.example/setup")
        );
        assert_eq!(call.state, Some(id.to_string()));
        let ProposedStepOperation::CreateProject(input) = &call.steps[0].operation else {
            panic!("createProject")
        };
        assert_eq!(input.allow_existing, Some(true));
    }
    for output in [
        ActionStepOutput::PickedProject(PickedProject {
            project_id: PROJECT.into(),
        }),
        ActionStepOutput::Project(CreateProjectV1Result {
            project_id: PROJECT.into(),
            managed_worker_provider_id: "workers".into(),
        }),
    ] {
        fixture
            .actions
            .create_outcomes
            .lock()
            .push_back(Some(ActionOutcome::Completed(ActionCompleted {
                outputs: BTreeMap::from([("destination".to_owned(), output)]),
            })));
        let choice = choose("delegate-a").await.unwrap();
        assert_eq!(choice.request_id, first.request_id);
        assert_eq!(choice.project_id.as_deref(), Some(PROJECT));
        assert!(choice.studio_url.is_none());
    }
    fixture
        .actions
        .create_outcomes
        .lock()
        .push_back(Some(ActionOutcome::Rejected(Empty {})));
    assert!(choose("delegate-a").await.unwrap().rejected);
    fixture
        .actions
        .create_outcomes
        .lock()
        .push_back(Some(ActionOutcome::Completed(ActionCompleted {
            outputs: BTreeMap::new(),
        })));
    assert!(choose("delegate-a").await.is_err());
}

#[tokio::test]
async fn approved_requests_record_folds_for_the_sinks_proposed_tables_only() {
    let fixture = Fixture::new().await;
    let sink = fixture.named[1].clone();
    let id = sink.sink.snapshot.reference.id.clone();
    let table = sink.sink.snapshot.destinations[0].table_id.clone();
    // The user can neither see nor write another sink, and no proposal is made for them.
    assert_eq!(
        error_status(
            fixture
                .client
                .propose_sink_ingest(auth("delegate-b"), id.clone())
                .await
        ),
        404
    );
    assert!(fixture.actions.proposed.lock().is_empty());

    // A declined request is answered with the same rejection under its key, so the proposal
    // moves on to the next attempt's key.
    fixture
        .actions
        .create_outcomes
        .lock()
        .push_back(Some(ActionOutcome::Rejected(Empty {})));
    let proposal = fixture
        .client
        .propose_sink_ingest(auth("delegate-a"), id.clone())
        .await
        .unwrap();
    assert_eq!(proposal.request.status, IngestRequestStatus::Pending);
    let retried = fixture
        .client
        .propose_sink_ingest(auth("delegate-a"), id.clone())
        .await
        .unwrap();
    assert_eq!(retried.request.id, proposal.request.id);
    assert_eq!(
        retried.studio_url.as_deref(),
        Some(format!("https://studio.example/actions/{}", proposal.request.id).as_str())
    );
    {
        let proposed = fixture.actions.proposed.lock();
        assert_eq!(proposed.len(), 3);
        assert_ne!(proposed[0].idempotency_key, proposed[1].idempotency_key);
        assert_eq!(proposed[1].idempotency_key, proposed[2].idempotency_key);
        assert!(proposed[1].idempotency_key.len() <= 128);
        assert_eq!(
            proposed[1].state.as_deref(),
            Some(id.0.to_string().as_str())
        );
        assert_eq!(
            proposed[1].return_uri.as_deref(),
            Some("https://o11y.example/ingest-setup")
        );
        let [step] = proposed[1].steps.as_slice() else {
            panic!("one step per Table without a fold");
        };
        let ProposedStepOperation::ScheduleTableIngest(input) = &step.operation else {
            panic!("a table ingest step");
        };
        assert_eq!(input.suggested_maintenance_interval_seconds, Some(3600));
        assert_eq!(
            (input.project_id.as_str(), input.table_id),
            (PROJECT, table.0)
        );
    }

    // Spiral's outputs for Tables the request did not propose are not recorded.
    let result = |table_id| ScheduleTableIngestV1Result {
        project_id: PROJECT.into(),
        branch_id: fixture.branch.0,
        table_id,
        fold_trigger_id: Uuid::new_v4(),
        maintenance_trigger_id: Uuid::new_v4(),
    };
    let reported = result(table.0);
    let foreign = fixture.named[2].sink.snapshot.destinations[0]
        .table_id
        .clone();
    *fixture.actions.read_outcome.lock() = Some(ActionOutcome::Completed(ActionCompleted {
        outputs: BTreeMap::from([
            (
                "logs".into(),
                ActionStepOutput::TableIngest(reported.clone()),
            ),
            (
                "other".into(),
                ActionStepOutput::TableIngest(result(foreign.0)),
            ),
        ]),
    }));
    let ingest = fixture
        .client
        .get_sink_ingest(auth("delegate-a"), id.clone())
        .await
        .unwrap();
    assert_eq!(
        ingest
            .latest_request
            .map(|request| (request.id, request.status)),
        Some((proposal.request.id, IngestRequestStatus::Completed))
    );
    let [fold] = ingest.folds.as_slice() else {
        panic!("one recorded fold");
    };
    assert_eq!(
        (
            fold.table_id,
            fold.fold_trigger_id,
            fold.maintenance_trigger_id
        ),
        (
            table.0,
            reported.fold_trigger_id,
            reported.maintenance_trigger_id
        )
    );
    let directory = fixture.db.directory();
    assert!(directory.has_table_fold(&table).await.unwrap());
    assert!(!directory.has_table_fold(&foreign).await.unwrap());

    // Every Table of the sink has a fold, so there is nothing left to propose.
    assert_eq!(
        error_status(
            fixture
                .client
                .propose_sink_ingest(auth("delegate-a"), id)
                .await
        ),
        409
    );
}

#[tokio::test]
async fn project_sink_setup_refuses_a_bad_suggestion_before_reaching_spiral() {
    use o11y_api::objects::{ProducerTrust, SinkSetupRequest};
    let fixture = Fixture::new().await;
    let request = SinkSetupRequest {
        suggested_trust: Some(ProducerTrust {
            issuer: "http://issuer.example".into(),
            conditions: vec![],
            audience: None,
        }),
        note: None,
        project_id: None,
    };
    let result = fixture
        .client
        .set_up_project_sink(auth("delegate-a"), Uuid::new_v4(), request)
        .await;
    assert_eq!(error_status(result), 400);
    assert!(fixture.actions.proposed.lock().is_empty());
}
