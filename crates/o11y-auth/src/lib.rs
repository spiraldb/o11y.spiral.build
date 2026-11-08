//! Exact-sink producer authentication through the public Spiral SDK.
//!
//! No credentials are retained, logged, or converted to query authority. Offline JWT
//! verification is followed by a mandatory current installation/grant check.

use std::time::{SystemTime, UNIX_EPOCH};

use futures::future::BoxFuture;
use o11y_model::{
    DomainError, InstallationScope, ProducerAudience, SinkId, SinkLifecycle, SinkRepository,
    SinkSnapshot, VerifiedProducer, WorkloadId,
};
use spiral::auth::{AppTokenError, AppTokenVerifier};
use url::Url;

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

/// Current platform admission for this exact installation and all configured destinations.
/// Providers must check active installation state and current Project/Table grants through
/// authorized public APIs. An offline JWT, cached historical grant, or absent provider does
/// not satisfy this boundary. The adapter calls it on every request without a local cache.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallationPermit {
    pub scope: InstallationScope,
    pub expires_at_unix_nanos: u64,
}

pub trait InstallationAdmission: Send + Sync {
    fn current<'a>(
        &'a self,
        snapshot: &'a SinkSnapshot,
    ) -> BoxFuture<'a, Result<InstallationPermit, AdmissionError>>;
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

    /// Token is the bearer value only. HTTP adapters extract it from Authorization,
    /// never query parameters. Returns identity only after every admission check.
    pub async fn authenticate(
        &self,
        sink: SinkId,
        token: &str,
    ) -> Result<VerifiedProducer, AdmissionError> {
        let claims = self
            .verifier
            .verify(token)
            .await
            .map_err(|error| match error {
                AppTokenError::Invalid(_) => AdmissionError::Unauthorized,
                AppTokenError::KeysUnavailable(_) => AdmissionError::Unavailable,
            })?;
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
        Ok(VerifiedProducer::from_verified_claims(
            ProducerAudience {
                installation: snapshot.installation,
                sink_id: sink,
                producer_id,
            },
            expiry,
        ))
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
