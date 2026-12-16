//! Spiral tokens of a sink's producer Workload, obtained by presenting the Collector's platform
//! token as an RFC 7523 JWT-bearer grant. Spiral verifies the platform token against the
//! Workload's trust policy; this module never decodes, stores or logs it.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use parking_lot::Mutex;
use reqwest_middleware::ClientWithMiddleware;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use spiral::auth::{
    CredentialError, CredentialResult, JwtBearerProvider, PlatformAssertion, Token, TokenEndpoint,
};
use url::Url;

use crate::AdmissionError;

/// The most exchanged tokens held at once. Past it, tokens due for renewal go first, then an
/// arbitrary one; an evicted Workload exchanges again on its next request.
const MAX_CACHED_TOKENS: usize = 4096;

/// Exchanges platform tokens at Spiral's token endpoint and holds each result until shortly
/// before it expires, keyed by the Workload and the SHA-256 of the presented token, so the
/// same Collector credential is exchanged once per Spiral token lifetime.
pub struct WorkloadTokens {
    http: ClientWithMiddleware,
    token_endpoint: TokenEndpoint,
    resources: Vec<String>,
    cache: Mutex<HashMap<CacheKey, Token>>,
}

#[derive(Clone, Eq, Hash, PartialEq)]
struct CacheKey {
    workload: String,
    presented: [u8; 32],
}

impl WorkloadTokens {
    /// Exchange at `{issuer}/oauth/token` for tokens naming `resources` (RFC 8707), such as the
    /// stack API and ScanDAL's capability audience that ingest writes need.
    pub fn new(
        http: impl Into<ClientWithMiddleware>,
        issuer: &str,
        resources: Vec<String>,
    ) -> Result<Self, AdmissionError> {
        let endpoint = Url::parse(&format!("{}/oauth/token", issuer.trim_end_matches('/')))
            .map_err(|_| AdmissionError::Configuration)?;
        if resources.is_empty() {
            return Err(AdmissionError::Configuration);
        }
        Ok(Self {
            http: http.into(),
            token_endpoint: TokenEndpoint::Fixed(endpoint),
            resources,
            cache: Mutex::new(HashMap::new()),
        })
    }

    /// The Spiral token of `workload` for the presented platform token. A refused grant is
    /// [`AdmissionError::Unauthorized`]: the Workload does not trust the token, or it expired,
    /// so resending it cannot help. An unreachable or failing token endpoint is
    /// [`AdmissionError::Unavailable`].
    pub async fn token(
        &self,
        workload: &str,
        platform_token: &str,
    ) -> Result<Token, AdmissionError> {
        let key = CacheKey {
            workload: workload.to_owned(),
            presented: Sha256::digest(platform_token.as_bytes()).into(),
        };
        if let Some(token) = self.cache.lock().get(&key).filter(|token| is_fresh(token)) {
            return Ok(token.clone());
        }
        let provider = JwtBearerProvider::new(
            self.http.clone(),
            self.token_endpoint.clone(),
            workload.to_owned(),
            Arc::new(Presented(platform_token.to_owned())),
        )
        .with_resources(self.resources.clone());
        let token = provider
            .token()
            .await
            .map_err(exchange_error)?
            .ok_or(AdmissionError::Unauthorized)?;
        if is_fresh(&token) {
            self.hold(key, token.clone());
        }
        Ok(token)
    }

    fn hold(&self, key: CacheKey, token: Token) {
        let mut cache = self.cache.lock();
        if cache.len() >= MAX_CACHED_TOKENS && !cache.contains_key(&key) {
            cache.retain(|_, token| is_fresh(token));
            if cache.len() >= MAX_CACHED_TOKENS {
                let evicted = cache.keys().next().cloned();
                if let Some(evicted) = evicted {
                    cache.remove(&evicted);
                }
            }
        }
        cache.insert(key, token);
    }
}

/// Whether a Spiral token is usable without renewal. The SDK reads the expiry of the Spiral
/// token it received only to manage it; a token whose expiry it cannot read is not held.
fn is_fresh(token: &Token) -> bool {
    token
        .needs_refresh()
        .is_ok_and(|needs_refresh| !needs_refresh)
}

/// The presented platform token, offered unchanged as the grant's assertion.
struct Presented(String);

impl std::fmt::Debug for Presented {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Presented(..)")
    }
}

#[async_trait]
impl PlatformAssertion for Presented {
    async fn assertion(&self, _audience: &str) -> CredentialResult<Option<String>> {
        Ok(Some(self.0.clone()))
    }
}

#[derive(Deserialize)]
struct OAuthError {
    error: String,
}

/// RFC 7523 §3.1 and §3.2: a refused assertion is `invalid_grant`, and a Workload that cannot
/// use the grant is `invalid_client` or `unauthorized_client`. Other refusals and failures,
/// such as a resource the issuer does not serve, are the intake's to fix, so senders retry.
/// Only the OAuth error code is logged, never the response or the token.
fn exchange_error(error: CredentialError) -> AdmissionError {
    let CredentialError::Rejected { status, body, .. } = &error else {
        return AdmissionError::Unavailable;
    };
    let code = serde_json::from_str::<OAuthError>(body)
        .map(|refusal| refusal.error)
        .unwrap_or_default();
    if status.is_client_error()
        && matches!(
            code.as_str(),
            "invalid_grant" | "invalid_client" | "unauthorized_client"
        )
    {
        return AdmissionError::Unauthorized;
    }
    tracing::warn!(status = status.as_u16(), error = %code, "workload token exchange failed");
    AdmissionError::Unavailable
}
