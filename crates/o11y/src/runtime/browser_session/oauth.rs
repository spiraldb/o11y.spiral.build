use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use josekit::{
    jwk::Jwk,
    jws::{self, JwsHeader, JwsSigner},
};
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use spiral::auth::{
    CLIENT_ASSERTION_TYPE_JWT_BEARER, OAuth2ClientAuthentication, OAuth2Grant, OAuth2TokenRequest,
    OAuth2TokenResponse,
};
use url::Url;
use uuid::Uuid;

use super::{RuntimeError, Sessions, cookies::now};

const SCOPES: &str =
    "openid profile email projects:read catalog:read catalog:write tables:read tables:write";

pub(super) struct ClientKey {
    signer: Box<dyn JwsSigner>,
    kid: String,
}

impl ClientKey {
    pub fn new(json: &str) -> Result<Self, RuntimeError> {
        let key = Jwk::from_bytes(json).map_err(|_| RuntimeError::PrivateKey)?;
        let kid = key.key_id().ok_or(RuntimeError::PrivateKey)?.to_owned();
        let signer: Box<dyn JwsSigner> = match (key.key_type(), key.curve()) {
            ("RSA", _) => Box::new(
                jws::RS256
                    .signer_from_jwk(&key)
                    .map_err(|_| RuntimeError::PrivateKey)?,
            ),
            ("EC", Some("P-256")) => Box::new(
                jws::ES256
                    .signer_from_jwk(&key)
                    .map_err(|_| RuntimeError::PrivateKey)?,
            ),
            ("EC", Some("P-384")) => Box::new(
                jws::ES384
                    .signer_from_jwk(&key)
                    .map_err(|_| RuntimeError::PrivateKey)?,
            ),
            ("OKP", Some("Ed25519")) => Box::new(
                jws::EdDSA
                    .signer_from_jwk(&key)
                    .map_err(|_| RuntimeError::PrivateKey)?,
            ),
            _ => return Err(RuntimeError::PrivateKey),
        };
        Ok(Self { signer, kid })
    }
    fn authentication(
        &self,
        client_id: &str,
        token_endpoint: &str,
    ) -> Option<OAuth2ClientAuthentication> {
        let at = now();
        let claims = serde_json::json!({"iss": client_id, "sub": client_id, "aud": token_endpoint, "iat": at, "exp": at + 60, "jti": Uuid::new_v4()});
        let mut header = JwsHeader::new();
        header.set_token_type("JWT");
        header.set_key_id(&self.kid);
        let jwt = jws::serialize_compact(
            &serde_json::to_vec(&claims).ok()?,
            &header,
            self.signer.as_ref(),
        )
        .ok()?;
        Some(OAuth2ClientAuthentication {
            client_id: Some(client_id.to_owned()),
            client_assertion_type: Some(CLIENT_ASSERTION_TYPE_JWT_BEARER.to_owned()),
            client_assertion: Some(jwt),
            ..Default::default()
        })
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
    pub(super) fn authorization(
        &self,
        return_to: String,
        consent: bool,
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
        let mut url = Url::parse(&format!("{}/oauth/authorize", self.issuer)).ok()?;
        url.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", &self.client_id),
            ("redirect_uri", &self.callback),
            ("resource", &self.resource),
            ("scope", SCOPES),
            ("state", &pending.state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]);
        if consent {
            url.query_pairs_mut().append_pair("prompt", "consent");
        }
        Some((pending, url))
    }
    pub(super) async fn request_tokens(
        &self,
        grant: OAuth2Grant,
    ) -> Result<OAuth2TokenResponse, axum::http::StatusCode> {
        use axum::http::StatusCode;
        let endpoint = format!("{}/oauth/token", self.issuer);
        #[derive(Serialize)]
        struct Exchange<'a> {
            #[serde(flatten)]
            request: OAuth2TokenRequest,
            resource: &'a str,
        }
        let request = OAuth2TokenRequest {
            client: self
                .signing
                .authentication(&self.client_id, &endpoint)
                .ok_or(StatusCode::SERVICE_UNAVAILABLE)?,
            grant,
        };
        let form = Exchange {
            request,
            resource: &self.resource,
        };
        let response = self
            .http
            .post(endpoint)
            .form(&form)
            .send()
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        if !response.status().is_success() {
            return Err(if response.status().is_client_error() {
                StatusCode::UNAUTHORIZED
            } else {
                StatusCode::BAD_GATEWAY
            });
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
            #[serde(flatten)]
            client: OAuth2ClientAuthentication,
            token: &'a str,
            token_type_hint: &'static str,
        }
        let client = self
            .signing
            .authentication(&self.client_id, &format!("{}/oauth/token", self.issuer))?;
        let response = self
            .http
            .post(format!("{}/oauth/revoke", self.issuer))
            .form(&Revoke {
                client,
                token,
                token_type_hint: hint,
            })
            .send()
            .await
            .ok()?;
        response.status().is_success().then_some(())
    }
}
