//! Short-lived browser read credentials, minted by RFC 8693 exchange of the caller's access
//! token. The browser reads a sink's Tables through ScanDAL with them; the session's rotating
//! grant and the app's installation credentials stay on the server.
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use o11y_api::objects::{O11yError, QueryCredential};
use serde::Deserialize;
use serde_json::json;
use spiral::scandal::wire::CAPABILITY_AUDIENCE;
use spiral_contract::auth::AuthHeader;

const GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
const ACCESS_TOKEN_TYPE: &str = "urn:ietf:params:oauth:token-type:access_token";
/// Table reads resolve branch heads and paths (catalog) and read versions (tables); nothing
/// in a browser query writes or reaches another resource service.
const READ_SCOPES: [&str; 2] = ["catalog:read", "tables:read"];
/// Long enough for one explorer session's burst of reads, short enough that a leaked token
/// is soon useless. The browser renews a minute before expiry.
pub const QUERY_CREDENTIAL_LIFETIME: Duration = Duration::from_secs(600);
/// A credential that expires sooner than this is refused: the caller's session must renew.
const MIN_LIFETIME: Duration = Duration::from_secs(60);

/// The issuer, stack API and ScanDAL that browser credentials are minted for.
pub struct QueryCredentials {
    http: reqwest::Client,
    token_endpoint: String,
    api_url: String,
    scandal_url: String,
}

#[derive(Deserialize)]
struct Exchanged {
    access_token: String,
    token_type: String,
    expires_in: Option<u64>,
}

impl QueryCredentials {
    /// `issuer` is the OAuth issuer identifier; its token endpoint is `{issuer}/oauth/token`,
    /// as the browser session uses it.
    pub fn new(
        http: reqwest::Client,
        issuer: &str,
        api_url: &str,
        scandal_url: &str,
    ) -> Self {
        Self {
            http,
            token_endpoint: format!("{}/oauth/token", issuer.trim_end_matches('/')),
            api_url: api_url.trim_end_matches('/').to_owned(),
            scandal_url: scandal_url.trim_end_matches('/').to_owned(),
        }
    }

    /// Exchange `auth`'s bearer token for one that only reads `project_id` through the stack
    /// API and ScanDAL. The caller has already checked delegated access to the sink.
    pub(super) async fn issue(
        &self,
        auth: &AuthHeader,
        project_id: &str,
    ) -> Result<QueryCredential, O11yError> {
        let subject = auth
            .as_str()
            .strip_prefix("Bearer ")
            .filter(|token| !token.is_empty())
            .ok_or(O11yError::Unauthenticated {})?;
        let not_after = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| O11yError::Unavailable {})?
            .saturating_add(QUERY_CREDENTIAL_LIFETIME)
            .as_secs();
        let form = exchange_form(subject, &self.api_url, project_id, not_after);
        let response = self
            .http
            .post(&self.token_endpoint)
            .header(reqwest::header::ACCEPT, "application/json")
            .form(&form)
            .send()
            .await
            .map_err(|_| O11yError::Unavailable {})?;
        let status = response.status();
        // RFC 8693 §2.2.2: an expired or revoked subject token is invalid_request. The browser
        // renews its session and asks again.
        if status == reqwest::StatusCode::BAD_REQUEST || status == reqwest::StatusCode::UNAUTHORIZED
        {
            return Err(O11yError::Unauthenticated {});
        }
        if !status.is_success() {
            return Err(O11yError::Unavailable {});
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|_| O11yError::Unavailable {})?;
        if bytes.len() > 64 * 1024 {
            return Err(O11yError::Unavailable {});
        }
        let exchanged: Exchanged =
            serde_json::from_slice(&bytes).map_err(|_| O11yError::Unavailable {})?;
        let lifetime = exchanged
            .expires_in
            .map(Duration::from_secs)
            .ok_or(O11yError::Unavailable {})?
            .min(QUERY_CREDENTIAL_LIFETIME);
        if !exchanged.token_type.eq_ignore_ascii_case("bearer")
            || exchanged.access_token.is_empty()
        {
            return Err(O11yError::Unavailable {});
        }
        if lifetime < MIN_LIFETIME {
            return Err(O11yError::Unauthenticated {});
        }
        Ok(QueryCredential {
            access_token: exchanged.access_token,
            expires_in_seconds: u32::try_from(lifetime.as_secs())
                .map_err(|_| O11yError::Unavailable {})?,
            api_url: self.api_url.clone(),
            scandal_url: self.scandal_url.clone(),
        })
    }
}

/// The exchange request: audiences the browser SDK needs (ScanDAL's capability audience and
/// the stack API), read scopes, and a `spiral:access` restriction to the sink's Project that
/// expires at `not_after` (book/src/designs/scoped-tokens.md in Spiral).
fn exchange_form(
    subject: &str,
    api_url: &str,
    project_id: &str,
    not_after: u64,
) -> Vec<(&'static str, String)> {
    let details = json!([{
        "type": "spiral:access",
        "not_after": not_after,
        "restrictions": [[{ "resource_id": project_id, "scopes": READ_SCOPES }]],
    }]);
    vec![
        ("grant_type", GRANT_TYPE.to_owned()),
        ("subject_token", subject.to_owned()),
        ("subject_token_type", ACCESS_TOKEN_TYPE.to_owned()),
        ("requested_token_type", ACCESS_TOKEN_TYPE.to_owned()),
        ("resource", CAPABILITY_AUDIENCE.to_owned()),
        ("resource", api_url.to_owned()),
        ("scope", READ_SCOPES.join(" ")),
        ("authorization_details", details.to_string()),
    ]
}

#[cfg(test)]
mod tests;
