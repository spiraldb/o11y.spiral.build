use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use spiral::auth::{
    OAuth2ClientAuthentication, OAuth2Grant, OAuth2TokenRequest, OAuth2TokenResponse,
};
use spiral::scandal::wire::CAPABILITY_AUDIENCE;
use url::{Url, form_urlencoded};
use uuid::Uuid;

use super::Sessions;

const SCOPES: &str =
    "openid profile email projects:read catalog:read catalog:write tables:read tables:write";

/// What Spiral asks while signing in, as the sign-in form's `prompt` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Prompt {
    /// Approve the app's access again.
    Consent,
    /// Choose the Organization again, even when Spiral could pick alone: appkit's Switch
    /// organization.
    SelectAccount,
}

impl Prompt {
    /// The prompt a sign-in form names, if Spiral should ask anything. Other values ask nothing.
    pub(super) fn from_form(prompt: Option<&str>) -> Option<Self> {
        match prompt? {
            "consent" => Some(Self::Consent),
            "select_account" => Some(Self::SelectAccount),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Consent => "consent",
            Self::SelectAccount => "select_account",
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Pending {
    pub state: String,
    pub verifier: String,
    pub return_to: String,
    pub previous: Option<Uuid>,
}

fn random() -> Option<String> {
    let mut bytes = [0; 32];
    SystemRandom::new().fill(&mut bytes).ok()?;
    Some(URL_SAFE_NO_PAD.encode(bytes))
}

impl Sessions {
    /// The RFC 8707 resources the session's access token is for: the stack API, for the
    /// platform routes, and ScanDAL, for the browser's Table reads that the backend relays.
    fn resources(&self) -> [(&'static str, &str); 2] {
        [
            ("resource", &self.resource),
            ("resource", CAPABILITY_AUDIENCE),
        ]
    }

    pub(super) fn authorization(
        &self,
        return_to: String,
        prompt: Option<Prompt>,
        previous: Option<Uuid>,
    ) -> Option<(Pending, Url)> {
        let pending = Pending {
            state: random()?,
            verifier: random()?,
            return_to,
            previous,
        };
        let challenge =
            URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, pending.verifier.as_bytes()));
        let mut url = Url::parse(&format!(
            "{}/oauth/authorize",
            self.issuer.trim_end_matches('/')
        ))
        .ok()?;
        url.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", &self.client_id),
            ("redirect_uri", &self.callback),
            ("scope", SCOPES),
            ("state", &pending.state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]);
        url.query_pairs_mut().extend_pairs(self.resources());
        if let Some(prompt) = prompt {
            url.query_pairs_mut().append_pair("prompt", prompt.as_str());
        }
        Some((pending, url))
    }
    pub(super) async fn request_tokens(
        &self,
        grant: OAuth2Grant,
    ) -> Result<OAuth2TokenResponse, axum::http::StatusCode> {
        use axum::http::StatusCode;
        let endpoint = format!("{}/oauth/token", self.issuer.trim_end_matches('/'));
        let request = OAuth2TokenRequest {
            client: OAuth2ClientAuthentication {
                client_id: Some(self.client_id.clone()),
                ..Default::default()
            },
            grant,
        };
        // RFC 8707 repeats `resource` once per audience, which a serialized struct cannot.
        let encoded =
            serde_urlencoded::to_string(&request).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let form = form_urlencoded::Serializer::for_suffix(encoded, 0)
            .extend_pairs(self.resources())
            .finish();
        let response = self
            .http
            .post(endpoint)
            .header(
                axum::http::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(form)
            .send()
            .await
            .map_err(|err| {
                if err.is_connect() {
                    StatusCode::SERVICE_UNAVAILABLE
                } else {
                    // Once sent, the grant may have rotated even if its response was lost.
                    StatusCode::BAD_GATEWAY
                }
            })?;
        if !response.status().is_success() {
            let status = response.status();
            if matches!(
                status,
                StatusCode::TOO_MANY_REQUESTS
                    | StatusCode::REQUEST_TIMEOUT
                    | StatusCode::SERVICE_UNAVAILABLE
            ) {
                return Err(StatusCode::SERVICE_UNAVAILABLE);
            }
            let body = super::bounded_bytes(response, 64 * 1024).await;
            let error =
                body.and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
            return Err(
                match error.as_ref().and_then(|json| json.get("error")?.as_str()) {
                    Some("server_error" | "temporarily_unavailable") => {
                        StatusCode::SERVICE_UNAVAILABLE
                    }
                    _ if status.is_client_error() => StatusCode::UNAUTHORIZED,
                    // A gateway error can hide a successful exchange at the issuer.
                    _ => StatusCode::BAD_GATEWAY,
                },
            );
        }
        serde_json::from_slice(
            &super::bounded_bytes(response, 64 * 1024)
                .await
                .ok_or(StatusCode::BAD_GATEWAY)?,
        )
        .map_err(|_| StatusCode::BAD_GATEWAY)
    }
    pub(super) async fn revoke(&self, token: &str, hint: &'static str) -> Option<()> {
        #[derive(Serialize)]
        struct Revoke<'a> {
            client_id: &'a str,
            token: &'a str,
            token_type_hint: &'static str,
        }
        let response = self
            .http
            .post(format!(
                "{}/oauth/revoke",
                self.issuer.trim_end_matches('/')
            ))
            .form(&Revoke {
                client_id: &self.client_id,
                token,
                token_type_hint: hint,
            })
            .send()
            .await
            .ok()?;
        response.status().is_success().then_some(())
    }
}
