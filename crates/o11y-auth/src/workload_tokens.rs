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
        tracing::warn!("workload token exchange could not reach the token endpoint");
        return AdmissionError::Unavailable;
    };
    let code = serde_json::from_str::<OAuthError>(body)
        .map(|refusal| refusal.error)
        .unwrap_or_default();
    tracing::warn!(status = status.as_u16(), error = %code, "workload token exchange failed");
    // Spiral refused this token for this Workload: resending it cannot succeed. Throttling and
    // server failures may pass.
    if status.is_client_error() && status.as_u16() != 429 {
        AdmissionError::Unauthorized
    } else {
        AdmissionError::Unavailable
    }
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use serde_json::json;
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    const API: &str = "https://api.example.test";

    /// A Spiral access token as the issuer returns it: a JWT that expires in an hour.
    fn spiral_token() -> String {
        let exp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 3600;
        let part = |value: serde_json::Value| URL_SAFE_NO_PAD.encode(value.to_string());
        format!(
            "{}.{}.sig",
            part(json!({"alg": "EdDSA"})),
            part(json!({"exp": exp}))
        )
    }

    async fn tokens(server: &MockServer) -> WorkloadTokens {
        WorkloadTokens::new(reqwest::Client::new(), &server.uri(), vec![API.to_owned()]).unwrap()
    }

    #[tokio::test]
    async fn a_platform_token_is_exchanged_once_for_its_workload() {
        let server = MockServer::start().await;
        let issued = spiral_token();
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .and(body_string_contains(
                "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer",
            ))
            .and(body_string_contains("assertion=platform-token"))
            .and(body_string_contains("client_id=wl_collector"))
            .and(body_string_contains(
                "resource=https%3A%2F%2Fapi.example.test",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "access_token": issued,
                "token_type": "Bearer",
                "expires_in": 3600,
            })))
            .expect(1)
            .mount(&server)
            .await;
        let tokens = tokens(&server).await;
        for _ in 0..2 {
            let token = tokens
                .token("wl_collector", "platform-token")
                .await
                .unwrap();
            assert_eq!(token.expose_secret(), issued);
        }
    }

    #[tokio::test]
    async fn any_oauth_refusal_is_unauthorized_so_the_sender_stops() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(
                ResponseTemplate::new(400).set_body_json(json!({"error": "invalid_target"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            tokens(&server)
                .await
                .token("wl_collector", "platform-token")
                .await
                .unwrap_err(),
            AdmissionError::Unauthorized
        );
    }

    #[tokio::test]
    async fn a_refused_grant_is_unauthorized_and_a_failing_endpoint_unavailable() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .and(body_string_contains("assertion=untrusted"))
            .respond_with(
                ResponseTemplate::new(400).set_body_json(json!({"error": "invalid_grant"})),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .and(body_string_contains("assertion=unlucky"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        let tokens = tokens(&server).await;
        assert_eq!(
            tokens.token("wl_collector", "untrusted").await.unwrap_err(),
            AdmissionError::Unauthorized
        );
        assert_eq!(
            tokens.token("wl_collector", "unlucky").await.unwrap_err(),
            AdmissionError::Unavailable
        );
    }
}
