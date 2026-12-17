//! Resolve the operator's OTLP routing policy using only a dedicated reader
//! Workload. The exporter and its telemetry never reach this endpoint.
use std::collections::HashSet;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use futures::{StreamExt, TryStreamExt, stream};
use o11y_api::objects::{ForwarderKey, ForwarderRoute, ForwarderSettings, O11yError, Signal};
use o11y_auth::{AdmissionError, WorkloadTokens};
use o11y_model::SinkTag;
use reqwest_middleware::ClientWithMiddleware;
use ring::{agreement, rand};
use serde::Deserialize;
use spiral::api::workloads::{Key, PageRequest, WorkloadsClient, WorkloadsError};
use spiral_contract::{auth::AuthHeader, call::CallError};

use super::{ControlResult, unavailable};

/// Operator configuration. Neither a request nor a token claim chooses which
/// Workload to impersonate, or which Projects or keys to enumerate.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Config {
    reader_workload: String,
    routes: Vec<Grant>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Grant {
    project: String,
    sink: String,
    workload: String,
    signals: Vec<Signal>,
    key_ids: Vec<String>,
}

fn valid_id(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && !matches!(s, "." | "..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn workload(s: &str) -> bool {
    valid_id(s) && s.strip_prefix("work_").is_some_and(|id| !id.is_empty())
}

impl Config {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        let config: Self = serde_json::from_str(raw).ok()?;
        if !workload(&config.reader_workload) || config.routes.len() > 64 {
            return None;
        }
        let mut producers = HashSet::from([config.reader_workload.as_str()]);
        let mut sinks = HashSet::new();
        for route in &config.routes {
            if !workload(&route.workload)
                || !producers.insert(&route.workload)
                || !valid_id(&route.project)
                || route.sink.parse::<SinkTag>().is_err()
                || !sinks.insert((&route.project, &route.sink))
                || !(1..=3).contains(&route.signals.len())
                || route
                    .signals
                    .iter()
                    .enumerate()
                    .any(|(i, s)| matches!(s, Signal::Unknown(_)) || route.signals[..i].contains(s))
                || !(1..=8).contains(&route.key_ids.len())
                || route.key_ids.iter().enumerate().any(|(i, id)| {
                    !(1..=128).contains(&id.len())
                        || id.chars().any(char::is_control)
                        || route.key_ids[..i].contains(id)
                })
            {
                return None;
            }
        }
        Some(config)
    }
}

pub(crate) struct Forwarder {
    config: Config,
    http: ClientWithMiddleware,
    issuer: String,
    resource: String,
    workloads: WorkloadsClient,
}

impl Forwarder {
    pub(crate) fn new(
        config: Config,
        http: ClientWithMiddleware,
        api: &str,
        issuer: String,
        resource: String,
    ) -> ControlResult<Self> {
        let workloads =
            WorkloadsClient::from_transport(api, http.clone()).map_err(|_| unavailable())?;
        WorkloadTokens::new(http.clone(), &issuer, vec![resource.clone()])
            .map_err(|_| unavailable())?;
        Ok(Self {
            config,
            http,
            issuer,
            resource,
            workloads,
        })
    }

    pub(crate) async fn settings(&self, auth: AuthHeader) -> ControlResult<ForwarderSettings> {
        let denied = || O11yError::Unauthenticated {};
        let (scheme, assertion) = auth.as_str().split_once(' ').ok_or_else(denied)?;
        if !scheme.eq_ignore_ascii_case("bearer")
            || assertion.is_empty()
            || assertion.bytes().any(|b| b.is_ascii_whitespace())
        {
            return Err(denied());
        }

        // Exchange afresh on each settings refresh. Spiral checks the assertion
        // against the reader's trust policy. Never reuse an intake credential.
        let token =
            WorkloadTokens::new(self.http.clone(), &self.issuer, vec![self.resource.clone()])
                .map_err(|_| unavailable())?
                .token(&self.config.reader_workload, assertion)
                .await
                .map_err(|e| match e {
                    AdmissionError::Unauthorized => denied(),
                    _ => unavailable(),
                })?;
        let reader = AuthHeader::new(format!("Bearer {}", token.expose_secret()));
        let routes = stream::iter(0..self.config.routes.len())
            .map(|index| self.route(&self.config.routes[index], &reader))
            .buffered(8)
            .try_filter_map(|route| std::future::ready(Ok(route)))
            .try_collect()
            .await?;
        let settings = ForwarderSettings { routes };
        if serde_json::to_vec(&settings)
            .map_err(|_| unavailable())?
            .len()
            > 256 * 1024
        {
            return Err(unavailable());
        }
        Ok(settings)
    }

    async fn route(
        &self,
        grant: &Grant,
        reader: &AuthHeader,
    ) -> ControlResult<Option<ForwarderRoute>> {
        let Some(producer) = visible(
            self.workloads
                .read_workload_http(reader.clone(), grant.workload.clone())
                .await,
        )?
        else {
            return Ok(None);
        };
        if producer.id != grant.workload || producer.project_id != grant.project {
            return Ok(None);
        }
        let mut keys = vec![];
        let mut page_token = None;
        let mut seen = HashSet::new();
        loop {
            let request = PageRequest {
                page_size: Some(100),
                page_token,
            };
            let Some(page) = visible(
                self.workloads
                    .list_keys_http(reader.clone(), grant.workload.clone(), request)
                    .await,
            )?
            else {
                return Ok(None);
            };
            for key in page.items {
                if key.workload_id != grant.workload || !grant.key_ids.contains(&key.kid) {
                    continue;
                }
                if let Some(key) = public_key(key) {
                    if keys.iter().any(|k: &ForwarderKey| k.kid == key.kid) {
                        return Err(unavailable());
                    }
                    keys.push(key);
                }
            }
            let Some(next) = page.next_page_token else {
                break;
            };
            if next.is_empty() || seen.len() >= 15 || !seen.insert(next.clone()) {
                return Err(unavailable());
            }
            page_token = Some(next);
        }
        Ok((!keys.is_empty()).then(|| ForwarderRoute {
            project: grant.project.clone(),
            sink: grant.sink.clone(),
            workload: grant.workload.clone(),
            signals: grant.signals.clone(),
            keys,
        }))
    }
}

// Revoked visibility removes just that destination. A transport or protocol
// failure must never masquerade as an authoritative empty settings snapshot.
fn visible<T>(result: Result<T, CallError<WorkloadsError>>) -> ControlResult<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(CallError::Service(e)) if matches!(e.status(), 403 | 404) => Ok(None),
        Err(CallError::UnknownRemote(e)) if matches!(e.status(), 403 | 404) => Ok(None),
        Err(_) => Err(unavailable()),
    }
}

fn public_key(key: Key) -> Option<ForwarderKey> {
    let jwk = key.jwk;
    if key.kid.is_empty()
        || jwk["kid"] != key.kid
        || jwk["kty"] != "EC"
        || jwk["crv"] != "P-256"
        || jwk.get("alg").is_some_and(|a| a != "ES256")
        || jwk.get("use").is_some_and(|u| u != "sig")
        || jwk.get("key_ops").is_some_and(|ops| {
            !ops.as_array()
                .is_some_and(|list| list.iter().any(|op| op == "verify"))
        })
        || jwk.get("d").is_some()
    {
        return None;
    }
    let coordinate = |name: &str| {
        let s = jwk[name].as_str()?;
        let bytes = <[u8; 32]>::try_from(URL_SAFE_NO_PAD.decode(s).ok()?).ok()?;
        (s.len() == 43).then_some((s.to_owned(), bytes))
    };
    let (x, x_bytes) = coordinate("x")?;
    let (y, y_bytes) = coordinate("y")?;
    if !valid_p256_point(&x_bytes, &y_bytes) {
        return None;
    }
    // Project only the public fields, never the platform's arbitrary JSON.
    Some(ForwarderKey {
        kid: key.kid,
        alg: "ES256".into(),
        kty: "EC".into(),
        crv: "P-256".into(),
        x,
        y,
    })
}

// Verify the uncompressed SEC1 point lies on P-256 so one malformed Workload JWK is omitted
// instead of breaking settings parsing for every Project sharing the forwarder.
fn valid_p256_point(x: &[u8; 32], y: &[u8; 32]) -> bool {
    let mut point = [0_u8; 65];
    point[0] = 0x04;
    point[1..33].copy_from_slice(x);
    point[33..].copy_from_slice(y);
    let rng = rand::SystemRandom::new();
    let Ok(private) = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng) else {
        return false;
    };
    agreement::agree_ephemeral(
        private,
        &agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, &point),
        |_| (),
    )
    .is_ok()
}

#[cfg(test)]
mod tests;
