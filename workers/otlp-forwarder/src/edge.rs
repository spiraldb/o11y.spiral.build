use super::{BodyError, LIMIT, PROTOBUF, Signal, decode, encoding};
use futures_util::StreamExt;
use wasm_bindgen::prelude::*;
use worker::{
    Context, Env, Fetch, Headers, Method, Request, RequestInit, RequestRedirect, Response, Result,
    event, js_sys,
};

use crate::auth::{Denial, Settings, Token, assertion_reuse_until};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

const TTL: u64 = 300;
const SETTINGS_LIMIT: usize = 256 * 1024;

struct CachedAssertion {
    until: u64,
    token: Rc<str>,
}

#[derive(Default)]
struct Cache {
    value: Option<(u64, Rc<Settings>)>,
    retry_at: u64,
    assertions: HashMap<String, CachedAssertion>,
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::default();
}

fn now() -> u64 {
    (js_sys::Date::now() / 1000.0) as u64
}

// A suspended request owns its own I/O in workerd. Only share immutable parsed
// settings. Bound refresh attempts on a cold start, expiry or upstream error.
async fn settings(env: &Env) -> Result<Rc<Settings>> {
    let start = now();
    let hit = CACHE.with_borrow_mut(|cache| -> Result<_> {
        if let Some((until, settings)) = &cache.value
            && *until > start
        {
            return Ok(Some(settings.clone()));
        }
        cache.value = None;
        if cache.retry_at > start {
            return Err("settings unavailable".into());
        }
        cache.retry_at = start.saturating_add(5);
        Ok(None)
    })?;
    if let Some(settings) = hit {
        return Ok(settings);
    }

    let fetched = async {
        let token = assertion(env, "O11Y_SETTINGS_OIDC").await?;
        crate::auth::get_forwarder_settings(&token).await
    }
    .await;
    let settings = match fetched {
        Ok(settings) => Rc::new(settings),
        Err(err) => {
            let backoff = now().saturating_add(5);
            CACHE.with_borrow_mut(|cache| cache.retry_at = cache.retry_at.max(backoff));
            return Err(err);
        }
    };
    let until = start.saturating_add(TTL);
    CACHE.with_borrow_mut(|cache| {
        if cache
            .value
            .as_ref()
            .is_none_or(|(existing, _)| until >= *existing)
        {
            cache.value = Some((until, settings.clone()));
            let current = now();
            cache.assertions.retain(|binding, entry| {
                entry.until > current && settings.routes.iter().any(|r| r.binding() == *binding)
            });
        }
    });
    Ok(settings)
}

async fn cached_assertion(env: &Env, binding: &str) -> Result<(Rc<str>, bool)> {
    let current = now();
    if let Some(token) = CACHE.with_borrow_mut(|cache| {
        if let Some(entry) = cache.assertions.get(binding) {
            if entry.until > current {
                return Some(entry.token.clone());
            }
            cache.assertions.remove(binding);
        }
        None
    }) {
        return Ok((token, true));
    }
    let token: Rc<str> = assertion(env, binding).await?.into();
    store_assertion(binding, &token, now());
    Ok((token, false))
}

fn store_assertion(binding: &str, token: &Rc<str>, current: u64) {
    let Some(until) = assertion_reuse_until(token, current) else {
        return;
    };
    CACHE.with_borrow_mut(|cache| {
        if cache
            .assertions
            .get(binding)
            .is_none_or(|existing| until >= existing.until)
        {
            cache.assertions.insert(
                binding.to_owned(),
                CachedAssertion {
                    until,
                    token: token.clone(),
                },
            );
        }
    });
}

fn evict_assertion(binding: &str, token: &str) {
    CACHE.with_borrow_mut(|cache| {
        if cache
            .assertions
            .get(binding)
            .is_some_and(|entry| &*entry.token == token)
        {
            cache.assertions.remove(binding);
        }
    });
}

// Bounded transport for the generated settings reader. No forwarding of
// caller headers, redirects or credentials to caller-selected URLs.
pub(crate) async fn get_json(url: &str, token: &str) -> Result<Vec<u8>> {
    let headers = Headers::new();
    headers.set("Authorization", &format!("Bearer {token}"))?;
    headers.set("Cache-Control", "no-store")?;
    let request = Request::new_with_init(
        url,
        RequestInit::new()
            .with_method(Method::Get)
            .with_headers(headers)
            .with_redirect(RequestRedirect::Manual),
    )?;
    let timeout = web_sys::AbortSignal::timeout_with_u32(3000).into();
    let mut response = Fetch::Request(request).send_with_signal(&timeout).await?;
    if response.status_code() != 200
        || !response.headers().get("Content-Type")?.is_some_and(|s| {
            s.split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .eq_ignore_ascii_case("application/json")
        })
    {
        return Err("settings unavailable".into());
    }
    let mut stream = response.stream()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        if chunk.len() > SETTINGS_LIMIT - bytes.len() {
            return Err("settings too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn assertion(env: &Env, binding: &str) -> Result<String> {
    let oidc = js_sys::Reflect::get(env, &binding.into())?;
    if !oidc.is_object() {
        return Err("missing binding".into());
    }
    let oidc: Oidc = oidc.unchecked_into();
    oidc.token()
        .await?
        .as_string()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing token".into())
}

// workers-rs does not yet expose an oidc_tokens binding.
#[wasm_bindgen]
extern "C" {
    type Oidc;
    #[wasm_bindgen(method, structural, catch, js_name = getToken)]
    async fn token(this: &Oidc) -> std::result::Result<JsValue, JsValue>;
}

#[event(fetch)]
async fn fetch(req: Request, env: Env, _: Context) -> Result<Response> {
    // Binding and transport errors can contain credential details. Never reflect or log them.
    match export(req, &env).await {
        Ok(response) => Ok(response),
        Err(_) => Response::error("telemetry intake unavailable", 503),
    }
}

async fn export(mut req: Request, env: &Env) -> Result<Response> {
    let Some(signal) =
        Signal::parse(&req.path()).filter(|_| req.url().is_ok_and(|u| u.query().is_none()))
    else {
        return Response::error("unknown endpoint", 404);
    };
    if req.method() != Method::Post {
        let response = Response::error("POST required", 405)?;
        response.headers().set("Allow", "POST")?;
        return Ok(response);
    }
    let headers = req.headers();
    let key = headers.get("x-ingest-key")?.unwrap_or_default();
    let Some(token) = Token::parse(&key) else {
        return Response::error("unauthorized", 401);
    };
    let audience = env.var("INGEST_AUDIENCE")?.to_string();
    if audience.is_empty() {
        return Response::error("forwarder not configured", 503);
    }
    let settings = settings(env).await?;
    let route = match settings.select(&token, &audience, signal, now()) {
        Ok(route) => route,
        Err(Denial::Unauthorized) => return Response::error("unauthorized", 401),
        Err(Denial::Forbidden) => return Response::error("signal not allowed", 403),
    };
    let Some(coding) = encoding(
        &headers.get("content-type")?.unwrap_or_default(),
        headers.get("content-encoding")?.as_deref(),
    ) else {
        return Response::error("expected OTLP protobuf, identity or gzip", 415);
    };
    if !env
        .rate_limiter("INGEST_LIMIT")?
        .limit(format!("{}:{}", route.project, route.sink))
        .await?
        .success
    {
        let response = Response::error("busy", 429)?;
        response.headers().set("Retry-After", "10")?;
        return Ok(response);
    }

    if headers
        .get("content-length")?
        .is_some_and(|s| !s.parse::<usize>().is_ok_and(|n| n <= LIMIT))
    {
        return Response::error("request too large", 413);
    }
    // Bound the wire size even for chunked requests. An empty OTLP message is valid.
    let mut bytes = Vec::new();
    if req.inner().body().is_some() {
        let mut stream = req.stream()?;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            if chunk.len() > LIMIT - bytes.len() {
                return Response::error("request too large", 413);
            }
            bytes.extend_from_slice(&chunk);
        }
    }
    let bytes = match decode(bytes, coding) {
        Ok(bytes) => bytes,
        Err(BodyError::Invalid) => return Response::error("invalid gzip", 400),
        Err(BodyError::TooLarge) => return Response::error("request too large", 413),
    };

    let binding = route.binding();
    let endpoint = route.endpoint(signal);
    let (token, from_cache) = cached_assertion(env, &binding).await?;
    let mut upstream = forward(&endpoint, &token, &bytes).await?;
    if upstream.status_code() == 401 {
        evict_assertion(&binding, &token);
        if from_cache {
            let fresh: Rc<str> = assertion(env, &binding).await?.into();
            upstream = forward(&endpoint, &fresh, &bytes).await?;
            if upstream.status_code() != 401 {
                store_assertion(&binding, &fresh, now());
            }
        }
    }
    relay(upstream)
}

async fn forward(endpoint: &str, token: &str, bytes: &[u8]) -> Result<Response> {
    // Never forward client-supplied headers or follow redirects with a platform credential.
    let headers = Headers::new();
    headers.set("Authorization", &format!("Bearer {token}"))?;
    headers.set("Content-Type", PROTOBUF)?;
    let request = Request::new_with_init(
        endpoint,
        RequestInit::new()
            .with_method(Method::Post)
            .with_redirect(RequestRedirect::Manual)
            .with_headers(headers)
            .with_body(Some(js_sys::Uint8Array::from(bytes).into())),
    )?;
    let timeout = web_sys::AbortSignal::timeout_with_u32(35_000).into();
    Fetch::Request(request).send_with_signal(&timeout).await
}

// Keep OTLP partial success and backoff. A proxy redirect or HTML error page is never an ack.
fn relay(upstream: Response) -> Result<Response> {
    let status = upstream.status_code();
    if status != 200 && !(400..=599).contains(&status) {
        return Response::error("unexpected intake response", 502);
    }
    let headers = Headers::new();
    let protobuf = upstream.headers().get("Content-Type")?.is_some_and(|v| {
        v.split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .eq_ignore_ascii_case(PROTOBUF)
    });
    if status != 200
        && let Some(delay) = upstream.headers().get("Retry-After")?
    {
        headers.set("Retry-After", &delay)?;
    }
    if protobuf {
        headers.set("Content-Type", PROTOBUF)?;
        return Ok(upstream.with_headers(headers));
    }
    Ok(Response::empty()?
        .with_status(if status == 200 { 502 } else { status })
        .with_headers(headers))
}
