//! Request-scoped delegated platform proxy authority. No app session or credential fallback.

use o11y_model::{ClientId, InstallationScope, OrgId, TableId, UserId, VersionId};
use spiral::api::apps::objects::InstallationStatus;
use spiral::api::authorization::objects::{
    CallerUserIdentity, PermissionBatchRequest, VerifiedCaller,
};
use spiral::ids::ProjectId;
use spiral::{AuthHeader, CallError, Client, Error};
use url::Url;

use crate::now;

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum DelegatedAuthError {
    #[error("invalid delegated credential")]
    Unauthorized,
    #[error("resource not found or not authorized")]
    NotFound,
    #[error("authentication dependency unavailable")]
    Unavailable,
    #[error("invalid delegated authentication configuration")]
    Configuration,
}
impl DelegatedAuthError {
    pub fn http_status(self) -> u16 {
        match self {
            Self::Unauthorized => 401,
            Self::NotFound => 404,
            Self::Unavailable | Self::Configuration => 503,
        }
    }
}

/// Non-secret setup information returned by the public Apps service.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallationSetup {
    status: Option<InstallationStatus>,
    configuration_url: Option<Url>,
}
impl InstallationSetup {
    pub fn status(&self) -> Option<&InstallationStatus> {
        self.status.as_ref()
    }
    pub fn configuration_url(&self) -> Option<&Url> {
        self.configuration_url.as_ref()
    }
}

/// A single incoming request's verified identity and SAME delegated SDK connection.
/// No Debug/Clone implementation: do not store this as a session or cache it.
/// Every app resource request must authenticate again. Platform calls continue to enforce
/// current user/installation/actor/scope restrictions, including after this verification.
pub struct DelegatedContext {
    client: Client,
    user: CallerUserIdentity,
    installation: Option<InstallationScope>,
    setup: InstallationSetup,
    expires_at_unix_nanos: u64,
}
impl DelegatedContext {
    pub fn user_id(&self) -> UserId {
        UserId::from(self.user.user_id.clone())
    }
    pub fn organization_id(&self) -> OrgId {
        OrgId::from(self.user.organization_id.clone())
    }
    pub fn setup(&self) -> &InstallationSetup {
        &self.setup
    }
    pub fn expires_at_unix_nanos(&self) -> u64 {
        self.expires_at_unix_nanos
    }
    pub fn require_installation(&self) -> Result<&InstallationScope, DelegatedAuthError> {
        self.require_fresh()?;
        self.installation
            .as_ref()
            .ok_or(DelegatedAuthError::NotFound)
    }
    /// Uses the original incoming credential, never an app/background installation token.
    /// Setup-only contexts cannot obtain a resource client through this accessor.
    pub fn client(&self) -> Result<&Client, DelegatedAuthError> {
        self.require_installation()?;
        Ok(&self.client)
    }
    fn require_fresh(&self) -> Result<(), DelegatedAuthError> {
        if now().map_err(|_| DelegatedAuthError::Unavailable)? >= self.expires_at_unix_nanos {
            return Err(DelegatedAuthError::Unauthorized);
        }
        Ok(())
    }

    /// Authorize app-owned configuration mutation using delegable TableWrite on the
    /// owning Project, DERIVED from an authorized read of this exact Table version.
    /// Call for every old and new destination affected by a configuration mutation.
    /// This receipt is request-local; it is not a stored Project parent or a write credential.
    pub async fn authorize_configuration_write(
        &self,
        table: TableId,
        version: VersionId,
    ) -> Result<ConfigurationWritePermit, DelegatedAuthError> {
        let client = self.client()?;
        let metadata = client
            .tables()
            .get_version(table.clone(), version.0)
            .await
            .map_err(sdk_error)?;
        if metadata.project_id.is_empty() {
            return Err(DelegatedAuthError::Unavailable);
        }
        let batch = client
            .authorization()
            .check_permissions(PermissionBatchRequest {
                permission: "table:write".into(),
                resource_ids: vec![metadata.project_id.clone()],
            })
            .await
            .map_err(call_error)?;
        if !matches!(batch.caller, VerifiedCaller::User(user) if user == self.user) {
            return Err(DelegatedAuthError::Unauthorized);
        }
        if batch.decisions.len() != 1 {
            return Err(DelegatedAuthError::Unavailable);
        }
        if !batch.decisions[0].allowed {
            return Err(DelegatedAuthError::NotFound);
        }
        self.require_fresh()?;
        Ok(ConfigurationWritePermit {
            installation: self.require_installation()?.clone(),
            table_id: table,
            project_id: ProjectId::from(metadata.project_id),
        })
    }
}

/// Non-secret result of one request's configuration-write authorization.
#[derive(Debug, Eq, PartialEq)]
pub struct ConfigurationWritePermit {
    installation: InstallationScope,
    table_id: TableId,
    project_id: ProjectId,
}
impl ConfigurationWritePermit {
    pub fn installation(&self) -> &InstallationScope {
        &self.installation
    }
    pub fn table_id(&self) -> &TableId {
        &self.table_id
    }
    pub fn project_id(&self) -> &ProjectId {
        &self.project_id
    }
}

/// Only trusted endpoint configuration is shared. Every call builds a fresh connection
/// from the incoming Authorization header, with no ambient auth or shared user cache.
pub struct DelegatedAuthenticator {
    application_id: ClientId,
    api_url: Url,
    auth_url: Url,
    remote_scandal_url: Option<Url>,
}
impl DelegatedAuthenticator {
    pub fn new(
        application_id: ClientId,
        api_url: Url,
        auth_url: Url,
        remote_scandal_url: Option<Url>,
    ) -> Result<Self, DelegatedAuthError> {
        if application_id.as_str().is_empty()
            || !valid_endpoint(&api_url)
            || !valid_endpoint(&auth_url)
            || remote_scandal_url
                .as_ref()
                .is_some_and(|url| !valid_endpoint(url))
        {
            return Err(DelegatedAuthError::Configuration);
        }
        Ok(Self {
            application_id,
            api_url,
            auth_url,
            remote_scandal_url,
        })
    }

    pub async fn authenticate(
        &self,
        auth: &AuthHeader,
    ) -> Result<DelegatedContext, DelegatedAuthError> {
        let (scheme, token) = auth
            .as_str()
            .split_once(' ')
            .ok_or(DelegatedAuthError::Unauthorized)?;
        let token = token.trim_start_matches(' ');
        if !scheme.eq_ignore_ascii_case("bearer")
            || token.is_empty()
            || token.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(DelegatedAuthError::Unauthorized);
        }
        if auth.resource().is_some_and(|resource| {
            resource.trim_end_matches('/') != self.api_url.as_str().trim_end_matches('/')
        }) {
            return Err(DelegatedAuthError::Unauthorized);
        }
        let mut builder = Client::builder()
            .api_url(self.api_url.as_str())
            .auth_url(self.auth_url.as_str())
            .bearer_token(token);
        if let Some(scandal) = &self.remote_scandal_url {
            builder = builder.scandal_url(scandal.as_str());
        }
        let client = builder
            .build()
            .map_err(|_| DelegatedAuthError::Configuration)?;
        // The platform verifies its own resource audience, issuer, signature and lifetime.
        // A JWT for the app's URL cannot be reinterpreted as a platform API credential.
        let verified = client
            .authorization()
            .verify_forwarded_credential()
            .await
            .map_err(call_error)?;
        let VerifiedCaller::User(user) = verified.caller else {
            return Err(DelegatedAuthError::Unauthorized);
        };
        let delegation = verified
            .delegation
            .ok_or(DelegatedAuthError::Unauthorized)?;
        if delegation.client_id != self.application_id.as_str()
            || delegation.user != user
            || user.user_id.is_empty()
            || user.organization_id.is_empty()
        {
            return Err(DelegatedAuthError::Unauthorized);
        }
        let expires_at_unix_nanos = verified
            .expires_at
            .0
            .checked_mul(1_000_000_000)
            .ok_or(DelegatedAuthError::Unavailable)?;
        if expires_at_unix_nanos <= now().map_err(|_| DelegatedAuthError::Unavailable)? {
            return Err(DelegatedAuthError::Unauthorized);
        }
        let discovered = client
            .applications()
            .get_delegated_installation()
            .await
            .map_err(call_error)?;
        let configuration_url = discovered
            .configuration_url
            .map(|value| Url::parse(&value))
            .transpose()
            .map_err(|_| DelegatedAuthError::Unavailable)?;
        if configuration_url
            .as_ref()
            .is_some_and(|url| !valid_navigation(url))
        {
            return Err(DelegatedAuthError::Unavailable);
        }
        let mut scope = None;
        let status = match discovered.installation {
            Some(info) => {
                if info.application_id != self.application_id.as_str()
                    || info.organization_id != user.organization_id
                    || info.id.is_empty()
                    || info.api_url.trim_end_matches('/')
                        != self.api_url.as_str().trim_end_matches('/')
                {
                    return Err(DelegatedAuthError::NotFound);
                }
                if info.status == InstallationStatus::Active {
                    scope = Some(InstallationScope {
                        organization_id: OrgId::from(user.organization_id.clone()),
                        installation_id: ClientId::from(info.id),
                    });
                }
                Some(info.status)
            }
            None => None,
        };
        let context = DelegatedContext {
            client,
            user,
            installation: scope,
            setup: InstallationSetup {
                status,
                configuration_url,
            },
            expires_at_unix_nanos,
        };
        context.require_fresh()?;
        Ok(context)
    }
}

fn valid_navigation(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
}
fn valid_endpoint(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
}
fn call_error<E>(error: CallError<E>) -> DelegatedAuthError {
    let status = match error {
        CallError::Service(failure) => Some(failure.status()),
        CallError::UnknownRemote(failure) => Some(failure.status()),
        _ => None,
    };
    match status {
        Some(401) => DelegatedAuthError::Unauthorized,
        Some(403 | 404) => DelegatedAuthError::NotFound,
        _ => DelegatedAuthError::Unavailable,
    }
}
fn sdk_error(error: Error) -> DelegatedAuthError {
    match error {
        Error::Arbor(error) => call_error(*error),
        _ => DelegatedAuthError::Unavailable,
    }
}

#[cfg(test)]
mod tests;
