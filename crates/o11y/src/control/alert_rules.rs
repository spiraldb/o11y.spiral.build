//! Rule storage derives ownership; every operation rechecks the current delegated source.
use std::slice::from_ref;
use std::time::{Duration, Instant};

use o11y_api::objects::{
    AlertCondition as WireCondition, AlertEvaluationFailure as WireFailure,
    AlertEvaluationHealth as WireHealth, AlertEvaluationState as WireState,
    AlertInstance as WireInstance, AlertRule, AlertRuleEvaluationResponse, AlertRuleId,
    AlertRuleRevision, AlertRuleSpec, AlertRulesResponse, AlertSourceProvenance,
    CreateAlertRuleRequest, DeleteAlertRuleRequest, PreviewAlertRuleRequest,
    PreviewAlertRuleResponse, SinkId, UpdateAlertRuleRequest,
};
use o11y_model::{DomainError, Signal, SinkRevision};
use o11y_query::{InstantQuery, QuerySource};
use o11y_rules::{AlertCondition, EvaluationFailure, EvaluationHealth, RuleDefinition, RuleSpec};
use o11y_state::{NamedSink, PostgresRuleStore, RuleStatus};
use o11y_storage::MetricsInputBinding;
use spiral_contract::auth::AuthHeader;
use tokio::time::timeout;

use super::metric_evaluation::{instant_response, query_error, wire_budget};
use super::{
    AdmittedContext, ControlPlane, ControlResult, O11yError, auth_error, configuration,
    domain_error, invalid, not_found, state_error, unavailable,
};

const DEADLINE: Duration = Duration::from_secs(25);

enum RuleAccess {
    Read,
    Write,
}

impl ControlPlane {
    async fn rule_context(
        &self,
        auth: &AuthHeader,
        id: AlertRuleId,
        access: RuleAccess,
    ) -> ControlResult<(
        AdmittedContext,
        PostgresRuleStore,
        RuleDefinition,
        NamedSink,
    )> {
        let mut context = self.context(auth).await?;
        let store = self
            .database
            .installation(context.require_installation().map_err(auth_error)?.clone())
            .rules();
        let rule = store.get(id.0).await.map_err(state_error)?;
        let (named, tables) = self.load(&context, SinkId(rule.sink_id)).await?;
        let (_, destination) = configuration(&named, Signal::Metrics)?;
        if let RuleAccess::Write = access {
            let table = tables
                .iter()
                .find(|table| table.identity().resource_id == destination.table_id.0)
                .ok_or_else(not_found)?;
            self.authorize_write(&context, from_ref(table)).await?;
        }
        context.admit_sink(&named.sink.snapshot.reference.id)?;
        Ok((context, store, rule, named))
    }

    pub(super) async fn create_alert_rule_inner(
        &self,
        auth: AuthHeader,
        id: AlertRuleId,
        request: CreateAlertRuleRequest,
    ) -> ControlResult<AlertRule> {
        timeout(DEADLINE, async {
            let spec = rule_spec(request.spec);
            spec.validate().map_err(|_| invalid())?;
            if id.0.is_nil() {
                return Err(invalid());
            }
            let mut context = self.context(&auth).await?;
            let store = self
                .database
                .installation(context.require_installation().map_err(auth_error)?.clone())
                .rules();
            let (named, tables) = self.load(&context, request.sink_id.clone()).await?;
            let (_, destination) = configuration(&named, Signal::Metrics)?;
            let table = tables
                .iter()
                .find(|table| table.identity().resource_id == destination.table_id.0)
                .ok_or_else(not_found)?;
            self.authorize_write(&context, from_ref(table)).await?;
            // A caller choosing a visible sink cannot use an ID collision to probe a rule
            // attached to another hidden source in this same installation.
            match store.get(id.0).await {
                Ok(existing) if existing.sink_id != request.sink_id.0 => {
                    let (existing_sink, existing_tables) =
                        self.load(&context, SinkId(existing.sink_id)).await?;
                    let (_, existing_destination) = configuration(&existing_sink, Signal::Metrics)?;
                    let existing_table = existing_tables
                        .iter()
                        .find(|table| {
                            table.identity().resource_id == existing_destination.table_id.0
                        })
                        .ok_or_else(not_found)?;
                    self.authorize_write(&context, from_ref(existing_table))
                        .await?;
                }
                Ok(_) | Err(DomainError::NotFound) => {}
                Err(error) => return Err(state_error(error)),
            }
            context.admit_sink(&named.sink.snapshot.reference.id)?;
            let rule = store
                .create(id.0, request.sink_id.0, spec)
                .await
                .map_err(domain_error)?;
            Ok(rule_response(rule))
        })
        .await
        .map_err(|_| O11yError::DeadlineExceeded {})?
    }

    pub(super) async fn get_alert_rule_inner(
        &self,
        auth: AuthHeader,
        id: AlertRuleId,
    ) -> ControlResult<AlertRule> {
        timeout(DEADLINE, async {
            let (_context, _store, rule, _named) =
                self.rule_context(&auth, id, RuleAccess::Read).await?;
            Ok(rule_response(rule))
        })
        .await
        .map_err(|_| O11yError::DeadlineExceeded {})?
    }

    pub(super) async fn update_alert_rule_inner(
        &self,
        auth: AuthHeader,
        id: AlertRuleId,
        request: UpdateAlertRuleRequest,
    ) -> ControlResult<AlertRule> {
        timeout(DEADLINE, async {
            let spec = rule_spec(request.spec);
            spec.validate().map_err(|_| invalid())?;
            let (_context, store, _rule, _named) = self
                .rule_context(&auth, id.clone(), RuleAccess::Write)
                .await?;
            let rule = store
                .replace(id.0, request.expected_revision.0.0, spec)
                .await
                .map_err(domain_error)?;
            Ok(rule_response(rule))
        })
        .await
        .map_err(|_| O11yError::DeadlineExceeded {})?
    }

    pub(super) async fn delete_alert_rule_inner(
        &self,
        auth: AuthHeader,
        id: AlertRuleId,
        request: DeleteAlertRuleRequest,
    ) -> ControlResult<()> {
        timeout(DEADLINE, async {
            let (_context, store, _rule, _named) = self
                .rule_context(&auth, id.clone(), RuleAccess::Write)
                .await?;
            store
                .delete(id.0, request.expected_revision.0.0)
                .await
                .map_err(domain_error)
        })
        .await
        .map_err(|_| O11yError::DeadlineExceeded {})?
    }

    pub(super) async fn list_alert_rules_inner(
        &self,
        auth: AuthHeader,
        id: SinkId,
    ) -> ControlResult<AlertRulesResponse> {
        timeout(DEADLINE, async {
            let mut context = self.context(&auth).await?;
            let (named, _) = self.load(&context, id.clone()).await?;
            configuration(&named, Signal::Metrics)?;
            context.admit_sink(&named.sink.snapshot.reference.id)?;
            let rules = self
                .database
                .installation(context.require_installation().map_err(auth_error)?.clone())
                .rules()
                .list_for_sink(id.0)
                .await
                .map_err(state_error)?;
            Ok(AlertRulesResponse {
                rules: rules.into_iter().map(rule_response).collect(),
            })
        })
        .await
        .map_err(|_| O11yError::DeadlineExceeded {})?
    }

    pub(super) async fn get_alert_rule_evaluation_inner(
        &self,
        auth: AuthHeader,
        id: AlertRuleId,
    ) -> ControlResult<AlertRuleEvaluationResponse> {
        timeout(DEADLINE, async {
            let (_context, store, _rule, _named) = self
                .rule_context(&auth, id.clone(), RuleAccess::Read)
                .await?;
            let status = store.status(id.0).await.map_err(state_error)?;
            Ok(status_response(status))
        })
        .await
        .map_err(|_| O11yError::DeadlineExceeded {})?
    }

    pub(super) async fn preview_alert_rule_inner(
        &self,
        auth: AuthHeader,
        id: AlertRuleId,
        request: PreviewAlertRuleRequest,
    ) -> ControlResult<PreviewAlertRuleResponse> {
        timeout(DEADLINE, async {
            let (context, _store, rule, named) =
                self.rule_context(&auth, id, RuleAccess::Read).await?;
            let (binding, destination) = configuration(&named, Signal::Metrics)?;
            let project = context
                .client()
                .map_err(auth_error)?
                .project(&binding.project_id)
                .map_err(|_| unavailable())?;
            let source = QuerySource {
                branch: binding.branch.clone(),
                path: binding.path.clone(),
                binding: MetricsInputBinding {
                    installation: context.require_installation().map_err(auth_error)?.clone(),
                    sink_id: named.sink.snapshot.reference.id.clone(),
                    table_id: destination.table_id.clone(),
                },
                snapshot: named.sink.snapshot,
            };
            let result = self
                .query_host
                .as_ref()
                .ok_or_else(unavailable)?
                .execute_instant(
                    project,
                    source,
                    InstantQuery {
                        raw_metric_name: rule.spec.metric_name,
                        service_name: rule.spec.service_name,
                        query: rule.spec.query,
                        time_ms: request.time_unix_millis.0,
                        deadline: Instant::now() + Duration::from_secs(20),
                    },
                )
                .await
                .map_err(query_error)?;
            let response = PreviewAlertRuleResponse {
                rule_revision: AlertRuleRevision(rule.revision.into()),
                result: instant_response(result)?,
            };
            wire_budget(&response)?;
            Ok(response)
        })
        .await
        .map_err(|_| O11yError::DeadlineExceeded {})?
    }
}

fn rule_spec(spec: AlertRuleSpec) -> RuleSpec {
    RuleSpec {
        name: spec.name,
        metric_name: spec.metric_name,
        service_name: spec.service_name,
        query: spec.query,
        interval_seconds: spec.interval_seconds,
        for_seconds: spec.for_seconds,
        is_enabled: spec.is_enabled,
    }
}
fn rule_response(rule: RuleDefinition) -> AlertRule {
    AlertRule {
        id: AlertRuleId(rule.id),
        revision: AlertRuleRevision(rule.revision.into()),
        sink_id: SinkId(rule.sink_id),
        spec: AlertRuleSpec {
            name: rule.spec.name,
            metric_name: rule.spec.metric_name,
            service_name: rule.spec.service_name,
            query: rule.spec.query,
            interval_seconds: rule.spec.interval_seconds,
            for_seconds: rule.spec.for_seconds,
            is_enabled: rule.spec.is_enabled,
        },
    }
}
fn failure_response(failure: EvaluationFailure) -> WireFailure {
    match failure {
        EvaluationFailure::Invalid => WireFailure::Invalid,
        EvaluationFailure::NotFound => WireFailure::NotFound,
        EvaluationFailure::Inactive => WireFailure::Inactive,
        EvaluationFailure::Unsupported => WireFailure::Unsupported,
        EvaluationFailure::BudgetExceeded => WireFailure::BudgetExceeded,
        EvaluationFailure::DeadlineExceeded => WireFailure::DeadlineExceeded,
        EvaluationFailure::Unavailable => WireFailure::Unavailable,
        EvaluationFailure::Corrupt => WireFailure::Corrupt,
    }
}
fn status_response(status: RuleStatus) -> AlertRuleEvaluationResponse {
    let evaluation = status.evaluation;
    AlertRuleEvaluationResponse {
        rule_revision: AlertRuleRevision(status.rule_revision.into()),
        next_evaluation_time_unix_millis: status.next_evaluation_at_ms.into(),
        is_evaluating: status.is_evaluating,
        evaluation: WireState {
            evaluation_time_unix_millis: evaluation.evaluation_time_ms.map(Into::into),
            completed_at_unix_millis: evaluation.completed_at_ms.map(Into::into),
            last_success_time_unix_millis: evaluation.last_success_time_ms.map(Into::into),
            missed_evaluations: evaluation.missed_evaluations.into(),
            health: match evaluation.health {
                EvaluationHealth::Never => WireHealth::Never,
                EvaluationHealth::Ok => WireHealth::Ok,
                EvaluationHealth::Error => WireHealth::Error,
            },
            error: evaluation.error.map(failure_response),
            source: evaluation.source.map(|source| AlertSourceProvenance {
                sink_revision: SinkRevision(source.sink_revision.into()),
                table_id: source.table_id,
                version_id: source.version_id,
                protocol_version: source.protocol_version,
                engine: source.engine,
                mapping: source.mapping,
            }),
            warnings: evaluation.warnings,
            infos: evaluation.infos,
            instances: evaluation
                .instances
                .into_iter()
                .map(|instance| WireInstance {
                    labels: instance.labels,
                    condition: match instance.condition {
                        AlertCondition::Pending => WireCondition::Pending,
                        AlertCondition::Firing => WireCondition::Firing,
                        AlertCondition::Resolved => WireCondition::Resolved,
                    },
                    active_since_unix_millis: instance.active_since_ms.into(),
                    firing_since_unix_millis: instance.firing_since_ms.map(Into::into),
                    resolved_at_unix_millis: instance.resolved_at_ms.map(Into::into),
                    last_seen_unix_millis: instance.last_seen_ms.into(),
                    value: instance.value,
                })
                .collect(),
        },
    }
}
