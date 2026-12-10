//! Shared explicit owned-fixture setup. No ambient credentials or interactive authorization.
use o11y_model::{ClientId, InstallationScope, OrgId};
use o11y_state::PostgresSinkDatabase;
use serde::Deserialize;
use spiral::{
    Client,
    auth::{
        CredentialChain, PrivateKeyCredentials, PrivateKeyJwtProvider, TokenEndpoint, TokenSource,
    },
    http::default_http_client,
};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
use std::{env, fs::File, io::Read as _, net::IpAddr, time::Duration};
use tokio_postgres::{
    Config as PostgresConfig, NoTls,
    config::{Host, SslMode},
};
use url::Url;
use uuid::Uuid;
type Result<T> = std::result::Result<T, &'static str>;
#[derive(Deserialize)]
pub(super) struct Fixture {
    pub(super) version: u32,
    pub(super) run_id: String,
    pub(super) organization_id: String,
    pub(super) api_url: String,
    pub(super) auth_url: String,
    pub(super) origin: String,
    pub(super) sink_id: Uuid,
    pub(super) resources: Resources,
    pub(super) provisioned: bool,
}
#[derive(Deserialize)]
pub(super) struct Resources {
    pub(super) project_id: String,
    pub(super) application_id: String,
    pub(super) installation_id: String,
    pub(super) workload_id: String,
}
pub(super) fn private_key(path: &str) -> Result<String> {
    let file = File::open(path).map_err(|_| "private fixture key unavailable")?;
    let metadata = file
        .metadata()
        .map_err(|_| "private fixture key unavailable")?;
    #[cfg(unix)]
    if metadata.permissions().mode() & 0o077 != 0 {
        return Err("fixture key permissions must be private");
    }
    if !metadata.is_file() || metadata.len() > 64 * 1024 {
        return Err("invalid fixture key file");
    }
    let mut text = String::new();
    file.take(64 * 1024 + 1)
        .read_to_string(&mut text)
        .map_err(|_| "fixture key unreadable")?;
    if text.len() > 64 * 1024 {
        return Err("fixture key exceeds bound");
    }
    Ok(text)
}
fn provider(fixture: &Fixture, id: &str, key: &str) -> Result<PrivateKeyJwtProvider> {
    Ok(PrivateKeyJwtProvider::new(
        default_http_client().map_err(|_| "HTTP setup failed")?,
        TokenEndpoint::discovered(
            &fixture
                .auth_url
                .parse::<Url>()
                .map_err(|_| "invalid auth endpoint")?,
        ),
    )
    .with_credentials(
        PrivateKeyCredentials::from_jwk(id.into(), key)
            .map_err(|_| "invalid fixture private key")?,
    ))
}
pub(super) fn installation_client(fixture: &Fixture, key: &str, scandal: &str) -> Result<Client> {
    let source: TokenSource = CredentialChain::new(vec![
        provider(fixture, &fixture.resources.application_id, key)?.into(),
    ])
    .into();
    Client::builder()
        .api_url(&fixture.api_url)
        .auth_url(&fixture.auth_url)
        .scandal_url(scandal)
        .trusted_issuer(&fixture.resources.installation_id, source)
        .build()
        .map_err(|_| "installation client setup failed")
}
pub(super) fn local_database() -> Result<PostgresConfig> {
    let mut config = env::var("O11Y_DATABASE_URL")
        .map_err(|_| "explicit local O11Y_DATABASE_URL required")?
        .parse::<PostgresConfig>()
        .map_err(|_| "invalid local database configuration")?;
    let is_loopback = |host: &str| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<IpAddr>()
                .is_ok_and(|address| address.is_loopback())
    };
    if config.get_ssl_mode() == SslMode::Require
        || (config.get_hosts().is_empty() && config.get_hostaddrs().is_empty())
        || config
            .get_hostaddrs()
            .iter()
            .any(|address| !address.is_loopback())
    {
        return Err("only explicit local plaintext fixture database supported");
    }
    for host in config.get_hosts() {
        if !match host {
            Host::Tcp(host) => is_loopback(host),
            #[cfg(unix)]
            Host::Unix(path) => path.is_absolute(),
        } {
            return Err("remote plaintext database forbidden");
        }
    }
    config
        .ssl_mode(SslMode::Disable)
        .connect_timeout(Duration::from_secs(5));
    Ok(config)
}

pub(super) fn scope(f: &Fixture) -> InstallationScope {
    InstallationScope {
        organization_id: OrgId::from(f.organization_id.clone()),
        installation_id: ClientId::from(f.resources.installation_id.clone()),
    }
}

pub(super) async fn database() -> Result<PostgresSinkDatabase> {
    let (c, d) = local_database()?
        .connect(NoTls)
        .await
        .map_err(|_| "PG unavailable")?;
    tokio::spawn(async move {
        let _ = d.await;
    });
    PostgresSinkDatabase::open(c)
        .await
        .map_err(|_| "committed PG migrations failed")
}

pub(super) fn validate_fixture(f: &Fixture) -> Result<()> {
    if f.version != 1
        || !f.provisioned
        || f.run_id.len() != 32
        || !f.run_id.bytes().all(|v| v.is_ascii_hexdigit())
        || !f.resources.project_id.starts_with("o11y-fixture-")
        || !f
            .resources
            .project_id
            .bytes()
            .all(|v| v.is_ascii_alphanumeric() || v == b'-')
    {
        return Err("explicit owned fixture required");
    }
    let origin = Url::parse(&f.origin).map_err(|_| "fixture origin invalid")?;
    if origin.scheme() != "https"
        || origin.origin().ascii_serialization() != f.origin
        || f.api_url != "https://api.spiraldb.dev"
        || f.auth_url != "https://auth.spiraldb.com"
    {
        return Err("fixture endpoints not canonical authorized stack");
    }
    Ok(())
}
pub(super) fn loopback_origin(value: &str) -> Result<()> {
    let url = Url::parse(value).map_err(|_| "loopback origin invalid")?;
    if url.scheme() != "http"
        || url.host_str() != Some("127.0.0.1")
        || url.origin().ascii_serialization() != value
    {
        return Err("explicit loopback origin required");
    }
    Ok(())
}
