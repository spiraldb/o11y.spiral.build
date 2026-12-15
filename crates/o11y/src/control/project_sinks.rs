//! Sinks on the hosted collector, whose state lives in Spiral rather than the app database.
//!
//! A Project sink is a Project whose main branch names its signal Tables `logs`, `traces` and
//! `metrics`. Setup creates the Tables with the delegated user's authority, then proposes one
//! Spiral Action that schedules their fold and maintenance Automations and creates the producer
//! Workload the hosted collector writes as. The person approving it chooses, in Studio, which
//! platform identity the Workload trusts; the app only suggests one. The Catalog names the
//! sinks, and the Action's result carries the Workload and its trust policy.
//!
//! Actions cannot yet create a Table with an application's schema or schedule its fold in the
//! same request that creates its Project, so the Project is chosen first
//! (`choose_sink_project`) and this request names it.
use std::collections::BTreeMap;
use std::sync::Arc;

use o11y_api::objects::{
    AddProjectSinkResourceColumnRequest, ListProjectSinksRequest, LogResourceColumn,
    MisconfiguredResourceColumn, O11yError, ProducerTrust, ProducerTrustCondition, ProjectSink,
    ProjectSinkPage, QueryCredential, QueryMetricTimeseriesRequest, QueryMetricTimeseriesResponse,
    ResourceColumnFault, SinkProducer, SinkSetup, SinkSetupRequest,
};
use o11y_auth::DelegatedContext;
use o11y_model::{Signal, TableId, VersionId};
use o11y_storage::{
    MAX_RESOURCE_COLUMNS, MisconfiguredResourceColumn as SchemaMisconfiguration,
    PROJECT_SINK_BRANCH, PROJECT_SINK_SIGNALS, ResourceColumnFault as SchemaFault, SignalLayout,
    SpiralMetricSeries, project_sink_table, resource_column, resource_columns,
};
use ring::digest::{SHA256, digest};
use spiral::arrow_schema::Schema;
use spiral::resources::actions::{
    ActionOutcome, ActionStepOutput, CreateActionRequest, PickedProject, ProposeCreateWorkloadStep,
    ProposeTableIngestStep, ProposedActionStep, ProposedStepOperation, TrustCondition, TrustPolicy,
    WorkloadProject,
};
use spiral::{BranchHead, Error as SdkError, Project, PublishError, SchemaChange, Table};
use spiral_contract::auth::AuthHeader;
use uuid::Uuid;

use super::ingest_setup::proposal_error;
use super::metric_timeseries::{bounded, series_error, timeseries_request, timeseries_response};
use super::{
    ControlPlane, ControlResult, auth_error, domain_error, hex_id, invalid, not_found,
    publication_error, sdk_error, unavailable,
};

/// The producer Workload's name in its Project. Approving setup again reuses the Workload.
pub(super) const PRODUCER_NAME: &str = "o11y-collector";
/// The step that creates the producer Workload; the Table steps are named after their signal.
const PRODUCER_STEP: &str = "collector";
const SETUP_REASON: &str = "Write telemetry from your Collector into this Project’s Tables.";
/// Studio returns the user to setup, which resumes the attempt named by `state`.
const RETURN_PATH: &str = "/setup";
/// Recommended schedule for each sink Table. Studio reviews the effective intervals.
const SUGGESTED_MAINTENANCE_SECONDS: u32 = 60 * 60;
/// Spiral's limits on a proposed Workload's note and trust policy.
const MAX_NOTE_CHARS: usize = 280;
const MAX_TRUST_CONDITIONS: usize = 16;
const MAX_URL_BYTES: usize = 2048;
const MAX_CLAIM_BYTES: usize = 1024;
/// Rounds of reading main and publishing to it before giving up: creating the missing Tables,
/// then reading them back, or adding a resource column. Other requests and the collector's
/// appends move the branch between the read and the publication.
const PROVISION_ROUNDS: usize = 3;

impl ControlPlane {
    pub(super) async fn set_up_project_sink_inner(
        &self,
        auth: AuthHeader,
        project_id: String,
        attempt_id: Uuid,
        request: SinkSetupRequest,
    ) -> ControlResult<SinkSetup> {
        if attempt_id.is_nil() {
            return Err(invalid());
        }
        let suggested_trust = request.suggested_trust.map(suggested_trust).transpose()?;
        let note = request.note.map(|note| plain_note(&note)).transpose()?;
        let context = self.context(&auth).await?;
        let scope = context.require_installation().map_err(auth_error)?;
        let setup = self.ingest_setup()?;
        let project = sink_project(&context, &project_id)?;
        let tables = provision(&context, &project).await?;
        let mut proposal = CreateActionRequest {
            steps: setup_steps(&project_id, &tables, suggested_trust, note)?,
            idempotency_key: String::new(),
            state: Some(attempt_id.to_string()),
            reason: Some(SETUP_REASON.to_owned()),
            // Studio returns only to HTTPS pages.
            return_uri: setup.browser_origin.starts_with("https://").then(|| {
                format!(
                    "{}{RETURN_PATH}",
                    setup.browser_origin.trim_end_matches('/')
                )
            }),
        };
        proposal.idempotency_key = setup_key(context.user_id().as_ref(), attempt_id, &proposal)?;
        let response = setup
            .actions
            .create_action_request(&scope.installation_id, proposal)
            .await
            .map_err(proposal_error)?;
        let mut result = SinkSetup {
            request_id: response.id,
            studio_url: None,
            rejected: false,
            producer: None,
        };
        match response.outcome {
            None => result.studio_url = response.interaction.map(|link| link.studio_url),
            Some(ActionOutcome::Rejected(_)) => result.rejected = true,
            Some(ActionOutcome::Completed(completed)) => {
                result.producer = Some(applied_producer(&project_id, &completed.outputs)?);
            }
            Some(ActionOutcome::Unknown { tag, .. }) => {
                tracing::warn!(request_id = %response.id, tag, "unknown Action outcome");
                return Err(unavailable());
            }
        }
        Ok(result)
    }

    pub(super) async fn get_project_sink_inner(
        &self,
        auth: AuthHeader,
        project_id: String,
    ) -> ControlResult<ProjectSink> {
        let context = self.context(&auth).await?;
        let project = sink_project(&context, &project_id)?;
        read_project_sink(&project, &project_id).await
    }

    pub(super) async fn list_project_sinks_inner(
        &self,
        auth: AuthHeader,
        request: ListProjectSinksRequest,
    ) -> ControlResult<ProjectSinkPage> {
        let context = self.context(&auth).await?;
        let page_size = request.page_size.unwrap_or(50);
        if !(1..=100).contains(&page_size) {
            return Err(invalid());
        }
        let scope = context.require_installation().map_err(auth_error)?;
        let installation = context
            .client()
            .map_err(auth_error)?
            .installations()
            .for_user()
            .await
            .map_err(sdk_error)?
            .filter(|installation| installation.id() == scope.installation_id.as_str())
            .ok_or_else(not_found)?;
        let mut projects = installation.projects().page_size(page_size as u32);
        if let Some(token) = request.page_token {
            projects = projects.page_token(token);
        }
        // The Projects the user and the installation both reach; a page of sinks may be short.
        let page = projects.send().await.map_err(sdk_error)?;
        let mut sinks = Vec::new();
        for project in page.items {
            let project_id = project.id().to_string();
            let head = match project.branch(PROJECT_SINK_BRANCH).await {
                Ok(head) => head,
                Err(SdkError::NotFound(_)) => continue,
                Err(error) => return Err(sdk_error(error)),
            };
            // A Project whose `logs` Table another tool owns is not a sink.
            match existing_tables(&head).await {
                Ok(tables) => sinks.extend(project_sink(&project_id, tables)),
                Err(O11yError::Conflict {}) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(ProjectSinkPage {
            sinks,
            next_page_token: page.next_page_token,
        })
    }

    /// A browser read credential for a Project sink, after checking that the user can read
    /// its Tables, so a hidden sink and a missing one answer alike.
    pub(super) async fn create_project_sink_query_credential_inner(
        &self,
        auth: AuthHeader,
        project_id: String,
    ) -> ControlResult<QueryCredential> {
        let credentials = self.query_credentials.as_ref().ok_or_else(unavailable)?;
        let context = self.context(&auth).await?;
        let project = sink_project(&context, &project_id)?;
        read_project_sink(&project, &project_id).await?;
        credentials.issue(&auth, &project_id).await
    }

    /// Add a `resource.<key>` column to the sink's logs Table with the user's authority. The
    /// collector maps the attribute from the next schema it reads; earlier rows hold null.
    pub(super) async fn add_project_sink_resource_column_inner(
        &self,
        auth: AuthHeader,
        project_id: String,
        request: AddProjectSinkResourceColumnRequest,
    ) -> ControlResult<ProjectSink> {
        let field = resource_column(&request.attribute_key).map_err(|_| invalid())?;
        let context = self.context(&auth).await?;
        let project = sink_project(&context, &project_id)?;
        // The collector's appends move main, so a lost race reads the branch again.
        for _ in 0..PROVISION_ROUNDS {
            let head = project
                .branch(PROJECT_SINK_BRANCH)
                .await
                .map_err(sdk_error)?;
            let mut sink = sink_tables(&head).await?;
            let logs = sink.table(Signal::Logs).cloned().ok_or_else(not_found)?;
            authorize_write(&context, &project, &logs).await?;
            let schema = logs.schema().await.map_err(sdk_error)?;
            // Refuse what the collector would refuse to write: a misconfigured set, or a
            // seventeenth column. A column the set already maps is returned unchanged.
            let mapped = resource_columns(&schema).map_err(|_| O11yError::Conflict {})?;
            if mapped.iter().any(|(name, _)| name == field.name()) {
                return project_sink(&project_id, sink).ok_or_else(not_found);
            }
            if mapped.len() >= MAX_RESOURCE_COLUMNS {
                return Err(O11yError::Conflict {});
            }
            let next = logs
                .alter_schema([SchemaChange::AddColumn {
                    field: Arc::new(field.clone()),
                    after: None,
                }])
                .await
                .map_err(sdk_error)?;
            let mut commit = head.commit();
            commit.update_table(&next).map_err(|_| unavailable())?;
            match commit.publish().await {
                Ok(_) => {
                    let schema = next.schema().await.map_err(sdk_error)?;
                    sink.log_resource_columns = log_resource_columns(&schema);
                    sink.replace(Signal::Logs, next);
                    return project_sink(&project_id, sink).ok_or_else(not_found);
                }
                // The next round finds the column if the publication landed.
                Err(PublishError::Unknown { commit, .. }) => {
                    commit.recover().await.map_err(sdk_error)?;
                }
                Err(PublishError::Conflict(_) | PublishError::BranchMoved { .. }) => {}
                Err(error) => return Err(publication_error(error)),
            }
        }
        Err(unavailable())
    }

    pub(super) async fn query_project_sink_metric_timeseries_inner(
        &self,
        auth: AuthHeader,
        project_id: String,
        request: QueryMetricTimeseriesRequest,
    ) -> ControlResult<QueryMetricTimeseriesResponse> {
        let request = timeseries_request(request)?;
        let context = self.context(&auth).await?;
        let project = sink_project(&context, &project_id)?;
        let sink = read_project_sink(&project, &project_id).await?;
        let table_id = sink.metrics_table_id.ok_or_else(not_found)?;
        let table = project_sink_table(&Signal::Metrics).map_err(|_| unavailable())?;
        let series = SpiralMetricSeries::new(
            project,
            PROJECT_SINK_BRANCH.to_owned(),
            table.to_owned(),
            context.require_installation().map_err(auth_error)?.clone(),
            TableId(table_id),
        )
        .map_err(domain_error)?;
        let result = series
            .project_timeseries(&project_id, request)
            .await
            .map_err(series_error)?;
        bounded(timeseries_response(result)?)
    }
}

/// The Project sink as its main branch names it now. A Project whose sink Tables another tool
/// owns is not a sink, and reads answer as they do for a missing one.
async fn read_project_sink(project: &Project, project_id: &str) -> ControlResult<ProjectSink> {
    let head = project
        .branch(PROJECT_SINK_BRANCH)
        .await
        .map_err(sdk_error)?;
    project_sink(project_id, sink_tables(&head).await?).ok_or_else(not_found)
}

/// The sink Tables on `head`. A Project whose sink Tables another tool owns is not a sink, and
/// reads answer as they do for a missing one.
async fn sink_tables(head: &BranchHead) -> ControlResult<SinkTables> {
    match existing_tables(head).await {
        Err(O11yError::Conflict {}) => Err(not_found()),
        tables => tables,
    }
}

/// The Project of a sink address. An ID no Project can have names a missing sink.
fn sink_project(context: &DelegatedContext, project_id: &str) -> ControlResult<Project> {
    if project_id.is_empty() || project_id.len() > 256 {
        return Err(not_found());
    }
    context
        .client()
        .map_err(auth_error)?
        .project(project_id)
        .map_err(|_| not_found())
}

/// A Project's sink Tables on main, and the resource columns of its `logs` Table, or the
/// column that keeps the collector from writing to it.
struct SinkTables {
    tables: Vec<(Signal, Option<Table>)>,
    log_resource_columns: Result<Vec<LogResourceColumn>, MisconfiguredResourceColumn>,
}

impl SinkTables {
    fn table(&self, wanted: Signal) -> Option<&Table> {
        self.tables
            .iter()
            .find(|(signal, _)| *signal == wanted)
            .and_then(|(_, table)| table.as_ref())
    }

    fn replace(&mut self, wanted: Signal, table: Table) {
        for (signal, existing) in &mut self.tables {
            if *signal == wanted {
                *existing = Some(table.clone());
            }
        }
    }
}

/// The logs Table's resource columns, as its column names map them, or the first column that
/// misconfigures them.
fn log_resource_columns(
    schema: &Schema,
) -> Result<Vec<LogResourceColumn>, MisconfiguredResourceColumn> {
    match resource_columns(schema) {
        Ok(columns) => Ok(columns
            .into_iter()
            .map(|(column_name, attribute_key)| LogResourceColumn {
                column_name,
                attribute_key,
            })
            .collect()),
        Err(SchemaMisconfiguration { column, fault }) => Err(MisconfiguredResourceColumn {
            column_name: column,
            fault: wire_fault(fault),
        }),
    }
}

fn wire_fault(fault: SchemaFault) -> ResourceColumnFault {
    match fault {
        SchemaFault::NotNullableString => ResourceColumnFault::NotNullableString,
        SchemaFault::EmptyKey => ResourceColumnFault::EmptyKey,
        SchemaFault::KeyTooLong => ResourceColumnFault::KeyTooLong,
        SchemaFault::ControlCharacter => ResourceColumnFault::ControlCharacter,
        SchemaFault::Duplicate => ResourceColumnFault::Duplicate,
        SchemaFault::TooMany => ResourceColumnFault::TooMany,
    }
}

/// Each signal's Table on the branch, if it exists. A Table under a sink name that cannot take
/// that signal's rows belongs to something else, and the Project cannot be a sink.
async fn existing_tables(head: &BranchHead) -> ControlResult<SinkTables> {
    let mut tables = Vec::with_capacity(PROJECT_SINK_SIGNALS.len());
    let mut columns = Ok(Vec::new());
    for signal in PROJECT_SINK_SIGNALS {
        let name = project_sink_table(&signal).map_err(|_| unavailable())?;
        let table = match head.table(name).await {
            Ok(table) => table,
            Err(SdkError::NotFound(_)) => {
                tables.push((signal, None));
                continue;
            }
            Err(error) => return Err(sdk_error(error)),
        };
        let schema = table.schema().await.map_err(sdk_error)?;
        let layout = SignalLayout::new(&signal).map_err(|_| unavailable())?;
        if !layout.accepts(&schema) {
            return Err(O11yError::Conflict {});
        }
        if signal == Signal::Logs {
            columns = log_resource_columns(&schema);
        }
        tables.push((signal, Some(table)));
    }
    Ok(SinkTables {
        tables,
        log_resource_columns: columns,
    })
}

/// A sink needs its logs Table; traces and metrics are optional.
fn project_sink(project_id: &str, sink: SinkTables) -> Option<ProjectSink> {
    let id = |wanted: Signal| sink.table(wanted).map(|table| table.identity().resource_id);
    Some(ProjectSink {
        project_id: project_id.to_owned(),
        logs_table_id: id(Signal::Logs)?,
        traces_table_id: id(Signal::Traces),
        metrics_table_id: id(Signal::Metrics),
        // A misconfigured set maps no columns: the views still read the Table's own columns.
        misconfigured_resource_column: sink.log_resource_columns.as_ref().err().cloned(),
        log_resource_columns: sink.log_resource_columns.unwrap_or_default(),
    })
}

/// Create the Project's missing signal Tables on main with the delegated user's authority,
/// then require that the user may write every one of them.
async fn provision(
    context: &DelegatedContext,
    project: &Project,
) -> ControlResult<Vec<(Signal, Table)>> {
    for _ in 0..PROVISION_ROUNDS {
        let head = project
            .branch(PROJECT_SINK_BRANCH)
            .await
            .map_err(sdk_error)?;
        let tables = existing_tables(&head).await?.tables;
        let missing: Vec<Signal> = tables
            .iter()
            .filter(|(_, table)| table.is_none())
            .map(|(signal, _)| signal.clone())
            .collect();
        if missing.is_empty() {
            let tables: Vec<(Signal, Table)> = tables
                .into_iter()
                .filter_map(|(signal, table)| table.map(|table| (signal, table)))
                .collect();
            for (_, table) in &tables {
                authorize_write(context, project, table).await?;
            }
            return Ok(tables);
        }
        let mut commit = head.commit();
        for signal in &missing {
            let layout = SignalLayout::new(signal).map_err(|_| unavailable())?;
            let created = layout.write_empty(project).await.map_err(sdk_error)?;
            let name = project_sink_table(signal).map_err(|_| unavailable())?;
            commit
                .create_table(name, &created)
                .map_err(|_| unavailable())?;
        }
        match commit.publish().await {
            Ok(_) => {}
            Err(PublishError::Unknown { commit, .. }) => {
                commit.recover().await.map_err(sdk_error)?;
            }
            // Another request created a Table first; read the branch again.
            Err(PublishError::Conflict(_) | PublishError::BranchMoved { .. }) => {}
            Err(error) => return Err(publication_error(error)),
        }
    }
    Err(O11yError::Conflict {})
}

async fn authorize_write(
    context: &DelegatedContext,
    project: &Project,
    table: &Table,
) -> ControlResult<()> {
    let identity = table.identity();
    let permit = context
        .authorize_configuration_write(
            TableId(identity.resource_id),
            VersionId(identity.version_id),
        )
        .await
        .map_err(auth_error)?;
    if permit.project_id().as_str() != project.id().as_str() {
        return Err(not_found());
    }
    Ok(())
}

/// One fold step per Table, then the producer Workload in the same Project.
fn setup_steps(
    project_id: &str,
    tables: &[(Signal, Table)],
    suggested_trust: Option<TrustPolicy>,
    note: Option<String>,
) -> ControlResult<Vec<ProposedActionStep>> {
    let mut steps = tables
        .iter()
        .map(|(signal, table)| {
            Ok(ProposedActionStep {
                id: project_sink_table(signal)
                    .map_err(|_| unavailable())?
                    .to_owned(),
                operation: ProposedStepOperation::ScheduleTableIngest(ProposeTableIngestStep {
                    project_id: project_id.to_owned(),
                    table_id: table.identity().resource_id,
                    suggested_maintenance_interval_seconds: Some(SUGGESTED_MAINTENANCE_SECONDS),
                }),
            })
        })
        .collect::<ControlResult<Vec<_>>>()?;
    steps.push(ProposedActionStep {
        id: PRODUCER_STEP.to_owned(),
        operation: ProposedStepOperation::CreateWorkload(ProposeCreateWorkloadStep {
            name: PRODUCER_NAME.to_owned(),
            project: WorkloadProject::Existing(PickedProject {
                project_id: project_id.to_owned(),
            }),
            suggested_trust,
            note,
        }),
    });
    Ok(steps)
}

/// The key binds the proposal to this user's browser attempt and hashes everything it proposes,
/// so a retry returns the same request, another user never reads it, and a changed suggestion
/// never conflicts with an earlier one.
fn setup_key(
    user_id: &str,
    attempt_id: Uuid,
    proposal: &CreateActionRequest,
) -> ControlResult<String> {
    let mut content = format!("{user_id}:{attempt_id}:").into_bytes();
    content.extend(serde_json::to_vec(proposal).map_err(|_| unavailable())?);
    Ok(format!(
        "o11y-sink-{}",
        hex_id(digest(&SHA256, &content).as_ref())
    ))
}

/// The Workload the approved request created in this Project, and the policy it holds.
fn applied_producer(
    project_id: &str,
    outputs: &BTreeMap<String, ActionStepOutput>,
) -> ControlResult<SinkProducer> {
    match outputs.get(PRODUCER_STEP) {
        Some(ActionStepOutput::Workload(workload)) if workload.project_id == project_id => {
            Ok(SinkProducer {
                workload_id: workload.workload_id.clone(),
                trust: wire_trust(&workload.trust),
            })
        }
        _ => Err(unavailable()),
    }
}

/// Spiral's limits on a suggested policy, checked here so a bad suggestion is the caller's
/// error rather than a refused proposal.
fn suggested_trust(trust: ProducerTrust) -> ControlResult<TrustPolicy> {
    let is_url = |value: &str| {
        value.starts_with("https://")
            && value.len() <= MAX_URL_BYTES
            && !value.chars().any(|c| c.is_whitespace() || c.is_control())
    };
    if !is_url(&trust.issuer) || trust.conditions.len() > MAX_TRUST_CONDITIONS {
        return Err(invalid());
    }
    if let Some(audience) = &trust.audience
        && (audience.is_empty()
            || audience.len() > MAX_URL_BYTES
            || audience.chars().any(char::is_control))
    {
        return Err(invalid());
    }
    let is_claim = |value: &str| {
        !value.trim().is_empty()
            && value.len() <= MAX_CLAIM_BYTES
            && !value.chars().any(char::is_control)
    };
    for (index, condition) in trust.conditions.iter().enumerate() {
        if !is_claim(&condition.key)
            || !is_claim(&condition.value)
            || trust.conditions[..index]
                .iter()
                .any(|earlier| earlier.key == condition.key)
        {
            return Err(invalid());
        }
    }
    Ok(TrustPolicy {
        issuer: trust.issuer,
        conditions: trust
            .conditions
            .into_iter()
            .map(|condition| TrustCondition {
                key: condition.key,
                value: condition.value,
            })
            .collect(),
        audience: trust.audience,
    })
}

fn plain_note(note: &str) -> ControlResult<String> {
    let note = note.trim();
    if note.is_empty()
        || note.chars().count() > MAX_NOTE_CHARS
        || note.chars().any(char::is_control)
    {
        return Err(invalid());
    }
    Ok(note.to_owned())
}

fn wire_trust(trust: &TrustPolicy) -> ProducerTrust {
    ProducerTrust {
        issuer: trust.issuer.clone(),
        conditions: trust
            .conditions
            .iter()
            .map(|condition| ProducerTrustCondition {
                key: condition.key.clone(),
                value: condition.value.clone(),
            })
            .collect(),
        audience: trust.audience.clone(),
    }
}

#[cfg(test)]
mod tests {
    use spiral::resources::actions::{CreateWorkloadV1Result, ScheduleTableIngestV1Result};

    use super::*;

    const PROJECT: &str = "observability-1234";

    fn condition(key: &str, value: &str) -> ProducerTrustCondition {
        ProducerTrustCondition {
            key: key.into(),
            value: value.into(),
        }
    }

    fn google() -> ProducerTrust {
        ProducerTrust {
            issuer: "https://accounts.google.com".into(),
            conditions: vec![condition("email", "collector@p.iam.gserviceaccount.com")],
            audience: None,
        }
    }

    fn proposal(note: Option<&str>) -> CreateActionRequest {
        CreateActionRequest {
            steps: setup_steps(
                PROJECT,
                &[],
                Some(suggested_trust(google()).unwrap()),
                note.map(str::to_owned),
            )
            .unwrap(),
            idempotency_key: String::new(),
            state: None,
            reason: None,
            return_uri: None,
        }
    }

    #[test]
    fn the_producer_step_names_a_fixed_workload_in_the_sink_project() {
        let request = proposal(Some("Runs on GKE"));
        let [step] = request.steps.as_slice() else {
            panic!("only the producer step without Tables");
        };
        assert_eq!(step.id, PRODUCER_STEP);
        let ProposedStepOperation::CreateWorkload(workload) = &step.operation else {
            panic!("a createWorkload step");
        };
        assert_eq!(workload.name, PRODUCER_NAME);
        assert_eq!(
            workload.project,
            WorkloadProject::Existing(PickedProject {
                project_id: PROJECT.into()
            })
        );
        assert_eq!(workload.note.as_deref(), Some("Runs on GKE"));
        assert_eq!(
            workload
                .suggested_trust
                .as_ref()
                .map(|trust| trust.issuer.as_str()),
            Some("https://accounts.google.com")
        );
    }

    #[test]
    fn the_key_binds_the_user_attempt_and_proposal() {
        let attempt = Uuid::new_v4();
        let key = setup_key("user_a", attempt, &proposal(None)).unwrap();
        assert!(key.starts_with("o11y-sink-") && key.len() <= 128);
        assert_eq!(key, setup_key("user_a", attempt, &proposal(None)).unwrap());
        for other in [
            setup_key("user_b", attempt, &proposal(None)),
            setup_key("user_a", Uuid::new_v4(), &proposal(None)),
            setup_key("user_a", attempt, &proposal(Some("changed"))),
        ] {
            assert_ne!(key, other.unwrap());
        }
    }

    #[test]
    fn suggestions_within_spirals_limits_pass_and_others_are_the_callers_error() {
        assert!(suggested_trust(google()).is_ok());
        let without_conditions = ProducerTrust {
            conditions: vec![],
            ..google()
        };
        assert!(suggested_trust(without_conditions).is_ok());
        let invalid_suggestions = [
            ProducerTrust {
                issuer: "http://accounts.google.com".into(),
                ..google()
            },
            ProducerTrust {
                conditions: vec![condition("sub", "a"), condition("sub", "b")],
                ..google()
            },
            ProducerTrust {
                conditions: vec![condition("", "a")],
                ..google()
            },
            ProducerTrust {
                conditions: (0..17).map(|n| condition(&format!("c{n}"), "v")).collect(),
                ..google()
            },
            ProducerTrust {
                audience: Some(String::new()),
                ..google()
            },
        ];
        for trust in invalid_suggestions {
            assert_eq!(suggested_trust(trust.clone()), Err(invalid()), "{trust:?}");
        }
        assert_eq!(plain_note("  On GKE  ").unwrap(), "On GKE");
        assert!(plain_note(&"x".repeat(MAX_NOTE_CHARS)).is_ok());
        assert!(plain_note(&"x".repeat(MAX_NOTE_CHARS + 1)).is_err());
        assert!(plain_note(" ").is_err());
    }

    #[test]
    fn the_result_is_the_workload_created_in_this_project() {
        let trust = TrustPolicy {
            issuer: "https://container.googleapis.com/v1/projects/p/locations/l/clusters/c".into(),
            conditions: vec![TrustCondition {
                key: "sub".into(),
                value: "system:serviceaccount:otel:collector".into(),
            }],
            audience: None,
        };
        let workload = |project_id: &str| {
            ActionStepOutput::Workload(CreateWorkloadV1Result {
                project_id: project_id.into(),
                workload_id: "work_collector".into(),
                trust: trust.clone(),
            })
        };
        let fold = ActionStepOutput::TableIngest(ScheduleTableIngestV1Result {
            project_id: PROJECT.into(),
            branch_id: Uuid::new_v4(),
            table_id: Uuid::new_v4(),
            fold_trigger_id: Uuid::new_v4(),
            maintenance_trigger_id: Uuid::new_v4(),
        });
        let outputs = BTreeMap::from([
            ("logs".to_owned(), fold.clone()),
            (PRODUCER_STEP.to_owned(), workload(PROJECT)),
        ]);
        let producer = applied_producer(PROJECT, &outputs).unwrap();
        assert_eq!(producer.workload_id, "work_collector");
        assert_eq!(producer.trust, wire_trust(&trust));
        // A Workload in another Project, or none, is not this sink's producer.
        let elsewhere = BTreeMap::from([(PRODUCER_STEP.to_owned(), workload("other"))]);
        assert!(applied_producer(PROJECT, &elsewhere).is_err());
        let missing = BTreeMap::from([("logs".to_owned(), fold)]);
        assert!(applied_producer(PROJECT, &missing).is_err());
    }
}
