//! Metric alert definitions and deterministic state transitions, without SDK, scheduling,
//! storage or notification authority. Official instant-vector presence drives conditions;
//! errors preserve the previous condition and do not impersonate a successful empty vector.
mod transition;
mod validation;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use transition::apply_evaluation;

pub const MAX_RULES_PER_SINK: usize = 100;
pub const MAX_INSTANCES: usize = 1000;

/// A single explicit raw metric universe and official PromQL vector condition. Validation
/// here is structural; the official evaluator remains responsible for query semantics.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuleSpec {
    pub name: String,
    pub metric_name: String,
    pub service_name: Option<String>,
    pub query: String,
    pub interval_seconds: u32,
    pub for_seconds: u32,
    pub is_enabled: bool,
}
impl RuleSpec {
    pub fn validate(&self) -> Result<(), RuleError> {
        validation::validate_spec(self)
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuleDefinition {
    pub id: Uuid,
    pub revision: u64,
    pub sink_id: Uuid,
    pub spec: RuleSpec,
}
impl RuleDefinition {
    pub fn validate(&self) -> Result<(), RuleError> {
        if self.id.is_nil() || self.sink_id.is_nil() || !validation::valid_revision(self.revision) {
            return Err(RuleError::Invalid);
        }
        self.spec.validate()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertCondition {
    Pending,
    Firing,
    Resolved,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvaluationHealth {
    #[default]
    Never,
    Ok,
    Error,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvaluationFailure {
    Invalid,
    NotFound,
    Inactive,
    Unsupported,
    BudgetExceeded,
    DeadlineExceeded,
    Unavailable,
    Corrupt,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceProvenance {
    pub sink_revision: u64,
    pub table_id: Uuid,
    pub version_id: Uuid,
    pub protocol_version: u32,
    pub engine: String,
    pub mapping: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AlertSample {
    #[serde(deserialize_with = "validation::unique_labels")]
    pub labels: BTreeMap<String, String>,
    pub value: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SuccessEvaluation {
    pub source: SourceProvenance,
    pub samples: Vec<AlertSample>,
    pub warnings: Vec<String>,
    pub infos: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum EvaluationOutcome {
    Success(SuccessEvaluation),
    Failure(EvaluationFailure),
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AlertInstance {
    #[serde(deserialize_with = "validation::unique_labels")]
    pub labels: BTreeMap<String, String>,
    pub condition: AlertCondition,
    pub active_since_ms: i64,
    pub firing_since_ms: Option<i64>,
    pub resolved_at_ms: Option<i64>,
    pub last_seen_ms: i64,
    pub value: String,
}
impl AlertInstance {
    /// Validate standalone episode ordering, condition, complete labels and numeric value.
    /// EvaluationState additionally checks episode timestamps against its last successful slot.
    pub fn validate(&self) -> Result<(), RuleError> {
        validation::validate_instance(self)
    }
}
/// Condition and evaluation health are separate. A failed evaluation can leave a firing
/// instance with its last successful value/source. Pending elapsed time is logical time,
/// not proof of continuously observed telemetry during errors or missed evaluations.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EvaluationState {
    pub evaluation_time_ms: Option<i64>,
    pub completed_at_ms: Option<i64>,
    pub last_success_time_ms: Option<i64>,
    pub missed_evaluations: u64,
    pub health: EvaluationHealth,
    pub error: Option<EvaluationFailure>,
    pub source: Option<SourceProvenance>,
    pub warnings: Vec<String>,
    pub infos: Vec<String>,
    pub instances: Vec<AlertInstance>,
}
impl EvaluationState {
    /// Validate persisted shape, episode/timestamp consistency and the actual JSON byte bound.
    /// Successful state retains 4 KiB below the 2 MiB cap for later failure header updates.
    /// Deserializing alone does not establish these invariants or current resource authority.
    pub fn validate(&self) -> Result<(), RuleError> {
        validation::validate_state(self)
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EvaluationInput {
    pub evaluation_time_ms: i64,
    pub completed_at_ms: i64,
    pub missed_slots: u64,
    pub outcome: EvaluationOutcome,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RuleError {
    #[error("invalid alert rule or evaluation state")]
    Invalid,
    #[error("alert evaluation exceeds budget")]
    BudgetExceeded,
    #[error("alert evaluation is older than the finalized state")]
    StaleEvaluation,
}

#[cfg(test)]
mod tests;
