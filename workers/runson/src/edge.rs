use super::{BodyError, LIMIT, PROTOBUF, authorized, decode, encoding, endpoint, signal_path};
use futures_util::StreamExt;
use wasm_bindgen::prelude::*;
use worker::{
    Context, Env, Fetch, Headers, Method, Request, RequestInit, RequestRedirect, Response, Result,
    event, js_sys,
};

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
    let path = req.path();
    if !signal_path(&path) || req.url()?.query().is_some() {
        return Response::error("unknown endpoint", 404);
    }
    if req.method() != Method::Post {
        let response = Response::error("POST required", 405)?;
        response.headers().set("Allow", "POST")?;
        return Ok(response);
    }
    let headers = req.headers();
    let key = headers.get("x-ingest-key")?.unwrap_or_default();
    if !authorized(&env.secret("INGEST_KEY")?.to_string(), &key) {
        return Response::error("unauthorized", 401);
    }
    let Some(url) = endpoint(
        &env.var("PROJECT_ID")?.to_string(),
        &env.var("SINK_TAG")?.to_string(),
        &env.var("WORKLOAD_ID")?.to_string(),
        &path,
    ) else {
        return Response::error("sink unavailable", 503);
    };
    let Some(coding) = encoding(
        &headers.get("content-type")?.unwrap_or_default(),
        headers.get("content-encoding")?.as_deref(),
    ) else {
        return Response::error("expected OTLP protobuf, identity or gzip", 415);
    };
    if !env
        .rate_limiter("INGEST_LIMIT")?
        .limit("runson".into())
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

    let oidc: Oidc = js_sys::Reflect::get(env, &"SPIRAL_OIDC".into())?.unchecked_into();
    let token = oidc
        .token()
        .await?
        .as_string()
        .filter(|s| !s.is_empty())
        .ok_or("missing token")?;
    // Never forward client-supplied headers or follow redirects with a platform credential.
    let headers = Headers::new();
    headers.set("Authorization", &format!("Bearer {token}"))?;
    headers.set("Content-Type", PROTOBUF)?;
    let request = Request::new_with_init(
        &url,
        RequestInit::new()
            .with_method(Method::Post)
            .with_redirect(RequestRedirect::Manual)
            .with_headers(headers)
            .with_body(Some(js_sys::Uint8Array::from(bytes.as_slice()).into())),
    )?;
    let timeout = web_sys::AbortSignal::timeout_with_u32(35_000).into();
    let upstream = Fetch::Request(request).send_with_signal(&timeout).await?;
    relay(upstream)
}

// Keep OTLP partial success and backoff. A proxy redirect or HTML error page is never an ack.
fn relay(upstream: Response) -> Result<Response> {
    let status = upstream.status_code();
    if status != 200 && !(400..=599).contains(&status) {
        return Response::error("unexpected intake response", 502);
    }
    let headers = Headers::new();
    if let Some(delay) = upstream.headers().get("Retry-After")? {
        headers.set("Retry-After", &delay)?;
    }
    if upstream
        .headers()
        .get("Content-Type")?
        .is_some_and(|v| v.eq_ignore_ascii_case(PROTOBUF))
    {
        headers.set("Content-Type", PROTOBUF)?;
        return Ok(upstream.with_headers(headers));
    }
    Ok(Response::empty()?
        .with_status(if status == 200 { 502 } else { status })
        .with_headers(headers))
}
