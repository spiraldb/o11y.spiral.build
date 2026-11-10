//! Producer admission and delegated interactive authority through the public Spiral SDK.
//!
//! Producer credentials are not retained. Delegated contexts forward the original user's
//! SDK connection for one request. Credentials are never persisted or discovered ambiently.

mod delegated;
mod installation;

pub use delegated::{
    ConfigurationWritePermit, DelegatedAuthError, DelegatedAuthenticator, DelegatedContext,
    InstallationSetup,
};
pub use installation::SpiralInstallationAdmission;

use std::time::{SystemTime, UNIX_EPOCH};

use futures::future::BoxFuture;
use o11y_model::{
    DomainError, InstallationScope, ProducerAudience, SinkId, SinkLifecycle, SinkRepository,
    SinkSnapshot, VerifiedProducer, WorkloadId,
};
use spiral::api::apps::objects::InstallationGrant;
use spiral::auth::{AppTokenClaims, AppTokenError, AppTokenVerifier};
use url::Url;
use uuid::Uuid;

/// Public failures deliberately omit SDK error text and claims.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum AdmissionError {
    #[error("invalid producer credential")]
    Unauthorized,
    #[error("resource not found or not authorized")]
    NotFound,
    #[error("authentication dependency unavailable")]
    Unavailable,
    #[error("invalid authentication configuration")]
    Configuration,
}
impl AdmissionError {
    pub fn http_status(self) -> u16 {
        match self {
            Self::Unauthorized => 401,
            Self::NotFound => 404,
            Self::Unavailable | Self::Configuration => 503,
        }
    }
}

/// A recent active-installation check and its approved grant.
/// The publication path enforces destination grants and defines its own
/// acknowledgment boundary.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallationPermit {
    pub scope: InstallationScope,
    pub approved: Option<InstallationGrant>,
    pub expires_at_unix_nanos: u64,
}

/// Check current active installation binding on every request. This does not replace
/// current Table/Project authorization in the real installation-authenticated write.
pub trait InstallationAdmission: Send + Sync {
    fn current<'a>(
        &'a self,
        snapshot: &'a SinkSnapshot,
    ) -> BoxFuture<'a, Result<InstallationPermit, AdmissionError>>;
}

/// Producer identity paired with the exact immutable sink revision checked during admission.
/// Intake must use this snapshot for routing, processing and the accepted envelope reference.
/// This value does not fence revocation racing an already admitted request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthenticatedSink {
    producer: VerifiedProducer,
    snapshot: SinkSnapshot,
    approved: Option<InstallationGrant>,
}
impl AuthenticatedSink {
    pub fn producer(&self) -> &VerifiedProducer {
        &self.producer
    }
    pub fn snapshot(&self) -> &SinkSnapshot {
        &self.snapshot
    }
    pub fn approved_grant(&self) -> Option<&InstallationGrant> {
        self.approved.as_ref()
    }
}

/// Requires an explicit verifier and current-state providers; never discovers credentials.
/// Construction accepts only a canonical HTTPS origin without credentials, path or suffixes.
pub struct ProducerAuthenticator<R, I> {
    verifier: AppTokenVerifier,
    origin: String,
    sinks: R,
    installations: I,
}

impl<R: SinkRepository, I: InstallationAdmission> ProducerAuthenticator<R, I> {
    pub fn new(
        origin: &str,
        verifier: AppTokenVerifier,
        sinks: R,
        installations: I,
    ) -> Result<Self, AdmissionError> {
        let url = Url::parse(origin).map_err(|_| AdmissionError::Configuration)?;
        let canonical = url.origin().ascii_serialization();
        if url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
            || origin != canonical
            || verifier.audience() != canonical
        {
            return Err(AdmissionError::Configuration);
        }
        Ok(Self {
            verifier,
            origin: canonical,
            sinks,
            installations,
        })
    }

    /// Returns identity only, without proof for any subsequently loaded routing revision.
    /// Intake must use [`Self::authenticate_sink`] to retain the checked configuration.
    pub async fn authenticate(
        &self,
        sink: SinkId,
        token: &str,
    ) -> Result<VerifiedProducer, AdmissionError> {
        Ok(self.authenticate_sink(sink, token).await?.producer)
    }

    /// Verifies authority against one current snapshot and returns that exact snapshot.
    /// Token is the bearer value only, extracted from Authorization, never query parameters.
    /// Use the returned revision/destinations for acceptance without reloading current state.
    pub async fn authenticate_sink(
        &self,
        sink: SinkId,
        token: &str,
    ) -> Result<AuthenticatedSink, AdmissionError> {
        let claims = self.verify(token).await?;
        self.admit(sink, claims).await
    }

    /// Resolve a sink only from the verified exact audience, for standard fixed gRPC paths.
    /// No unverified claims or caller metadata selects the authorized resource.
    pub async fn authenticate_audience(
        &self,
        token: &str,
    ) -> Result<AuthenticatedSink, AdmissionError> {
        let claims = self.verify(token).await?;
        let [audience] = claims.aud.as_slice() else {
            return Err(AdmissionError::Unauthorized);
        };
        let suffix = audience
            .strip_prefix(&format!("{}/sinks/", self.origin))
            .ok_or(AdmissionError::Unauthorized)?;
        let id = Uuid::parse_str(suffix).map_err(|_| AdmissionError::Unauthorized)?;
        self.admit(SinkId(id), claims).await
    }

    async fn verify(&self, token: &str) -> Result<AppTokenClaims, AdmissionError> {
        self.verifier
            .verify(token)
            .await
            .map_err(|error| match error {
                AppTokenError::Invalid(_) => AdmissionError::Unauthorized,
                AppTokenError::KeysUnavailable(_) => AdmissionError::Unavailable,
            })
    }

    async fn admit(
        &self,
        sink: SinkId,
        claims: AppTokenClaims,
    ) -> Result<AuthenticatedSink, AdmissionError> {
        let audience = format!("{}/sinks/{}", self.origin, sink);
        // The SDK intentionally accepts descendants. Intake requires exactly this URL,
        // with no additional audiences, query, fragment, slash or descendant suffix.
        if claims.aud != [audience]
            || claims.sub != claims.client_id
            || !claims.sub.starts_with("work_")
            || claims.sub.len() == "work_".len()
        {
            return Err(AdmissionError::Unauthorized);
        }
        let expires = claims
            .exp
            .checked_mul(1_000_000_000)
            .ok_or(AdmissionError::Unauthorized)?;
        if expires <= now()? {
            return Err(AdmissionError::Unauthorized);
        }
        let producer_id = WorkloadId::from(claims.sub);
        let current = self
            .sinks
            .current(sink.clone())
            .await
            .map_err(resource_error)?;
        let snapshot = current.snapshot;
        if current.lifecycle != SinkLifecycle::Active
            || snapshot.reference.id != sink
            || claims.inst.as_deref() != Some(snapshot.installation.installation_id.as_str())
            || claims.org_id.as_deref() != Some(snapshot.installation.organization_id.as_str())
            || !snapshot.allowed_producer_ids.contains(&producer_id)
        {
            return Err(AdmissionError::NotFound);
        }
        snapshot.validate().map_err(resource_error)?;
        let permit = self.installations.current(&snapshot).await?;
        let expiry = expires.min(permit.expires_at_unix_nanos);
        if permit.scope != snapshot.installation || expiry <= now()? {
            return Err(AdmissionError::NotFound);
        }
        let producer = VerifiedProducer::from_verified_claims(
            ProducerAudience {
                installation: snapshot.installation.clone(),
                sink_id: sink,
                producer_id,
            },
            expiry,
        );
        Ok(AuthenticatedSink {
            producer,
            snapshot,
            approved: permit.approved,
        })
    }
}

fn now() -> Result<u64, AdmissionError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|value| u64::try_from(value.as_nanos()).ok())
        .ok_or(AdmissionError::Unavailable)
}
fn resource_error(error: DomainError) -> AdmissionError {
    match error {
        DomainError::Unavailable | DomainError::Unsupported | DomainError::DeadlineExceeded => {
            AdmissionError::Unavailable
        }
        _ => AdmissionError::NotFound,
    }
}

#[cfg(test)]
mod tests;
