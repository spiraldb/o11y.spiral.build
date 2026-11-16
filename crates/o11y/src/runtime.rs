//! Explicit configured composition. No personal credentials or placeholder ingestion success.
mod browser_session;
mod byte_rates;
mod pubsub_config;
mod pubsub_message;
mod pubsub_transport;
mod pubsub_worker;
mod rules;

use std::borrow::Cow;
use std::collections::HashMap;
use std::env;
use std::ffi::OsString;
use std::fs::File;
use std::future::Future;
use std::io::Read as _;
use std::net::IpAddr;
use std::num::NonZeroUsize;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::middleware::{self, Next};
use axum::response::Response;
use deadpool_postgres::{Manager, ManagerConfig, RecyclingMethod};
use futures::future::BoxFuture;
use o11y_api::objects::O11yError;
use o11y_api::server::router as api_router;
use o11y_auth::{
    AdmissionError, AuthenticatedSink, DelegatedAuthenticator, InstallationAdmission,
    ProducerAuthenticator, SpiralInstallationAdmission,
};
use o11y_ingest::{
    IntakeLimits, LogsPublisher, MetricsPublisher, PublishError, TracesPublisher,
    all_signals_router as intake_router,
};
use o11y_model::{
    ClientId, DomainError, ResourceStringPromotion, Signal, SinkId, SinkLifecycle, SinkRepository,
    SinkSnapshot, TableId,
};
use o11y_query::QueryHost;
use o11y_state::{LogsBinding, NamedSink, PostgresSinkDatabase, PostgresSinkDirectory};
use o11y_storage::{
    LogWrite, SpiralLogsWriter, SpiralMetricsWriter, SpiralTracesWriter, StorageError,
};
use o11y_telemetry::{Logs, Metrics, Traces};
use parking_lot::Mutex;
use reqwest_middleware::ClientWithMiddleware;
use spiral::api::apps::objects::{ApplicationStatus, InstallationGrant};
use spiral::auth::{
    AppTokenVerifier, CredentialChain, PrivateKeyCredentials, PrivateKeyJwtProvider, TokenSource,
};
use spiral::http::default_http_client;
use spiral::{Client, Project};
use spiral_contract::call::CallError;
use spiral_contract_axum::json_response;
use tokio::time::timeout;
use tokio_postgres::config::{Host, SslMode};
use tokio_postgres::{Config as PostgresConfig, NoTls};
use url::{Host as UrlHost, Url};

use crate::control::ControlPlane;

use self::pubsub_config::Role as PubSubRole;
use self::pubsub_message::QueuedLogs;
use self::pubsub_transport::{PubSubPublisher, PubSubSubscriber, TransportError};

const DEADLINE: Duration = Duration::from_secs(30);
const CACHE_CAPACITY: usize = 128;
const API_BODY_LIMIT: usize = 1024 * 1024;
const MAX_PRIVATE_KEY_BYTES: usize = 64 * 1024;
const DEFAULT_DATABASE_POOL_SIZE: NonZeroUsize = NonZeroUsize::new(4).unwrap();
const MAX_DATABASE_POOL_SIZE: usize = 16;
const MAX_PILOT_PUBLISHES: usize = 4;
const RUNTIME_KEYS: [&str; 15] = [
    "O11Y_APP_CLIENT_ID",
    "O11Y_PUBLIC_ORIGIN",
    "O11Y_BROWSER_COOKIE_KEY",
    "O11Y_BROWSER_ORIGIN",
    "O11Y_APP_JWK_FILE",
    "O11Y_APP_JWK_JSON",
    "O11Y_DATABASE_URL",
    "O11Y_DATABASE_POOL_SIZE",
    "O11Y_DATABASE_MIGRATIONS",
    "O11Y_PLATFORM_API_URL",
    "O11Y_PLATFORM_RESOURCE_URL",
    "O11Y_PLATFORM_AUTH_URL",
    "O11Y_SCANDAL_URL",
    "O11Y_PROMETHEUS_WORKER",
    "O11Y_INTAKE_BYTE_RATE_LIMITS",
];

/// Startup failures deliberately contain no DSN, private key or upstream response body.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum RuntimeError {
    #[error("runtime configuration is incomplete or invalid")]
    Configuration,
    #[error("runtime private signing key is unavailable or invalid")]
    PrivateKey,
    #[error("runtime database could not be initialized")]
    Database,
    #[error("runtime Application authentication is unavailable or not authorized")]
    Platform,
    #[error("runtime initialization deadline exceeded")]
    Deadline,
    #[error("runtime Pub/Sub could not be initialized")]
    PubSub,
}

enum ApplicationKey {
    File(PathBuf),
    Json(String),
}

impl ApplicationKey {
    fn read(&self) -> Result<Cow<'_, str>, RuntimeError> {
        match self {
            Self::File(path) => private_key(path).map(Cow::Owned),
            Self::Json(json) => Ok(Cow::Borrowed(json)),
        }
    }
}

enum MigrationMode {
    Apply,
    Verify,
}

struct RuntimeConfig {
    application_id: ClientId,
    origin: String,
    cookie: Option<(String, cookie::Key)>,
    oauth_resource: String,
    oauth_issuer: String,
    application_key: ApplicationKey,
    database: PostgresConfig,
    database_pool_size: NonZeroUsize,
    database_migrations: MigrationMode,
    api: Url,
    auth: Url,
    scandal: Url,
    prometheus_worker: Option<PathBuf>,
    intake_limits: IntakeLimits,
    pubsub: Option<pubsub_config::Config>,
}
impl RuntimeConfig {
    fn read(
        mut lookup: impl FnMut(&str) -> Option<OsString>,
    ) -> Result<Option<Self>, RuntimeError> {
        let mut values = HashMap::new();
        for name in RUNTIME_KEYS.into_iter().chain(pubsub_config::KEYS) {
            if let Some(value) = lookup(name) {
                values.insert(name, value);
            }
        }
        if values.is_empty() {
            return Ok(None);
        }
        let required = |name| {
            values
                .get(name)
                .cloned()
                .filter(|value| !value.is_empty())
                .ok_or(RuntimeError::Configuration)
        };
        let text = |name| {
            required(name)?
                .into_string()
                .map_err(|_| RuntimeError::Configuration)
        };
        let application_id = text("O11Y_APP_CLIENT_ID")?;
        if !application_id.starts_with("client_")
            || application_id.len() <= "client_".len()
            || application_id
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(RuntimeError::Configuration);
        }
        let origin = text("O11Y_PUBLIC_ORIGIN")?;
        let parsed = service_url(&origin)?;
        if parsed.scheme() != "https" || parsed.origin().ascii_serialization() != origin {
            return Err(RuntimeError::Configuration);
        }
        let cookie = match values.get("O11Y_BROWSER_COOKIE_KEY") {
            Some(_) => {
                let browser_origin = if values.contains_key("O11Y_BROWSER_ORIGIN") {
                    text("O11Y_BROWSER_ORIGIN")?
                } else {
                    origin.clone()
                };
                let url = service_url(&browser_origin)?;
                if url.scheme() != "https" || url.origin().ascii_serialization() != browser_origin {
                    return Err(RuntimeError::Configuration);
                }
                Some((
                    browser_origin,
                    browser_session::cookie_key(&text("O11Y_BROWSER_COOKIE_KEY")?)?,
                ))
            }
            None if values.contains_key("O11Y_BROWSER_ORIGIN") => {
                return Err(RuntimeError::Configuration);
            }
            None => None,
        };
        let application_key = match (
            values.contains_key("O11Y_APP_JWK_FILE"),
            values.contains_key("O11Y_APP_JWK_JSON"),
        ) {
            (true, false) => ApplicationKey::File(PathBuf::from(required("O11Y_APP_JWK_FILE")?)),
            (false, true) => {
                let json = text("O11Y_APP_JWK_JSON")?;
                if json.len() > MAX_PRIVATE_KEY_BYTES {
                    return Err(RuntimeError::PrivateKey);
                }
                ApplicationKey::Json(json)
            }
            _ => return Err(RuntimeError::Configuration),
        };
        let mut database = text("O11Y_DATABASE_URL")?
            .parse::<PostgresConfig>()
            .map_err(|_| RuntimeError::Configuration)?;
        require_local_database(&database)?;
        database
            .ssl_mode(SslMode::Disable)
            .connect_timeout(Duration::from_secs(10));
        let database_pool_size = match values.get("O11Y_DATABASE_POOL_SIZE") {
            Some(value) => value
                .to_str()
                .and_then(|value| value.parse::<NonZeroUsize>().ok())
                .filter(|size| size.get() <= MAX_DATABASE_POOL_SIZE)
                .ok_or(RuntimeError::Configuration)?,
            None => DEFAULT_DATABASE_POOL_SIZE,
        };
        let database_migrations = match values.get("O11Y_DATABASE_MIGRATIONS") {
            None => MigrationMode::Apply,
            Some(value) if value == "apply" => MigrationMode::Apply,
            Some(value) if value == "verify" => MigrationMode::Verify,
            Some(_) => return Err(RuntimeError::Configuration),
        };
        let endpoint = |name, default| match values.get(name) {
            Some(value) => service_url(value.to_str().ok_or(RuntimeError::Configuration)?),
            None => service_url(default),
        };
        let api = endpoint("O11Y_PLATFORM_API_URL", "https://api.spiraldb.dev")?;
        let oauth_resource = if values.contains_key("O11Y_PLATFORM_RESOURCE_URL") {
            let resource = text("O11Y_PLATFORM_RESOURCE_URL")?;
            service_url(&resource)?;
            resource
        } else {
            api.as_str().trim_end_matches('/').to_owned()
        };
        // OAuth issuer identifiers use exact string comparison, including the trailing slash.
        let oauth_issuer = if values.contains_key("O11Y_PLATFORM_AUTH_URL") {
            text("O11Y_PLATFORM_AUTH_URL")?
        } else {
            "https://auth.spiraldb.com".to_owned()
        };
        let prometheus_worker = values
            .get("O11Y_PROMETHEUS_WORKER")
            .map(|value| {
                let path = PathBuf::from(value);
                if !path.is_absolute() || !path.is_file() {
                    return Err(RuntimeError::Configuration);
                }
                #[cfg(unix)]
                if path
                    .metadata()
                    .map_err(|_| RuntimeError::Configuration)?
                    .permissions()
                    .mode()
                    & 0o111
                    == 0
                {
                    return Err(RuntimeError::Configuration);
                }
                Ok(path)
            })
            .transpose()?;
        Ok(Some(Self {
            application_id: ClientId::from(application_id),
            prometheus_worker,
            intake_limits: byte_rates::intake_limits(values.get("O11Y_INTAKE_BYTE_RATE_LIMITS"))?,
            pubsub: pubsub_config::Config::read(&values)?,
            origin,
            cookie,
            application_key,
            database,
            database_pool_size,
            database_migrations,
            api,
            auth: service_url(&oauth_issuer)?,
            oauth_issuer,
            oauth_resource,
            scandal: endpoint("O11Y_SCANDAL_URL", "https://scandal.spiraldb.dev")?,
        }))
    }
}
fn loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}
fn service_url(value: &str) -> Result<Url, RuntimeError> {
    let url = Url::parse(value).map_err(|_| RuntimeError::Configuration)?;
    if url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !(url.scheme() == "https"
            || (url.scheme() == "http"
                && url.host().is_some_and(|host| match host {
                    UrlHost::Domain(host) => host.eq_ignore_ascii_case("localhost"),
                    UrlHost::Ipv4(address) => address.is_loopback(),
                    UrlHost::Ipv6(address) => address.is_loopback(),
                })))
    {
        return Err(RuntimeError::Configuration);
    }
    Ok(url)
}
fn require_local_database(database: &PostgresConfig) -> Result<(), RuntimeError> {
    let endpoint_count = database
        .get_hosts()
        .len()
        .max(database.get_hostaddrs().len());
    if database.get_ssl_mode() == SslMode::Require
        || endpoint_count != 1
        || database
            .get_hostaddrs()
            .iter()
            .any(|address| !address.is_loopback())
    {
        return Err(RuntimeError::Configuration);
    }
    for host in database.get_hosts() {
        let local = match host {
            Host::Tcp(host) => loopback_host(host),
            #[cfg(unix)]
            Host::Unix(path) => path.is_absolute(),
        };
        if !local {
            return Err(RuntimeError::Configuration);
        }
    }
    Ok(())
}
fn private_key(path: &Path) -> Result<String, RuntimeError> {
    let file = File::open(path).map_err(|_| RuntimeError::PrivateKey)?;
    let metadata = file.metadata().map_err(|_| RuntimeError::PrivateKey)?;
    if !metadata.is_file() || metadata.len() > MAX_PRIVATE_KEY_BYTES as u64 {
        return Err(RuntimeError::PrivateKey);
    }
    #[cfg(unix)]
    {
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(RuntimeError::PrivateKey);
        }
    }
    let mut text = String::new();
    file.take((MAX_PRIVATE_KEY_BYTES + 1) as u64)
        .read_to_string(&mut text)
        .map_err(|_| RuntimeError::PrivateKey)?;
    if text.len() > MAX_PRIVATE_KEY_BYTES {
        return Err(RuntimeError::PrivateKey);
    }
    Ok(text)
}

struct InstallationClients {
    admission: SpiralInstallationAdmission,
    api: Url,
    auth: Url,
    scandal: Url,
    http: ClientWithMiddleware,
    app_source: TokenSource,
    clients: Mutex<HashMap<ClientId, Client>>,
}
impl InstallationClients {
    fn client(&self, id: &ClientId) -> Result<Client, RuntimeError> {
        if let Some(client) = self.clients.lock().get(id).cloned() {
            return Ok(client);
        }
        // No credential discovery/network work or Client drop occurs inside the cache lock.
        let built = Client::builder()
            .api_url(self.api.as_str())
            .auth_url(self.auth.as_str())
            .scandal_url(self.scandal.as_str())
            .http_client(self.http.clone())
            .trusted_issuer(id.as_str(), self.app_source.clone())
            .build()
            .map_err(|_| RuntimeError::Platform)?;
        let (selected, evicted) = {
            let mut clients = self.clients.lock();
            if let Some(client) = clients.get(id).cloned() {
                (client, None)
            } else {
                let evicted = if clients.len() >= CACHE_CAPACITY {
                    let eviction_candidate = clients.keys().next().cloned();
                    eviction_candidate.and_then(|key| clients.remove(&key))
                } else {
                    None
                };
                clients.insert(id.clone(), built.clone());
                (built.clone(), evicted)
            }
        };
        drop(evicted);
        Ok(selected)
    }
}
#[derive(Clone)]
struct DynamicPublisher {
    directory: PostgresSinkDirectory,
    clients: Arc<InstallationClients>,
}
struct SignalTarget {
    log_resource_columns: Vec<ResourceStringPromotion>,
    binding: LogsBinding,
    table_id: TableId,
}
fn checked_target(
    snapshot: &SinkSnapshot,
    retained: NamedSink,
    signal: Signal,
) -> Result<SignalTarget, PublishError> {
    if retained.sink.snapshot != *snapshot {
        return Err(PublishError::NotFound);
    }
    let binding = retained
        .binding(&signal)
        .cloned()
        .ok_or(PublishError::NotFound)?;
    binding.validate().map_err(|_| PublishError::NotFound)?;
    let table_id = snapshot
        .destinations
        .iter()
        .find(|destination| destination.signal == signal)
        .ok_or(PublishError::NotFound)?
        .table_id
        .clone();
    Ok(SignalTarget {
        binding,
        table_id,
        log_resource_columns: retained.log_resource_columns,
    })
}
impl DynamicPublisher {
    async fn target(
        &self,
        snapshot: &SinkSnapshot,
        signal: Signal,
    ) -> Result<(Project, SignalTarget), PublishError> {
        let retained = self
            .directory
            .retained_named(snapshot.reference.clone())
            .await
            .map_err(directory_error)?;
        let target = checked_target(snapshot, retained, signal)?;
        Ok((self.project(snapshot, &target)?, target))
    }

    fn project(
        &self,
        snapshot: &SinkSnapshot,
        target: &SignalTarget,
    ) -> Result<Project, PublishError> {
        let client = self
            .clients
            .client(&snapshot.installation.installation_id)
            .map_err(|_| PublishError::Unavailable)?;
        client
            .project(&target.binding.project_id)
            .map_err(|_| PublishError::NotFound)
    }

    async fn publish_queued(&self, batch: &[QueuedLogs]) -> Result<(), PublishError> {
        let first = batch.first().ok_or(PublishError::Invalid)?;
        let reference = &first.envelope.sink;
        let retained = self
            .directory
            .retained_named(reference.clone())
            .await
            .map_err(directory_error)?;
        let snapshot = retained.sink.snapshot.clone();
        let target = checked_target(&snapshot, retained, Signal::Logs)?;
        for entry in batch {
            entry
                .envelope
                .validate(&snapshot)
                .map_err(|_| PublishError::Invalid)?;
        }
        let current = self
            .directory
            .current(reference.id.clone())
            .await
            .map_err(directory_error)?;
        if current.lifecycle != SinkLifecycle::Active
            || current.snapshot.installation != snapshot.installation
        {
            return Err(PublishError::NotFound);
        }
        let permit =
            self.clients
                .admission
                .current(&snapshot)
                .await
                .map_err(|error| match error {
                    AdmissionError::NotFound | AdmissionError::Unauthorized => {
                        PublishError::NotFound
                    }
                    _ => PublishError::Unavailable,
                })?;
        check_buffered_logs_grant(permit.approved.as_ref(), &target.binding.project_id)?;
        let project = self.project(&snapshot, &target)?;
        let writes: Vec<_> = batch
            .iter()
            .map(|entry| LogWrite {
                logs: &entry.logs,
                accepted_at_unix_nanos: entry.envelope.accepted_at_unix_nanos,
            })
            .collect();
        logs_writer(&snapshot, project, target)?
            .publish_batch(&snapshot, &writes)
            .await
            .map_err(publish_error)
    }
}

fn directory_error(error: DomainError) -> PublishError {
    match error {
        DomainError::NotFound => PublishError::NotFound,
        _ => PublishError::Unavailable,
    }
}

fn logs_writer(
    snapshot: &SinkSnapshot,
    project: Project,
    target: SignalTarget,
) -> Result<SpiralLogsWriter, PublishError> {
    SpiralLogsWriter::new(
        project,
        target.binding.branch,
        target.binding.path,
        snapshot.installation.clone(),
        target.table_id,
    )
    .and_then(|writer| writer.with_resource_promotions(target.log_resource_columns))
    .map_err(publish_error)
}

// The writer resolves the Catalog binding and Table schema, appends a Table
// version, and publishes the new Catalog head.
const BUFFERED_LOGS_SCOPES: [&str; 4] = [
    "catalog:read",
    "catalog:write",
    "tables:read",
    "tables:write",
];

fn check_buffered_logs_grant(
    approved: Option<&InstallationGrant>,
    project_id: &str,
) -> Result<(), PublishError> {
    let Some(grant) = approved else {
        return Err(PublishError::NotFound);
    };
    let allows_project =
        grant.projects.all || grant.projects.project_ids.iter().any(|id| id == project_id);
    let allows_publication = BUFFERED_LOGS_SCOPES
        .iter()
        .all(|&required| grant.scopes.iter().any(|scope| scope == required));
    if !allows_project || !allows_publication {
        return Err(PublishError::NotFound);
    }
    Ok(())
}

struct BufferedLogs {
    sink_id: SinkId,
    publisher: PubSubPublisher,
}

struct LogsIntake {
    writer: DynamicPublisher,
    buffer: Option<BufferedLogs>,
}

impl LogsPublisher for LogsIntake {
    fn publish(
        &self,
        sink: AuthenticatedSink,
        logs: Logs,
    ) -> BoxFuture<'_, Result<(), PublishError>> {
        let Some(buffer) = self
            .buffer
            .as_ref()
            .filter(|buffer| buffer.sink_id == sink.snapshot().reference.id)
        else {
            return LogsPublisher::publish(&self.writer, sink, logs);
        };
        Box::pin(async move {
            let snapshot = sink.snapshot();
            let retained = self
                .writer
                .directory
                .retained_named(snapshot.reference.clone())
                .await
                .map_err(directory_error)?;
            let target = checked_target(snapshot, retained, Signal::Logs)?;
            check_buffered_logs_grant(sink.approved_grant(), &target.binding.project_id)?;
            // Start the pilot with a dedicated base-schema sink. Reject before broker
            // acceptance so an unsupported processor cannot leave an undrainable batch.
            if !target.log_resource_columns.is_empty() {
                return Err(PublishError::Invalid);
            }
            if let Some(message) = pubsub_message::encode(&sink, logs)? {
                buffer
                    .publisher
                    .publish(message)
                    .await
                    .map_err(|error| match error {
                        TransportError::InvalidPayload => PublishError::Invalid,
                        TransportError::Publish => PublishError::Ambiguous,
                        _ => PublishError::Unavailable,
                    })?;
            }
            Ok(())
        })
    }
}

impl LogsPublisher for DynamicPublisher {
    fn publish(
        &self,
        sink: AuthenticatedSink,
        logs: Logs,
    ) -> BoxFuture<'_, Result<(), PublishError>> {
        Box::pin(async move {
            let snapshot = sink.snapshot();
            let (project, target) = self.target(snapshot, Signal::Logs).await?;
            logs_writer(snapshot, project, target)?
                .publish(snapshot, &logs)
                .await
                .map_err(publish_error)
        })
    }
}
impl TracesPublisher for DynamicPublisher {
    fn publish(
        &self,
        sink: AuthenticatedSink,
        traces: Traces,
    ) -> BoxFuture<'_, Result<(), PublishError>> {
        Box::pin(async move {
            let snapshot = sink.snapshot();
            let (project, target) = self.target(snapshot, Signal::Traces).await?;
            let writer = SpiralTracesWriter::new(
                project,
                target.binding.branch,
                target.binding.path,
                snapshot.installation.clone(),
                target.table_id,
            )
            .map_err(publish_error)?;
            writer
                .publish(snapshot, &traces)
                .await
                .map_err(publish_error)
        })
    }
}
impl MetricsPublisher for DynamicPublisher {
    fn publish(
        &self,
        sink: AuthenticatedSink,
        metrics: Metrics,
    ) -> BoxFuture<'_, Result<(), PublishError>> {
        Box::pin(async move {
            let snapshot = sink.snapshot();
            let (project, target) = self.target(snapshot, Signal::Metrics).await?;
            let writer = SpiralMetricsWriter::new(
                project,
                target.binding.branch,
                target.binding.path,
                snapshot.installation.clone(),
                target.table_id,
            )
            .map_err(publish_error)?;
            writer
                .publish(snapshot, &metrics)
                .await
                .map_err(publish_error)
        })
    }
}
fn publish_error(error: StorageError) -> PublishError {
    match error {
        StorageError::Invalid => PublishError::Invalid,
        StorageError::NotFound => PublishError::NotFound,
        StorageError::Unavailable => PublishError::Unavailable,
        StorageError::Ambiguous => PublishError::Ambiguous,
    }
}

/// Return None only when no configured-runtime settings are present. Partial/invalid config
/// or failed startup returns an opaque error; callers must not fall back to the health shell.
pub async fn configured_router() -> Result<Option<Router>, RuntimeError> {
    configured_router_with_transport(None).await
}

/// Compose the configured router with trusted host-supplied HTTP middleware for Application
/// startup, producer verification and background installation SDK clients. Canonical API,
/// authorization and ScanDAL origins still come from the ordinary runtime configuration;
/// the transport must preserve their authority and credential boundaries. Interactive user
/// clients keep their delegated authenticator's own transport and incoming credentials.
/// No default-client fallback occurs when the supplied transport fails.
pub async fn configured_router_with_http(
    http: ClientWithMiddleware,
) -> Result<Option<Router>, RuntimeError> {
    configured_router_with_transport(Some(http)).await
}

async fn configured_router_with_transport(
    http: Option<ClientWithMiddleware>,
) -> Result<Option<Router>, RuntimeError> {
    let Some(config) = RuntimeConfig::read(|name| env::var_os(name))? else {
        return Ok(None);
    };
    let startup = async {
        match http {
            Some(http) => build_with_http(config, http).await,
            None => build(config).await,
        }
    };
    timeout(DEADLINE, startup)
        .await
        .map_err(|_| RuntimeError::Deadline)?
        .map(Some)
}
/// Run durable alert evaluation with renewable installation authority. This requires the
/// configured Application, database and pinned Prometheus worker; there is no health-only
/// fallback and no discovery of a personal platform credential.
pub async fn run_configured_rules_worker(
    shutdown: impl Future<Output = ()> + Send,
) -> Result<(), RuntimeError> {
    let config =
        RuntimeConfig::read(|name| env::var_os(name))?.ok_or(RuntimeError::Configuration)?;
    if config.pubsub.is_some() {
        return Err(RuntimeError::Configuration);
    }
    let worker = config
        .prometheus_worker
        .as_ref()
        .ok_or(RuntimeError::Configuration)?;
    let host = QueryHost::new(worker.clone()).map_err(|_| RuntimeError::Configuration)?;
    let http = default_http_client().map_err(|_| RuntimeError::Platform)?;
    let (database, clients) = timeout(DEADLINE, connect_runtime(&config, http))
        .await
        .map_err(|_| RuntimeError::Deadline)??;
    rules::run(database.rule_directory(), clients, host, shutdown).await;
    Ok(())
}

/// Consume the logs pilot subscription with separate subscriber credentials and the
/// ordinary renewable Spiral installation writer. Startup requires explicit role config.
pub async fn run_configured_logs_worker(
    shutdown: impl Future<Output = ()> + Send,
) -> Result<(), RuntimeError> {
    let config =
        RuntimeConfig::read(|name| env::var_os(name))?.ok_or(RuntimeError::Configuration)?;
    let pubsub = config.pubsub.as_ref().ok_or(RuntimeError::Configuration)?;
    let PubSubRole::Subscribe { subscription } = &pubsub.role else {
        return Err(RuntimeError::Configuration);
    };
    let http = default_http_client().map_err(|_| RuntimeError::Platform)?;
    let startup = async {
        let (database, clients) = connect_runtime(&config, http).await?;
        let subscriber = PubSubSubscriber::build(
            subscription,
            pubsub.emulator.as_deref(),
            pubsub_worker::MAX_OUTSTANDING_MESSAGES,
            pubsub_worker::MAX_OUTSTANDING_BYTES,
        )
        .await
        .map_err(|_| RuntimeError::PubSub)?;
        let publisher = DynamicPublisher {
            directory: database.directory(),
            clients,
        };
        Ok((subscriber, publisher))
    };
    let (subscriber, publisher) = timeout(DEADLINE, startup)
        .await
        .map_err(|_| RuntimeError::Deadline)??;
    pubsub_worker::run(subscriber, publisher, pubsub.sink_id.clone(), shutdown).await;
    Ok(())
}

async fn connect_runtime(
    config: &RuntimeConfig,
    http: ClientWithMiddleware,
) -> Result<(PostgresSinkDatabase, Arc<InstallationClients>), RuntimeError> {
    let credentials = PrivateKeyCredentials::from_jwk(
        config.application_id.to_string(),
        &config.application_key.read()?,
    )
    .map_err(|_| RuntimeError::PrivateKey)?;
    let app_source: TokenSource = CredentialChain::new(vec![
        PrivateKeyJwtProvider::new(http.clone(), &config.auth)
            .map_err(|_| RuntimeError::Platform)?
            .with_credentials(credentials)
            .into(),
    ])
    .into();
    let application = Client::builder()
        .api_url(config.api.as_str())
        .auth_url(config.auth.as_str())
        .http_client(http.clone())
        .token_source(app_source.clone())
        .build()
        .map_err(|_| RuntimeError::Platform)?;
    let info = application
        .applications()
        .current()
        .get()
        .await
        .map_err(|_| RuntimeError::Platform)?;
    if info.id != config.application_id.as_str() || info.status != ApplicationStatus::Active {
        return Err(RuntimeError::Platform);
    }
    let manager = Manager::from_config(
        config.database.clone(),
        NoTls,
        ManagerConfig {
            recycling_method: RecyclingMethod::Verified,
        },
    );
    let database = match config.database_migrations {
        MigrationMode::Apply => {
            PostgresSinkDatabase::open_pool(manager, config.database_pool_size).await
        }
        MigrationMode::Verify => {
            PostgresSinkDatabase::open_migrated_pool(manager, config.database_pool_size).await
        }
    }
    .map_err(|_| RuntimeError::Database)?;
    let clients = Arc::new(InstallationClients {
        admission: SpiralInstallationAdmission::new(application, config.application_id.clone()),
        api: config.api.clone(),
        auth: config.auth.clone(),
        scandal: config.scandal.clone(),
        http: http.clone(),
        app_source,
        clients: Mutex::new(HashMap::new()),
    });
    Ok((database, clients))
}

async fn build(config: RuntimeConfig) -> Result<Router, RuntimeError> {
    let http = default_http_client().map_err(|_| RuntimeError::Platform)?;
    build_with_http(config, http).await
}
async fn build_with_http(
    config: RuntimeConfig,
    http: ClientWithMiddleware,
) -> Result<Router, RuntimeError> {
    // Background workers share RuntimeConfig but never serve browser sessions.
    let (origin, key) = config.cookie.as_ref().ok_or(RuntimeError::Configuration)?;
    let browser = browser_session::Sessions::new(origin.clone(), key.clone(), &config)?;
    let buffer = match config.pubsub.as_ref() {
        None => None,
        Some(pubsub) => {
            let PubSubRole::Publish { topic } = &pubsub.role else {
                return Err(RuntimeError::Configuration);
            };
            let publisher =
                PubSubPublisher::build(topic, pubsub.emulator.as_deref(), MAX_PILOT_PUBLISHES)
                    .await
                    .map_err(|_| RuntimeError::PubSub)?;
            Some(BufferedLogs {
                sink_id: pubsub.sink_id.clone(),
                publisher,
            })
        }
    };
    let (database, clients) = connect_runtime(&config, http.clone()).await?;
    let directory = database.directory();
    let delegated = DelegatedAuthenticator::new(
        config.application_id.clone(),
        config.api.clone(),
        config.auth.clone(),
        Some(config.scandal.clone()),
    )
    .map_err(|_| RuntimeError::Configuration)?;
    let producer = ProducerAuthenticator::new(
        &config.origin,
        AppTokenVerifier::new(http, &config.origin, config.auth),
        directory.clone(),
        clients.admission.clone(),
    )
    .map_err(|_| RuntimeError::Configuration)?;
    let mut control = ControlPlane::new(delegated, database);
    if let Some(path) = config.prometheus_worker {
        control =
            control.with_query_host(QueryHost::new(path).map_err(|_| RuntimeError::Configuration)?);
    }
    let api = api_router(Arc::new(control));
    let api = bounded_api(browser.router(api));
    let publisher = DynamicPublisher { directory, clients };
    let intake = intake_router(
        producer,
        LogsIntake {
            writer: publisher.clone(),
            buffer,
        },
        publisher.clone(),
        publisher,
        config.intake_limits,
    );
    // Generated API routes have no custom fallback; the intake owns the only fallback.
    Ok(api.merge(intake))
}
fn api_error(error: O11yError) -> Response {
    json_response(Result::<(), CallError<O11yError>>::Err(error.into()))
}
fn bounded_api(router: Router) -> Router {
    router.layer(middleware::from_fn(
        |request: Request, next: Next| async move {
            let header_bytes = request
                .headers()
                .iter()
                .fold(0_usize, |bytes, (name, value)| {
                    bytes
                        .saturating_add(name.as_str().len())
                        .saturating_add(value.as_bytes().len())
                });
            if request.headers().len() > 64 || header_bytes > 16 * 1024 {
                return api_error(O11yError::InvalidArgument {});
            }
            match timeout(DEADLINE, async move {
                let (parts, body) = request.into_parts();
                let Ok(bytes) = to_bytes(body, API_BODY_LIMIT).await else {
                    return api_error(O11yError::InvalidArgument {});
                };
                next.run(Request::from_parts(parts, Body::from(bytes)))
                    .await
            })
            .await
            {
                Ok(response) => response,
                Err(_) => api_error(O11yError::DeadlineExceeded {}),
            }
        },
    ))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod http_columns_tests;
