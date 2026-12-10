//! Explicit owned fixture setup for opt-in SDK mechanics examples; no ambient user credentials.
use arrow_array::RecordBatch;
use o11y_model::{
    ClientId, ContractVersion, InstallationScope, OrgId, ProcessingRevision, Signal,
    SignalDestination, SinkId, SinkReference, SinkRevision, SinkSnapshot, TableId,
};
use o11y_query::QuerySource;
use o11y_storage::{MetricsInputBinding, metrics_schema};
use reqwest::Url;
use serde::Deserialize;
use spiral::auth::TokenEndpoint;
use spiral::{
    Client, Error as SdkError, Project,
    api::apps::objects::InstallationStatus,
    auth::{CredentialChain, PrivateKeyCredentials, PrivateKeyJwtProvider, TokenSource},
    http::default_http_client,
};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};
use uuid::Uuid;

pub type Result<T> = std::result::Result<T, &'static str>;
#[derive(Deserialize)]
pub struct Fixture {
    pub version: u32,
    pub run_id: String,
    pub organization_id: String,
    pub api_url: String,
    pub auth_url: String,
    pub sink_id: Uuid,
    pub resources: Resources,
    pub provisioned: bool,
}
#[derive(Deserialize)]
pub struct Resources {
    pub project_id: String,
    pub application_id: String,
    pub installation_id: String,
}
impl Fixture {
    pub fn load(path: &Path) -> Result<Self> {
        let f: Self = serde_json::from_slice(&fs::read(path).map_err(|_| "manifest unavailable")?)
            .map_err(|_| "invalid manifest")?;
        if f.version != 1
            || !f.provisioned
            || !f.resources.project_id.starts_with("o11y-fixture-")
            || f.run_id.len() != 32
        {
            return Err("not an explicit owned fixture");
        }
        Ok(f)
    }
    pub fn client(&self, key: &str, scandal: &str) -> Result<Client> {
        let auth: Url = self.auth_url.parse().map_err(|_| "invalid auth endpoint")?;
        let provider = PrivateKeyJwtProvider::new(
            default_http_client().map_err(|_| "HTTP setup failed")?,
            TokenEndpoint::discovered(&auth),
        )
        .with_credentials(
            PrivateKeyCredentials::from_jwk(self.resources.application_id.clone(), key)
                .map_err(|_| "invalid app key")?,
        );
        let source: TokenSource = CredentialChain::new(vec![provider.into()]).into();
        Client::builder()
            .api_url(&self.api_url)
            .auth_url(&self.auth_url)
            .scandal_url(scandal)
            .trusted_issuer(&self.resources.installation_id, source)
            .build()
            .map_err(|_| "installation client failed")
    }
    pub async fn owned_project(&self, client: &Client) -> Result<Project> {
        let installation = client
            .installations()
            .current()
            .get()
            .await
            .map_err(|_| "live installation unavailable")?
            .installation;
        if installation.id != self.resources.installation_id
            || installation.application_id != self.resources.application_id
            || installation.organization_id != self.organization_id
            || installation.status != InstallationStatus::Active
        {
            return Err("installation scope mismatch");
        }
        let project = client
            .project(&self.resources.project_id)
            .map_err(|_| "invalid Project")?;
        let metadata = project
            .get()
            .await
            .map_err(|_| "Project metadata unavailable")?;
        if metadata.id != self.resources.project_id
            || metadata.organization_id != self.organization_id
            || metadata.description.as_deref()
                != Some(format!("o11y-fixture-{}", self.run_id).as_str())
        {
            return Err("Project ownership mismatch");
        }
        Ok(project)
    }
    pub fn snapshot(&self, table: &TableId) -> SinkSnapshot {
        SinkSnapshot {
            version: ContractVersion::V1,
            reference: SinkReference {
                id: SinkId(self.sink_id),
                revision: SinkRevision(1.into()),
            },
            installation: InstallationScope {
                organization_id: OrgId::from(self.organization_id.clone()),
                installation_id: ClientId::from(self.resources.installation_id.clone()),
            },
            destinations: vec![SignalDestination {
                signal: Signal::Metrics,
                table_id: table.clone(),
                processing: ProcessingRevision {
                    schema: Uuid::from_u128(0xad721eff_bf34_4ae2_9c0b_1d073219a0e9),
                    processor: Uuid::from_u128(0x9f20d645_588c_4fd7_81f9_d63a7cba2795),
                },
            }],
            allowed_producer_ids: vec![],
        }
    }
}
pub fn source(snapshot: &SinkSnapshot, table: &TableId, path: &str) -> QuerySource {
    QuerySource {
        branch: "main".into(),
        path: path.into(),
        binding: MetricsInputBinding {
            installation: snapshot.installation.clone(),
            sink_id: snapshot.reference.id.clone(),
            table_id: table.clone(),
        },
        snapshot: snapshot.clone(),
    }
}
pub fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(20)
}
pub async fn create_table(project: &Project, path: &str) -> Result<TableId> {
    let head = project
        .branch("main")
        .await
        .map_err(|_| "branch unavailable")?;
    match head.table(path).await {
        Err(SdkError::NotFound(_)) => {}
        _ => return Err("refusing existing/unverified Table binding"),
    }
    let table = project
        .write_table(RecordBatch::new_empty(metrics_schema()))
        .await
        .map_err(|_| "empty Table write failed")?;
    let id = TableId(table.identity().resource_id);
    let mut commit = head.commit();
    commit
        .create_table(path, &table)
        .map_err(|_| "binding staging failed")?;
    commit
        .publish()
        .await
        .map_err(|_| "binding publication failed or ambiguous")?;
    Ok(id)
}
