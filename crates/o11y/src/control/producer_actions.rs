//! Sink-scoped producer provisioning through Spiral's Actions service.
use std::sync::Arc;

use o11y_api::objects::{
    CollectorProducerCompletion, CollectorProducerInteraction, CompleteCollectorProducerRequest,
    O11yError, SinkId, StartCollectorProducerRequest,
};
use o11y_model::WorkloadId;
use serde_json::Value;
use spiral::api::actions::{
    ActionDefinitionRef, ActionOutcome, ActionRequest, ActionsError, AddWorkloadAudienceV1Inputs,
    AddWorkloadAudienceV1Result, CreateActionRequest,
};
use spiral_contract::auth::AuthHeader;
use spiral_contract::call::CallError;
use spiral_contract::strict::Strict;
use uuid::Uuid;

use super::{
    ControlPlane, ControlResult, auth_error, invalid, not_found, state_error, to_wire, unavailable,
    validate_input,
};
use crate::runtime::InstallationClients;

pub(super) struct ProducerActions {
    origin: String,
    clients: Arc<InstallationClients>,
}

impl ProducerActions {
    fn audience(&self, sink_id: &SinkId) -> String {
        format!("{}/sinks/{}", self.origin, sink_id.0)
    }
}

impl ControlPlane {
    pub(crate) fn with_producer_actions(
        mut self,
        origin: String,
        clients: Arc<InstallationClients>,
    ) -> Self {
        self.producer_actions = Some(ProducerActions { origin, clients });
        self
    }

    pub(super) async fn start_collector_producer_inner(
        &self,
        auth: AuthHeader,
        sink_id: SinkId,
        request: StartCollectorProducerRequest,
    ) -> ControlResult<CollectorProducerInteraction> {
        let mut context = self.context(&auth).await?;
        let (named, tables) = self.load(&context, sink_id.clone()).await?;
        self.authorize_write(&context, &tables).await?;
        context.admit_sink(&named.sink.snapshot.reference.id)?;
        let actions = self.producer_actions.as_ref().ok_or_else(unavailable)?;
        let installation = context.require_installation().map_err(auth_error)?;
        let client = actions
            .clients
            .client(&installation.installation_id)
            .map_err(|_| unavailable())?;
        let definition = producer_definition();
        client
            .actions()
            .get_action_definition(definition.id.clone(), definition.version)
            .await
            .map_err(|_| unavailable())?;
        let state = request.state.to_string();
        let inputs = serde_json::to_value(AddWorkloadAudienceV1Inputs {
            audience: actions.audience(&sink_id),
        })
        .and_then(serde_json::from_value)
        .map_err(|_| unavailable())?;
        let response = client
            .actions()
            .create_action_request(CreateActionRequest {
                definition,
                inputs,
                idempotency_key: format!("o11y-collector/{}/{state}", sink_id.0),
                state: Some(state),
                reason: Some(
                    "Allow an OpenTelemetry Collector to send telemetry to this sink.".to_owned(),
                ),
            })
            .await
            .map_err(action_error)?;
        let interaction = response.interaction.ok_or(O11yError::Conflict {})?;
        Ok(CollectorProducerInteraction {
            request_id: response.id,
            studio_url: interaction.studio_url,
            expires_at: interaction.expires_at,
        })
    }

    pub(super) async fn complete_collector_producer_inner(
        &self,
        auth: AuthHeader,
        sink_id: SinkId,
        request_id: Uuid,
        request: CompleteCollectorProducerRequest,
    ) -> ControlResult<CollectorProducerCompletion> {
        let mut context = self.context(&auth).await?;
        let (mut named, tables) = self.load(&context, sink_id.clone()).await?;
        self.authorize_write(&context, &tables).await?;
        context.admit_sink(&named.sink.snapshot.reference.id)?;
        let actions = self.producer_actions.as_ref().ok_or_else(unavailable)?;
        let installation = context.require_installation().map_err(auth_error)?;
        let client = actions
            .clients
            .client(&installation.installation_id)
            .map_err(|_| unavailable())?;
        let response = client
            .actions()
            .get_action_request(request_id)
            .await
            .map_err(action_error)?;
        let result = producer_receipt(response, request_id, &actions.audience(&sink_id))?;
        let workload = WorkloadId::from(result.workload_id.clone());
        if !named.sink.snapshot.allowed_producer_ids.contains(&workload) {
            if named.sink.snapshot.reference.revision != request.expected_revision {
                return Err(O11yError::Conflict {});
            }
            named.sink.snapshot.allowed_producer_ids.push(workload);
            let producers = named
                .sink
                .snapshot
                .allowed_producer_ids
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>();
            validate_input(&named.name, &producers)?;
            named = self
                .database
                .installation(installation.clone())
                .replace(named)
                .await
                .map_err(state_error)?;
        }
        Ok(CollectorProducerCompletion {
            sink: to_wire(named)?,
            workload_id: result.workload_id,
        })
    }
}

fn producer_definition() -> ActionDefinitionRef {
    ActionDefinitionRef {
        id: "workloads.add_audience".to_owned(),
        version: 1,
    }
}

fn producer_receipt(
    request: ActionRequest,
    id: Uuid,
    audience: &str,
) -> ControlResult<AddWorkloadAudienceV1Result> {
    if request.id != id || request.definition != producer_definition() {
        return Err(not_found());
    }
    // An incomplete or unsuccessful request has no receipt that can prove its sink.
    let Some(ActionOutcome::Succeeded(outcome)) = request.outcome else {
        return Err(not_found());
    };
    let Strict(result) = serde_json::from_value::<Strict<AddWorkloadAudienceV1Result>>(
        Value::Object(outcome.result.into_iter().collect()),
    )
    .map_err(|_| unavailable())?;
    if result.audience != audience {
        return Err(not_found());
    }
    if result.project_id.is_empty() {
        return Err(invalid());
    }
    Ok(result)
}

fn action_error(error: CallError<ActionsError>) -> O11yError {
    match error {
        CallError::Service(failure) if failure.status() == 404 => not_found(),
        CallError::Service(failure) if failure.status() == 409 => O11yError::Conflict {},
        _ => unavailable(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;
    use spiral::api::actions::ActionSucceeded;

    use super::*;

    #[test]
    fn only_a_successful_receipt_for_the_exact_sink_and_action_is_usable() {
        let request_id = Uuid::new_v4();
        let first = "https://o11y.example/sinks/00000000-0000-4000-8000-000000000001";
        let second = "https://o11y.example/sinks/00000000-0000-4000-8000-000000000002";
        let receipt = |audience, workload| ActionRequest {
            id: request_id,
            definition: producer_definition(),
            interaction: None,
            outcome: Some(ActionOutcome::Succeeded(ActionSucceeded {
                result: BTreeMap::from([
                    ("projectId".to_owned(), json!("project-1")),
                    ("workloadId".to_owned(), json!(workload)),
                    ("audience".to_owned(), json!(audience)),
                ]),
            })),
        };
        assert_eq!(
            producer_receipt(receipt(first, "work_first"), request_id, first)
                .unwrap()
                .workload_id,
            "work_first",
        );
        assert_eq!(
            producer_receipt(receipt(second, "work_second"), request_id, second)
                .unwrap()
                .workload_id,
            "work_second",
        );
        assert!(matches!(
            producer_receipt(receipt(first, "work_first"), request_id, second),
            Err(O11yError::NotFound {})
        ));
        assert!(matches!(
            producer_receipt(receipt(first, "work_first"), Uuid::new_v4(), first),
            Err(O11yError::NotFound {})
        ));
        let mut pending = receipt(first, "work_first");
        pending.outcome = None;
        assert!(matches!(
            producer_receipt(pending, request_id, first),
            Err(O11yError::NotFound {})
        ));
        let mut foreign = receipt(first, "work_first");
        foreign.definition.version = 2;
        assert!(matches!(
            producer_receipt(foreign, request_id, first),
            Err(O11yError::NotFound {})
        ));
    }
}
