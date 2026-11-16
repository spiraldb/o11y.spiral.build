use axum::http::{HeaderMap, HeaderValue, header};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use cookie::{Cookie, CookieJar, Key, SameSite, time::Duration};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::time::{SystemTime, UNIX_EPOCH};

use super::RuntimeError;

pub(super) const WEEK: u64 = 7 * 24 * 60 * 60;
pub(super) const SESSION: &str = "__Host-o11y-session";
pub(super) const LOGIN: &str = "__Host-o11y-login";

pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(in crate::runtime) fn cookie_key(value: &str) -> Result<Key, RuntimeError> {
    let bytes = STANDARD
        .decode(value.split_ascii_whitespace().collect::<String>())
        .map_err(|_| RuntimeError::Configuration)?;
    if bytes.len() != 64 {
        return Err(RuntimeError::Configuration);
    }
    Ok(Key::from(&bytes))
}

#[derive(Deserialize, Serialize)]
struct Envelope<T> {
    binding: String,
    expiry: u64,
    value: T,
}

pub(super) struct Cookies {
    pub key: Key,
    pub binding: String,
}

fn cookie(name: &str, value: String, lifetime: u64) -> Cookie<'static> {
    Cookie::build((name.to_owned(), value))
        .path("/")
        .http_only(true)
        .secure(true)
        .same_site(if name == LOGIN {
            SameSite::Lax
        } else {
            SameSite::Strict
        })
        .max_age(Duration::seconds(lifetime as i64))
        .build()
}

pub(super) fn clear(name: &str) -> HeaderValue {
    HeaderValue::from_str(&cookie(name, String::new(), 0).to_string())
        .expect("fixed cookie attributes")
}

impl Cookies {
    pub fn seal<T: Serialize>(&self, name: &str, value: T, expiry: u64) -> Option<HeaderValue> {
        let maximum = if name == LOGIN { 600 } else { WEEK };
        let lifetime = expiry
            .checked_sub(now())
            .filter(|ttl| (1..=maximum).contains(ttl))?;
        let payload = serde_json::to_string(&Envelope {
            binding: self.binding.clone(),
            expiry,
            value,
        })
        .ok()?;
        let mut jar = CookieJar::new();
        jar.private_mut(&self.key)
            .add(cookie(name, payload, lifetime));
        let wire = jar.get(name)?.to_string();
        // Keep the entire Set-Cookie line within the browser's per-cookie size budget.
        if wire.len() > 4096 {
            return None;
        }
        let mut header = HeaderValue::from_str(&wire).ok()?;
        header.set_sensitive(true);
        Some(header)
    }

    pub fn open<T: DeserializeOwned>(&self, headers: &HeaderMap, name: &str) -> Option<T> {
        let mut value = None;
        for header in headers.get_all(header::COOKIE) {
            for field in header.as_bytes().split(|&byte| byte == b';') {
                let field = field.trim_ascii();
                let Some(index) = field.iter().position(|&byte| byte == b'=') else {
                    continue;
                };
                if &field[..index] == name.as_bytes() {
                    let data = &field[index + 1..];
                    if value.is_some() || data.len() > 4096 {
                        return None;
                    }
                    value = Some(std::str::from_utf8(data).ok()?);
                }
            }
        }
        let jar = CookieJar::new();
        let decoded = jar
            .private(&self.key)
            .decrypt(Cookie::new(name.to_owned(), value?.to_owned()))?;
        let envelope: Envelope<T> = serde_json::from_str(decoded.value()).ok()?;
        (envelope.binding == self.binding && envelope.expiry > now()).then_some(envelope.value)
    }
}
