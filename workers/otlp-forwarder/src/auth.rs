//! A pre-signed exporter token is valid only for this forwarder and one sink.
//! Key discovery is independent of the caller, including its unverified kid.
use super::Signal;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use p256::ecdsa::{Signature, VerifyingKey, signature::Verifier};
use serde::Deserialize;

const MAX_LIFETIME: u64 = 30 * 86400;
const ASSERTION_REFRESH_MARGIN: u64 = 60;
const MAX_ASSERTION_TTL: u64 = 300;

/// Return the Unix-second deadline until which a downstream OIDC JWT may be reused,
/// or `None` when it is opaque, malformed, or too close to expiry to cache.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub fn assertion_reuse_until(token: &str, now: u64) -> Option<u64> {
    if token.len() > 8192 {
        return None;
    }
    let (header, rest) = token.split_once('.')?;
    let (payload, sig) = rest.split_once('.')?;
    if header.is_empty() || payload.is_empty() || sig.is_empty() || sig.contains('.') {
        return None;
    }
    #[derive(Deserialize)]
    struct Exp {
        exp: u64,
    }
    let claims: Exp = serde_json::from_slice(&B64.decode(payload).ok()?).ok()?;
    let until = claims
        .exp
        .saturating_sub(ASSERTION_REFRESH_MARGIN)
        .min(now.saturating_add(MAX_ASSERTION_TTL));
    (until > now).then_some(until)
}

include!(concat!(env!("OUT_DIR"), "/settings.rs"));

// Decode and validate each curve point once when the settings cache refreshes.
#[derive(Deserialize)]
#[serde(try_from = "Jwk")]
pub struct PublicKey {
    kid: String,
    verifier: VerifyingKey,
}

impl TryFrom<Jwk> for PublicKey {
    type Error = &'static str;

    fn try_from(jwk: Jwk) -> Result<Self, Self::Error> {
        let verifier = jwk.verifier().ok_or("invalid Workload verification key")?;
        Ok(Self {
            kid: jwk.kid,
            verifier,
        })
    }
}

impl Jwk {
    fn verifier(&self) -> Option<VerifyingKey> {
        if self.kty != "EC" || self.crv != "P-256" || self.alg != "ES256" || self.kid.is_empty() {
            return None;
        }
        let mut point = [0; 65];
        point[0] = 4; // Uncompressed SEC1 point.
        point[1..33].copy_from_slice(&<[u8; 32]>::try_from(B64.decode(&self.x).ok()?).ok()?);
        point[33..].copy_from_slice(&<[u8; 32]>::try_from(B64.decode(&self.y).ok()?).ok()?);
        VerifyingKey::from_sec1_bytes(&point).ok()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    alg: String,
    typ: String,
    kid: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Claims {
    iss: String,
    aud: String,
    project: String,
    sink: String,
    signals: Vec<Signal>,
    iat: u64,
    exp: u64,
}

pub struct Token<'a> {
    signed: &'a str,
    signature: Signature,
    kid: String,
    claims: Claims,
}

impl<'a> Token<'a> {
    pub fn parse(raw: &'a str) -> Option<Self> {
        if raw.len() > 2048 {
            return None;
        }
        let (signed, signature) = raw.rsplit_once('.')?;
        let (header, claims) = signed.split_once('.')?;
        let header: Header = serde_json::from_slice(&B64.decode(header).ok()?).ok()?;
        if header.alg != "ES256" || header.typ != "otlp-ingest+jwt" || header.kid.is_empty() {
            return None;
        }
        Some(Self {
            signed,
            signature: Signature::from_slice(&B64.decode(signature).ok()?).ok()?,
            kid: header.kid,
            claims: serde_json::from_slice(&B64.decode(claims).ok()?).ok()?,
        })
    }
}

#[derive(Debug, PartialEq)]
pub enum Denial {
    Unauthorized,
    Forbidden,
}

impl Settings {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let settings: Settings = serde_json::from_slice(bytes).ok()?;
        for (i, route) in settings.routes.iter().enumerate() {
            if !route.valid()
                || route.keys.is_empty()
                || route
                    .keys
                    .iter()
                    .enumerate()
                    .any(|(j, key)| route.keys[..j].iter().any(|k| k.kid == key.kid))
                || settings.routes[..i].iter().any(|r| {
                    r.workload == route.workload
                        || (route.project == r.project && route.sink == r.sink)
                })
            {
                return None;
            }
        }
        Some(settings)
    }

    pub fn select(
        &self,
        token: &Token<'_>,
        audience: &str,
        signal: Signal,
        now: u64,
    ) -> Result<&Route, Denial> {
        use Denial::Unauthorized;
        let claims = &token.claims;
        if audience.is_empty()
            || claims.aud != audience
            || claims.iat > now
            || now >= claims.exp
            || claims.exp - claims.iat > MAX_LIFETIME
        {
            return Err(Unauthorized);
        }
        let route = self
            .routes
            .iter()
            .find(|r| {
                r.workload == claims.iss && r.project == claims.project && r.sink == claims.sink
            })
            .ok_or(Unauthorized)?;
        let key = route
            .keys
            .iter()
            .find(|k| k.kid == token.kid)
            .ok_or(Unauthorized)?;
        key.verifier
            .verify(token.signed.as_bytes(), &token.signature)
            .map_err(|_| Unauthorized)?;
        if !claims.signals.contains(&signal) || !route.signals.contains(&signal) {
            return Err(Denial::Forbidden);
        }
        Ok(route)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use p256::ecdsa::{SigningKey, signature::Signer};
    use serde_json::json;

    const AUDIENCE: &str = "urn:example:otlp";

    #[test]
    fn validates_signed_scope_and_key_rotation() {
        let signing = SigningKey::from_slice(&[7; 32]).unwrap();
        let point = signing.verifying_key().to_sec1_point(false);
        let point: &[u8] = point.as_ref();
        let key = json!({
            "kid":"one", "alg":"ES256", "kty":"EC", "crv":"P-256",
            "x": B64.encode(&point[1..33]), "y": B64.encode(&point[33..65])
        });
        let mut route = json!({
            "workload":"work_A", "project":"proj_A", "sink":"a0bc",
            "keys":[key], "signals":["logs"]
        });
        let parse =
            |r: &serde_json::Value| Settings::parse(json!({"routes":[r]}).to_string().as_bytes());
        let settings = parse(&route).unwrap();
        let header = json!({"kid":"one", "alg":"ES256", "typ":"otlp-ingest+jwt"});
        let claims = json!({"iss":"work_A", "aud":AUDIENCE, "project":"proj_A",
            "sink":"a0bc", "signals":["logs","traces"], "iat":100, "exp":200});
        let message = format!(
            "{}.{}",
            B64.encode(header.to_string()),
            B64.encode(claims.to_string())
        );
        let signature: Signature = signing.sign(message.as_bytes());
        let raw = format!("{}.{}", message, B64.encode(signature.to_bytes()));
        let token = Token::parse(&raw).unwrap();
        let dest = settings
            .select(&token, AUDIENCE, Signal::Logs, 100)
            .unwrap();
        assert_eq!(dest.binding(), "SPIRAL_OIDC_work_A");
        assert_eq!(
            dest.endpoint(Signal::Logs),
            "https://o11y.spiral.build/projects/proj_A/sinks/a0bc/workloads/work_A/v1/logs"
        );
        assert_eq!(
            settings.select(&token, AUDIENCE, Signal::Traces, 150).err(),
            Some(Denial::Forbidden)
        );
        for time in [99, 200] {
            assert_eq!(
                settings.select(&token, AUDIENCE, Signal::Logs, time).err(),
                Some(Denial::Unauthorized)
            );
        }
        route["keys"][0]["kid"] = json!("two");
        assert_eq!(
            parse(&route)
                .unwrap()
                .select(&token, AUDIENCE, Signal::Logs, 150)
                .err(),
            Some(Denial::Unauthorized)
        );
        route["keys"] = json!([key, key]);
        assert!(parse(&route).is_none());
        route["keys"] = json!([key]);
        route["keys"][0]["d"] = json!("private");
        assert!(parse(&route).is_none());
        route["keys"] = json!([key]);
        route["keys"][0]["x"] = json!("truncated");
        assert!(parse(&route).is_none());
        route["keys"] = json!([key]);
        route["project"] = json!("../proj_B");
        assert!(parse(&route).is_none());
    }

    #[test]
    fn bounds_oidc_assertion_reuse_by_exp_and_refresh_margin() {
        let jwt = |payload: serde_json::Value| {
            format!(
                "{}.{}.sig",
                B64.encode(r#"{"alg":"RS256"}"#),
                B64.encode(payload.to_string())
            )
        };
        assert_eq!(
            assertion_reuse_until(&jwt(json!({"exp": 1300})), 1000),
            Some(1240)
        );
        assert_eq!(
            assertion_reuse_until(&jwt(json!({"exp": 5000})), 1000),
            Some(1300)
        );
        assert_eq!(
            assertion_reuse_until(&jwt(json!({"exp": 1060})), 1000),
            None
        );
        assert_eq!(assertion_reuse_until(&jwt(json!({"exp": 999})), 1000), None);
        assert_eq!(assertion_reuse_until(&jwt(json!({"sub": "x"})), 1000), None);
        assert_eq!(assertion_reuse_until("opaque-token", 1000), None);
        assert_eq!(
            assertion_reuse_until(&format!("{}.extra", jwt(json!({"exp": 1300}))), 1000),
            None
        );
    }
}
