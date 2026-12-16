//! Project sinks, whose Tables live in Spiral and whose display names live in the app database.
//!
//! A Project sink is the Tables `o11y_logs_<tag>`, `o11y_traces_<tag>` and `o11y_metrics_<tag>`
//! on a Project's main branch, where the tag tells it apart from the other sinks in that
//! Project. Setup is one Spiral Action: it creates or picks the Project, creates the missing
//! Tables with the columns the o11y intake writes, schedules their fold and maintenance
//! Automations, and creates the producer Workload the Collector writes as. The person approving
//! it chooses, in Studio, the Project and which platform identity the Workload trusts; the app
//! only suggests one. The Catalog names the sinks, and the Action's result carries the Project,
//! the Workload and its trust policy. The app names each sink it sees with a generated name the
//! user can change.
use std::collections::BTreeMap;
use std::sync::Arc;

use o11y_api::objects::{
    AddProjectSinkResourceColumnRequest, FailedSetupStep, ListProjectSinksRequest,
    LogResourceColumn, MisconfiguredResourceColumn, O11yError, ProducerTrust,
    ProducerTrustCondition, ProjectSink, ProjectSinkPage, QueryCredential,
    QueryMetricTimeseriesRequest, QueryMetricTimeseriesResponse, ResourceColumnFault, SetupStep,
    SetupStepFailure, SinkProducer, SinkSetup, SinkSetupEnded, SinkSetupFailure, SinkSetupOutcome,
    SinkSetupRequest, UpdateProjectSinkRequest,
};
use o11y_auth::DelegatedContext;
use o11y_model::{Signal, SinkTag, TableId, VersionId};
use o11y_state::{ProjectSinkName, project_sink_name};
use o11y_storage::{
    MAX_RESOURCE_COLUMNS, MisconfiguredResourceColumn as SchemaMisconfiguration,
    PROJECT_SINK_BRANCH, PROJECT_SINK_SIGNALS, ResourceColumnFault as SchemaFault, SignalLayout,
    SpiralMetricSeries, project_sink_logs_tag, project_sink_table, resource_column,
    resource_columns,
};
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};
use spiral::api::scandal::objects::ArrowIpcSchema as ScandalArrowIpcSchema;
use spiral::arrow_schema::Schema;
use spiral::resources::actions::{
    ActionOutcome, ActionStepFailure, ActionStepOutput, ArrowIpcSchema, CreateActionRequest,
    CreateTableV1Inputs, FailedActionStep, PickedProject, ProjectStepOutputRef,
    ProposeBoundTableIngestStep, ProposeCreateProjectStep, ProposeCreateWorkloadStep,
    ProposeTableIngestStep, ProposedActionStep, ProposedStepOperation, ProposedTable, StepProject,
    TableLayout, TablePartitionColumn, TableSortColumn, TableStepOutputName, TableStepOutputRef,
    TrustCondition, TrustPolicy,
};
use spiral::{
    BranchHead, Error as SdkError, PartitionColumn, Project, PublishError, SchemaChange,
    SortColumn, Table,
};
use spiral_contract::auth::AuthHeader;
use uuid::Uuid;

use super::ingest_setup::{now_ms, proposal_error};
use super::metric_timeseries::{bounded, series_error, timeseries_request, timeseries_response};
use super::{
    ControlPlane, ControlResult, auth_error, domain_error, hex_id, invalid, not_found,
    publication_error, sdk_error, state_error, unavailable,
};

/// The producer Workload's name in its Project: one per sink, since approving a Workload's name
/// again reuses that Workload and replaces its trust policy. Setting up a sink again reuses its
/// own Workload.
fn producer_name(tag: &SinkTag) -> String {
    format!("o11y-collector-{tag}")
}
/// The step that creates the producer Workload. Each Table's step is named after its signal, and
/// its ingest step after that.
const PRODUCER_STEP: &str = "collector";
/// The step that creates or picks a new sink's Project.
const PROJECT_STEP: &str = "project";
/// Studio pre-fills a new Project's ID with this prefix.
const SUGGESTED_ID_PREFIX: &str = "observability";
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
/// Rounds of reading main and publishing a resource column to it before giving up. Other
/// requests and the intake's appends move the branch between the read and the publication.
const PUBLICATION_ROUNDS: usize = 3;

impl ControlPlane {
    pub(super) async fn set_up_project_sink_inner(
        &self,
        auth: AuthHeader,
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
        let destination = match request.sink {
            None => Destination::Chosen {
                tag: setup_tag(context.user_id().as_ref(), attempt_id)?,
            },
            Some(sink) => {
                let (project, tag) = sink_project(&context, &sink.project_id, &sink.tag)?;
                let head = project
                    .branch(PROJECT_SINK_BRANCH)
                    .await
                    .map_err(sdk_error)?;
                Destination::Existing {
                    tables: existing_tables(&head, &tag).await?.tables,
                    project_id: sink.project_id,
                    tag,
                }
            }
        };
        let mut proposal = CreateActionRequest {
            steps: setup_steps(&destination, suggested_trust, note)?,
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
            .create_action_request(&scope.installation_id, proposal.clone())
            .await
            .map_err(proposal_error)?;
        let mut result = SinkSetup {
            request_id: response.id,
            studio_url: None,
            outcome: None,
        };
        match response.outcome {
            None => result.studio_url = response.interaction.map(|link| link.studio_url),
            Some(ActionOutcome::Completed(completed)) => {
                let applied = applied_sink(&destination, &proposal.steps, &completed.outputs)?;
                // The sink is named the first time the app sees it, here or in a listing.
                let name = self
                    .sink_names(
                        &context,
                        &[(applied.project_id.clone(), applied.tag.clone())],
                    )
                    .await?
                    .pop()
                    .ok_or_else(unavailable)?;
                result.outcome = Some(SinkSetupOutcome::Completed(SinkProducer {
                    project_id: applied.project_id,
                    tag: applied.tag.to_string(),
                    name,
                    workload_id: applied.workload_id,
                    trust: wire_trust(&applied.trust),
                }));
            }
            Some(ActionOutcome::Rejected(_)) => {
                result.outcome = Some(SinkSetupOutcome::Rejected(SinkSetupEnded {}));
            }
            Some(ActionOutcome::Failed(failed)) => {
                result.outcome = Some(match failed_steps(&failed.steps) {
                    Some(steps) => SinkSetupOutcome::Failed(SinkSetupFailure { steps }),
                    None => {
                        tracing::warn!(request_id = %response.id, "a failed step this app did not propose");
                        SinkSetupOutcome::Unrecognized(SinkSetupEnded {})
                    }
                });
            }
            Some(ActionOutcome::Unknown { tag, .. }) => {
                tracing::warn!(request_id = %response.id, tag, "unknown Action outcome");
                result.outcome = Some(SinkSetupOutcome::Unrecognized(SinkSetupEnded {}));
            }
        }
        Ok(result)
    }

    pub(super) async fn get_project_sink_inner(
        &self,
        auth: AuthHeader,
        project_id: String,
        tag: String,
    ) -> ControlResult<ProjectSink> {
        let context = self.context(&auth).await?;
        let (project, tag) = sink_project(&context, &project_id, &tag)?;
        let tables = read_project_sink(&project, &tag).await?;
        self.named_sink(&context, project_id, tag, tables).await
    }

    /// Rename a sink the user can write. Only the app's name changes; its Tables keep theirs.
    pub(super) async fn rename_project_sink_inner(
        &self,
        auth: AuthHeader,
        project_id: String,
        tag: String,
        request: UpdateProjectSinkRequest,
    ) -> ControlResult<ProjectSink> {
        let name = project_sink_name(&request.name).map_err(|_| invalid())?;
        let context = self.context(&auth).await?;
        let scope = context.require_installation().map_err(auth_error)?;
        let (project, tag) = sink_project(&context, &project_id, &tag)?;
        let tables = read_project_sink(&project, &tag).await?;
        let logs = tables.table(Signal::Logs).ok_or_else(not_found)?;
        authorize_write(&context, &project, logs).await?;
        self.database
            .installation(scope.clone())
            .rename_project_sink(
                &ProjectSinkName {
                    project_id: project_id.clone(),
                    tag: tag.clone(),
                    name: name.clone(),
                },
                now_ms(),
            )
            .await
            .map_err(state_error)?;
        project_sink(project_id, &tag, name, tables).ok_or_else(not_found)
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
        let mut found = Vec::new();
        for project in page.items {
            let project_id = project.id().to_string();
            let head = match project.branch(PROJECT_SINK_BRANCH).await {
                Ok(head) => head,
                Err(SdkError::NotFound(_)) => continue,
                Err(error) => return Err(sdk_error(error)),
            };
            // A sink is found by its logs Table, which every sink has.
            let tags = head
                .table_names()
                .await
                .map_err(sdk_error)?
                .iter()
                .filter_map(|name| project_sink_logs_tag(name))
                .collect::<Vec<_>>();
            for tag in tags {
                // A sink whose Tables another tool owns is not a sink.
                match existing_tables(&head, &tag).await {
                    Ok(tables) => found.push((project_id.clone(), tag, tables)),
                    Err(O11yError::Conflict {}) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        let addresses: Vec<_> = found
            .iter()
            .map(|(project_id, tag, _)| (project_id.clone(), tag.clone()))
            .collect();
        let names = self.sink_names(&context, &addresses).await?;
        let sinks = found
            .into_iter()
            .zip(names)
            .filter_map(|((project_id, tag, tables), name)| {
                project_sink(project_id, &tag, name, tables)
            })
            .collect();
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
        tag: String,
    ) -> ControlResult<QueryCredential> {
        let credentials = self.query_credentials.as_ref().ok_or_else(unavailable)?;
        let context = self.context(&auth).await?;
        let (project, tag) = sink_project(&context, &project_id, &tag)?;
        read_project_sink(&project, &tag).await?;
        credentials.issue(&auth, &project_id).await
    }

    /// Add a `resource.<key>` column to the sink's logs Table with the user's authority. The
    /// intake maps the attribute from the next schema it reads; earlier rows hold null.
    pub(super) async fn add_project_sink_resource_column_inner(
        &self,
        auth: AuthHeader,
        project_id: String,
        tag: String,
        request: AddProjectSinkResourceColumnRequest,
    ) -> ControlResult<ProjectSink> {
        let field = resource_column(&request.attribute_key).map_err(|_| invalid())?;
        let context = self.context(&auth).await?;
        let (project, tag) = sink_project(&context, &project_id, &tag)?;
        // The intake's appends move main, so a lost race reads the branch again.
        for _ in 0..PUBLICATION_ROUNDS {
            let head = project
                .branch(PROJECT_SINK_BRANCH)
                .await
                .map_err(sdk_error)?;
            let mut sink = sink_tables(&head, &tag).await?;
            let logs = sink.table(Signal::Logs).cloned().ok_or_else(not_found)?;
            authorize_write(&context, &project, &logs).await?;
            let schema = logs.schema().await.map_err(sdk_error)?;
            // Refuse what the intake would refuse to write: a misconfigured set, or a
            // seventeenth column. A column the set already maps is returned unchanged.
            let mapped = resource_columns(&schema).map_err(|_| O11yError::Conflict {})?;
            if mapped.iter().any(|(name, _)| name == field.name()) {
                return self.named_sink(&context, project_id, tag, sink).await;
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
                    return self.named_sink(&context, project_id, tag, sink).await;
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
        tag: String,
        request: QueryMetricTimeseriesRequest,
    ) -> ControlResult<QueryMetricTimeseriesResponse> {
        let request = timeseries_request(request)?;
        let context = self.context(&auth).await?;
        let (project, tag) = sink_project(&context, &project_id, &tag)?;
        let sink = read_project_sink(&project, &tag).await?;
        let table_id = sink
            .table(Signal::Metrics)
            .map(|table| table.identity().resource_id)
            .ok_or_else(not_found)?;
        let table = project_sink_table(&Signal::Metrics, &tag).map_err(|_| unavailable())?;
        let series = SpiralMetricSeries::new(
            project,
            PROJECT_SINK_BRANCH.to_owned(),
            table,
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

    /// The display names of these sinks in the user's installation, in order. A sink the app
    /// has not named yet gets a generated name.
    async fn sink_names(
        &self,
        context: &DelegatedContext,
        sinks: &[(String, SinkTag)],
    ) -> ControlResult<Vec<String>> {
        let scope = context.require_installation().map_err(auth_error)?;
        let candidates = sinks
            .iter()
            .map(|(project_id, tag)| {
                Ok(ProjectSinkName {
                    project_id: project_id.clone(),
                    tag: tag.clone(),
                    name: generated_name()?,
                })
            })
            .collect::<ControlResult<Vec<_>>>()?;
        let named = self
            .database
            .installation(scope.clone())
            .name_project_sinks(&candidates, now_ms())
            .await
            .map_err(state_error)?;
        Ok(named.into_iter().map(|sink| sink.name).collect())
    }

    /// The sink `tag` in `project_id` with its Tables and display name.
    async fn named_sink(
        &self,
        context: &DelegatedContext,
        project_id: String,
        tag: SinkTag,
        tables: SinkTables,
    ) -> ControlResult<ProjectSink> {
        let name = self
            .sink_names(context, &[(project_id.clone(), tag.clone())])
            .await?
            .pop()
            .ok_or_else(unavailable)?;
        project_sink(project_id, &tag, name, tables).ok_or_else(not_found)
    }
}

/// The sink `tag`'s Tables as its Project's main branch names them now.
async fn read_project_sink(project: &Project, tag: &SinkTag) -> ControlResult<SinkTables> {
    let head = project
        .branch(PROJECT_SINK_BRANCH)
        .await
        .map_err(sdk_error)?;
    sink_tables(&head, tag).await
}

/// The sink `tag`'s Tables on `head`. Without its logs Table there is no sink, and a sink whose
/// Tables another tool owns is not one either: reads answer as they do for a missing sink.
async fn sink_tables(head: &BranchHead, tag: &SinkTag) -> ControlResult<SinkTables> {
    match existing_tables(head, tag).await {
        Err(O11yError::Conflict {}) => Err(not_found()),
        Ok(tables) if tables.table(Signal::Logs).is_none() => Err(not_found()),
        tables => tables,
    }
}

/// The Project and tag of a sink address. An ID no Project can have, or a tag no sink can
/// have, names a missing sink.
fn sink_project(
    context: &DelegatedContext,
    project_id: &str,
    tag: &str,
) -> ControlResult<(Project, SinkTag)> {
    if project_id.is_empty() || project_id.len() > 256 {
        return Err(not_found());
    }
    let tag = tag.parse::<SinkTag>().map_err(|_| not_found())?;
    let project = context
        .client()
        .map_err(auth_error)?
        .project(project_id)
        .map_err(|_| not_found())?;
    Ok((project, tag))
}

/// A sink's Tables on main, and the resource columns of its logs Table, or the column that
/// keeps the intake from writing to it.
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

/// Each of the sink `tag`'s signal Tables on the branch, if it exists. A Table under a sink
/// name that cannot take that signal's rows belongs to something else, and is a conflict.
async fn existing_tables(head: &BranchHead, tag: &SinkTag) -> ControlResult<SinkTables> {
    let mut tables = Vec::with_capacity(PROJECT_SINK_SIGNALS.len());
    let mut columns = Ok(Vec::new());
    for signal in PROJECT_SINK_SIGNALS {
        let name = project_sink_table(&signal, tag).map_err(|_| unavailable())?;
        let table = match head.table(&name).await {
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
fn project_sink(
    project_id: String,
    tag: &SinkTag,
    name: String,
    sink: SinkTables,
) -> Option<ProjectSink> {
    let id = |wanted: Signal| sink.table(wanted).map(|table| table.identity().resource_id);
    Some(ProjectSink {
        project_id,
        tag: tag.to_string(),
        name,
        logs_table_id: id(Signal::Logs)?,
        traces_table_id: id(Signal::Traces),
        metrics_table_id: id(Signal::Metrics),
        // A misconfigured set maps no columns: the views still read the Table's own columns.
        misconfigured_resource_column: sink.log_resource_columns.as_ref().err().cloned(),
        log_resource_columns: sink.log_resource_columns.unwrap_or_default(),
    })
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

/// Where setup puts the sink: a new sink under a fresh tag, in a Project the person approving
/// creates or picks, or an existing sink under its own tag, with the Tables its Project's main
/// branch already has.
enum Destination {
    Chosen {
        tag: SinkTag,
    },
    Existing {
        project_id: String,
        tag: SinkTag,
        tables: Vec<(Signal, Option<Table>)>,
    },
}

impl Destination {
    fn tag(&self) -> &SinkTag {
        match self {
            Self::Chosen { tag } | Self::Existing { tag, .. } => tag,
        }
    }
}

/// A new sink's tag, drawn from the user and the browser attempt: repeating the attempt
/// proposes the same Tables, and a new attempt, such as a retry after a Table name was taken,
/// proposes fresh ones.
fn setup_tag(user_id: &str, attempt_id: Uuid) -> ControlResult<SinkTag> {
    let content = format!("o11y-sink-tag:{user_id}:{attempt_id}");
    SinkTag::from_entropy(digest(&SHA256, content.as_bytes()).as_ref()).map_err(|_| unavailable())
}

/// Words of generated sink names: an adjective and an animal, as in `brisk-heron`.
const NAME_ADJECTIVES: [&str; 32] = [
    "amber", "bold", "brisk", "calm", "clever", "cosmic", "crisp", "daring", "eager", "fleet",
    "gentle", "golden", "hardy", "jolly", "keen", "lively", "lucid", "mellow", "nimble", "noble",
    "plucky", "proud", "quick", "quiet", "rapid", "serene", "sleek", "steady", "sunny", "swift",
    "tidy", "vivid",
];
const NAME_ANIMALS: [&str; 32] = [
    "badger", "bison", "crane", "dingo", "egret", "falcon", "ferret", "gecko", "heron", "ibis",
    "jackal", "koala", "lemur", "lynx", "marten", "newt", "ocelot", "otter", "panda", "puffin",
    "quail", "raven", "robin", "salmon", "seal", "stoat", "tapir", "trout", "viper", "walrus",
    "wombat", "yak",
];

/// A random human-readable name for a sink the app has not named yet, such as `brisk-heron`.
fn generated_name() -> ControlResult<String> {
    let mut bytes = [0_u8; 2];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| unavailable())?;
    let adjective = NAME_ADJECTIVES[usize::from(bytes[0]) % NAME_ADJECTIVES.len()];
    let animal = NAME_ANIMALS[usize::from(bytes[1]) % NAME_ANIMALS.len()];
    Ok(format!("{adjective}-{animal}"))
}

/// One Action: the Project unless the sink has one, each missing Table with the intake's
/// columns, each Table's fold and maintenance Automations, then the producer Workload.
///
/// An existing Table is scheduled by ID rather than proposed again: proposing it again fails
/// when its columns differ from the proposal, as they do once it has resource columns.
fn setup_steps(
    destination: &Destination,
    suggested_trust: Option<TrustPolicy>,
    note: Option<String>,
) -> ControlResult<Vec<ProposedActionStep>> {
    let mut steps = Vec::new();
    let project = match destination {
        Destination::Chosen { .. } => {
            steps.push(ProposedActionStep {
                id: PROJECT_STEP.to_owned(),
                operation: ProposedStepOperation::CreateProject(ProposeCreateProjectStep {
                    allow_existing: Some(true),
                    suggested_id_prefix: Some(SUGGESTED_ID_PREFIX.to_owned()),
                    suggested_description: None,
                }),
            });
            StepProject::FromStep(ProjectStepOutputRef {
                step_id: PROJECT_STEP.to_owned(),
            })
        }
        Destination::Existing { project_id, .. } => StepProject::Existing(PickedProject {
            project_id: project_id.clone(),
        }),
    };
    for signal in PROJECT_SINK_SIGNALS {
        let step = table_step(&signal)?;
        let name = project_sink_table(&signal, destination.tag()).map_err(|_| unavailable())?;
        let existing = match destination {
            Destination::Chosen { .. } => None,
            Destination::Existing { tables, .. } => tables
                .iter()
                .find(|(each, _)| *each == signal)
                .and_then(|(_, table)| table.as_ref()),
        };
        let ingest = match (existing, destination) {
            (Some(table), Destination::Existing { project_id, .. }) => {
                ProposedStepOperation::ScheduleTableIngest(ProposeTableIngestStep {
                    project_id: project_id.clone(),
                    table_id: table.identity().resource_id,
                    suggested_maintenance_interval_seconds: Some(SUGGESTED_MAINTENANCE_SECONDS),
                })
            }
            _ => {
                steps.push(ProposedActionStep {
                    id: step.to_owned(),
                    operation: ProposedStepOperation::CreateTable(CreateTableV1Inputs {
                        proposed: Some(ProposedTable {
                            name,
                            project: project.clone(),
                            schema: signal_schema(&signal)?,
                            layout: Some(signal_layout(&signal)?),
                        }),
                    }),
                });
                ProposedStepOperation::ScheduleBoundTableIngest(ProposeBoundTableIngestStep {
                    table: TableStepOutputRef {
                        step_id: step.to_owned(),
                        output: TableStepOutputName::Table,
                    },
                    suggested_maintenance_interval_seconds: Some(SUGGESTED_MAINTENANCE_SECONDS),
                })
            }
        };
        steps.push(ProposedActionStep {
            id: ingest_step(step),
            operation: ingest,
        });
    }
    steps.push(ProposedActionStep {
        id: PRODUCER_STEP.to_owned(),
        operation: ProposedStepOperation::CreateWorkload(ProposeCreateWorkloadStep {
            name: producer_name(destination.tag()),
            project,
            suggested_trust,
            note,
        }),
    });
    Ok(steps)
}

/// The step that creates `signal`'s Table, named after the signal rather than the Table so a
/// failed step names its signal whatever the sink's tag.
fn table_step(signal: &Signal) -> ControlResult<&'static str> {
    match signal {
        Signal::Logs => Ok("logs"),
        Signal::Traces => Ok("traces"),
        Signal::Metrics => Ok("metrics"),
        _ => Err(unavailable()),
    }
}

fn ingest_step(table_step: &str) -> String {
    format!("{table_step}-ingest")
}

/// The columns the o11y intake writes for `signal` to app and Project sinks, as a schema-only
/// Arrow IPC stream.
fn signal_schema(signal: &Signal) -> ControlResult<ArrowIpcSchema> {
    let layout = SignalLayout::new(signal).map_err(|_| unavailable())?;
    let encoded = ScandalArrowIpcSchema::from_schema(&layout.schema).map_err(|_| unavailable())?;
    Ok(ArrowIpcSchema(encoded.0))
}

/// The partitioning and ordering that the app's own sinks set on a new Table for `signal`.
fn signal_layout(signal: &Signal) -> ControlResult<TableLayout> {
    let layout = SignalLayout::new(signal).map_err(|_| unavailable())?;
    Ok(TableLayout {
        partitioning: layout
            .partitioning
            .into_iter()
            .map(|PartitionColumn { path, transform }| TablePartitionColumn { path, transform })
            .collect(),
        ordering: layout
            .ordering
            .into_iter()
            .map(
                |SortColumn {
                     path,
                     transform,
                     descending,
                     nulls_first,
                 }| TableSortColumn {
                    path,
                    transform,
                    descending,
                    nulls_first,
                },
            )
            .collect(),
    })
}

/// Names each failed step by what it does and the signal whose Table it concerns. `None` when a
/// step is not one this app proposes.
fn failed_steps(steps: &[FailedActionStep]) -> Option<Vec<FailedSetupStep>> {
    steps
        .iter()
        .map(|failed| {
            let (step, signal) = setup_step(&failed.id)?;
            Some(FailedSetupStep {
                step,
                signal,
                failure: failed.failure.as_ref().and_then(step_failure),
            })
        })
        .collect()
}

fn setup_step(id: &str) -> Option<(SetupStep, Option<Signal>)> {
    if id == PROJECT_STEP {
        return Some((SetupStep::Project, None));
    }
    if id == PRODUCER_STEP {
        return Some((SetupStep::Producer, None));
    }
    PROJECT_SINK_SIGNALS.into_iter().find_map(|signal| {
        let name = table_step(&signal).ok()?;
        if id == name {
            Some((SetupStep::Table, Some(signal)))
        } else if id == ingest_step(name) {
            Some((SetupStep::TableIngest, Some(signal)))
        } else {
            None
        }
    })
}

/// A reason this app does not know is reported without one; the request in Spiral shows it.
fn step_failure(failure: &ActionStepFailure) -> Option<SetupStepFailure> {
    match failure {
        ActionStepFailure::TableSchemaConflict => Some(SetupStepFailure::TableSchemaConflict),
        ActionStepFailure::TableLayoutInvalid => Some(SetupStepFailure::TableLayoutInvalid),
        ActionStepFailure::TableInitializationExpired => {
            Some(SetupStepFailure::TableInitializationExpired)
        }
        ActionStepFailure::TableInitializationFailed => {
            Some(SetupStepFailure::TableInitializationFailed)
        }
        ActionStepFailure::TableNameTaken => Some(SetupStepFailure::TableNameTaken),
        ActionStepFailure::Unknown(_) => None,
    }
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

/// The sink an approved request set up, before the app names it.
#[derive(Debug)]
struct AppliedSink {
    project_id: String,
    tag: SinkTag,
    workload_id: String,
    trust: TrustPolicy,
}

/// The sink the approved request set up: its Project and tag, and the Workload it created
/// there. Every proposed step reports an output in that Project, so a receipt for another
/// Project or a missing step is never taken for this sink.
fn applied_sink(
    destination: &Destination,
    steps: &[ProposedActionStep],
    outputs: &BTreeMap<String, ActionStepOutput>,
) -> ControlResult<AppliedSink> {
    let project_id = match destination {
        Destination::Existing { project_id, .. } => project_id.clone(),
        Destination::Chosen { .. } => match outputs.get(PROJECT_STEP) {
            Some(ActionStepOutput::Project(project)) => project.project_id.clone(),
            Some(ActionStepOutput::PickedProject(project)) => project.project_id.clone(),
            _ => return Err(unavailable()),
        },
    };
    if outputs.len() != steps.len() {
        return Err(unavailable());
    }
    let mut producer = None;
    for step in steps {
        let output_project = match outputs.get(&step.id) {
            Some(ActionStepOutput::Project(project)) => &project.project_id,
            Some(ActionStepOutput::PickedProject(project)) => &project.project_id,
            Some(ActionStepOutput::ProposedTable(table)) => &table.project_id,
            Some(ActionStepOutput::TableIngest(ingest)) => &ingest.project_id,
            Some(ActionStepOutput::Workload(workload)) if step.id == PRODUCER_STEP => {
                producer = Some(AppliedSink {
                    project_id: workload.project_id.clone(),
                    tag: destination.tag().clone(),
                    workload_id: workload.workload_id.clone(),
                    trust: workload.trust.clone(),
                });
                &workload.project_id
            }
            Some(
                ActionStepOutput::Automation(_)
                | ActionStepOutput::Table(_)
                | ActionStepOutput::Workload(_)
                | ActionStepOutput::Unknown { .. },
            )
            | None => return Err(unavailable()),
        };
        if *output_project != project_id {
            return Err(unavailable());
        }
    }
    producer.ok_or_else(unavailable)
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
    use spiral::resources::actions::{
        CreateProjectV1Result, CreateWorkloadV1Result, ScheduleTableIngestV1Result, TableOnBranch,
    };

    use super::*;

    const PROJECT: &str = "observability-1234";

    fn tag() -> SinkTag {
        "k3x9".parse().unwrap()
    }

    fn chosen() -> Destination {
        Destination::Chosen { tag: tag() }
    }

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
                &chosen(),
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

    fn ids(steps: &[ProposedActionStep]) -> Vec<&str> {
        steps.iter().map(|step| step.id.as_str()).collect()
    }

    #[test]
    fn a_new_sink_is_one_action_from_its_project_to_its_producer() {
        let request = proposal(Some("Runs on GKE"));
        assert_eq!(
            ids(&request.steps),
            [
                "project",
                "logs",
                "logs-ingest",
                "traces",
                "traces-ingest",
                "metrics",
                "metrics-ingest",
                "collector",
            ]
        );
        let ProposedStepOperation::CreateProject(project) = &request.steps[0].operation else {
            panic!("a createProject step");
        };
        assert_eq!(project.allow_existing, Some(true));
        let from_project = StepProject::FromStep(ProjectStepOutputRef {
            step_id: PROJECT_STEP.into(),
        });
        for (index, signal) in PROJECT_SINK_SIGNALS.iter().enumerate() {
            let ProposedStepOperation::CreateTable(CreateTableV1Inputs {
                proposed: Some(table),
            }) = &request.steps[1 + 2 * index].operation
            else {
                panic!("a proposed Table");
            };
            // Each Table is named after its signal and the sink's tag; its step after the signal.
            assert_eq!(table.name, project_sink_table(signal, &tag()).unwrap());
            assert_eq!(request.steps[1 + 2 * index].id, table_step(signal).unwrap());
            assert_eq!(table.project, from_project);
            // The Table gets exactly the columns the intake writes.
            let schema = ScandalArrowIpcSchema(table.schema.0.clone())
                .to_schema()
                .unwrap();
            let layout = SignalLayout::new(signal).unwrap();
            assert_eq!(&schema, layout.schema.as_ref());
            // And the layout the app's own sinks set: day partitions, then the signal's sort.
            let proposed = table.layout.as_ref().unwrap();
            assert_eq!(
                proposed.partitioning,
                [TablePartitionColumn {
                    path: vec!["timestamp".into()],
                    transform: "day".into(),
                }]
            );
            let sort: Vec<_> = layout
                .ordering
                .iter()
                .map(|column| TableSortColumn {
                    path: column.path.clone(),
                    transform: None,
                    descending: false,
                    nulls_first: false,
                })
                .collect();
            assert_eq!(proposed.ordering, sort);
            let ProposedStepOperation::ScheduleBoundTableIngest(ingest) =
                &request.steps[2 + 2 * index].operation
            else {
                panic!("the Table's ingest");
            };
            assert_eq!(ingest.table.step_id, request.steps[1 + 2 * index].id);
            assert_eq!(ingest.table.output, TableStepOutputName::Table);
        }
        let ProposedStepOperation::CreateWorkload(workload) = &request.steps[7].operation else {
            panic!("a createWorkload step");
        };
        // Each sink has its own Workload, so another sink's setup never changes its trust.
        assert_eq!(workload.name, "o11y-collector-k3x9");
        assert_eq!(workload.project, from_project);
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
    fn an_existing_sink_schedules_its_tables_and_proposes_only_missing_ones() {
        let destination = Destination::Existing {
            project_id: PROJECT.into(),
            tag: tag(),
            tables: PROJECT_SINK_SIGNALS
                .iter()
                .map(|signal| (signal.clone(), None))
                .collect(),
        };
        let steps = setup_steps(&destination, None, None).unwrap();
        // Without Tables, each is proposed in the sink's own Project; nothing creates a Project.
        assert_eq!(steps.len(), 7);
        let existing = StepProject::Existing(PickedProject {
            project_id: PROJECT.into(),
        });
        let ProposedStepOperation::CreateTable(CreateTableV1Inputs {
            proposed: Some(table),
        }) = &steps[0].operation
        else {
            panic!("a proposed Table");
        };
        assert_eq!(table.project, existing);
        // Missing Tables keep the sink's own tag.
        assert_eq!(table.name, "o11y_logs_k3x9");
        let ProposedStepOperation::CreateWorkload(workload) = &steps[6].operation else {
            panic!("a createWorkload step");
        };
        assert_eq!(workload.project, existing);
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
    fn a_new_sinks_tag_is_fixed_by_its_attempt_and_its_name_is_two_words() {
        let attempt = Uuid::new_v4();
        let first = setup_tag("user_a", attempt).unwrap();
        assert_eq!(first, setup_tag("user_a", attempt).unwrap());
        assert_eq!(first.as_str().parse::<SinkTag>().unwrap(), first);
        // A new attempt draws another tag; among a few, at least one differs.
        assert!((0..4).any(|_| setup_tag("user_a", Uuid::new_v4()).unwrap() != first));
        let name = generated_name().unwrap();
        let (adjective, animal) = name.split_once('-').unwrap();
        assert!(NAME_ADJECTIVES.contains(&adjective) && NAME_ANIMALS.contains(&animal));
        assert_eq!(project_sink_name(&name).unwrap(), name);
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
    fn the_result_is_the_sink_every_step_set_up_in_one_project() {
        let trust = TrustPolicy {
            issuer: "https://container.googleapis.com/v1/projects/p/locations/l/clusters/c".into(),
            conditions: vec![TrustCondition {
                key: "sub".into(),
                value: "system:serviceaccount:otel:collector".into(),
            }],
            audience: None,
        };
        let steps = proposal(None).steps;
        let outputs = |project_id: &str, picked: bool| {
            steps
                .iter()
                .map(|step| {
                    let output = match &step.operation {
                        ProposedStepOperation::CreateProject(_) if picked => {
                            ActionStepOutput::PickedProject(PickedProject {
                                project_id: project_id.into(),
                            })
                        }
                        ProposedStepOperation::CreateProject(_) => {
                            ActionStepOutput::Project(CreateProjectV1Result {
                                project_id: project_id.into(),
                                managed_worker_provider_id: "wp_1".into(),
                            })
                        }
                        ProposedStepOperation::CreateTable(_) => {
                            ActionStepOutput::ProposedTable(TableOnBranch {
                                project_id: project_id.into(),
                                branch_id: Uuid::nil(),
                                table_id: Uuid::new_v4(),
                            })
                        }
                        ProposedStepOperation::CreateWorkload(_) => {
                            ActionStepOutput::Workload(CreateWorkloadV1Result {
                                project_id: project_id.into(),
                                workload_id: "work_collector".into(),
                                trust: trust.clone(),
                            })
                        }
                        _ => ActionStepOutput::TableIngest(ScheduleTableIngestV1Result {
                            project_id: project_id.into(),
                            branch_id: Uuid::nil(),
                            table_id: Uuid::new_v4(),
                            fold_trigger_id: Uuid::new_v4(),
                            maintenance_trigger_id: Uuid::new_v4(),
                        }),
                    };
                    (step.id.clone(), output)
                })
                .collect::<BTreeMap<_, _>>()
        };
        for picked in [false, true] {
            let applied = applied_sink(&chosen(), &steps, &outputs(PROJECT, picked)).unwrap();
            assert_eq!(applied.project_id, PROJECT);
            assert_eq!(applied.tag, tag());
            assert_eq!(applied.workload_id, "work_collector");
            assert_eq!(applied.trust, trust);
        }
        // A step reported in another Project, or not at all, is not this sink's.
        let mut elsewhere = outputs(PROJECT, false);
        elsewhere.insert(
            PRODUCER_STEP.into(),
            outputs("other", false)[PRODUCER_STEP].clone(),
        );
        assert!(applied_sink(&chosen(), &steps, &elsewhere).is_err());
        let mut missing = outputs(PROJECT, false);
        missing.remove("traces-ingest");
        assert!(applied_sink(&chosen(), &steps, &missing).is_err());
    }
}
