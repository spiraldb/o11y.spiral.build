//! Optional confidential OAuth transport for same-origin browser requests.
mod cookies;
mod oauth;

use super::{RuntimeConfig, RuntimeError, api_error};
use axum::{
    Form, Router,
    body::{Body, to_bytes},
    extract::{Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
pub(super) use cookies::cookie_key;
use cookies::{Cookies, LOGIN, SESSION, clear, now};
use o11y_api::objects::O11yError;
use o11y_auth::DelegatedAuthenticator;
use oauth::{ClientKey, Pending};
use serde::{Deserialize, Serialize};
use spiral::AuthHeader;
use std::{sync::Arc, time::Duration};
use url::Url;
use uuid::Uuid;

const SESSION_PATH: &str = "/api/browser/session";
const MARKER: &str = "x-o11y-session";

pub(super) struct Sessions {
    origin: String,
    callback: String,
    issuer: String,
    resource: String,
    client_id: String,
    cookies: Cookies,
    signing: ClientKey,
    http: reqwest::Client,
    delegated: DelegatedAuthenticator,
}

#[derive(Serialize, Deserialize)]
struct Session {
    token: String,
    marker: Uuid,
    expiry: u64,
}

impl Sessions {
    pub(super) fn new(
        origin: String,
        key: cookie::Key,
        config: &RuntimeConfig,
        jwk: &str,
    ) -> Result<Self, RuntimeError> {
        let issuer = config.auth.as_str().trim_end_matches('/').to_owned();
        let resource = config.api.as_str().trim_end_matches('/').to_owned();
        let client_id = config.application_id.to_string();
        let cookies = Cookies {
            key,
            binding: format!("v1 {origin} {client_id} {issuer} {resource}"),
        };
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(8))
            .build()
            .map_err(|_| RuntimeError::Configuration)?;
        Ok(Self {
            callback: format!("{origin}/oauth/cookie/callback"),
            signing: ClientKey::new(jwk)?,
            http,
            cookies,
            client_id,
            origin,
            issuer,
            resource,
            delegated: DelegatedAuthenticator::new(
                config.application_id.clone(),
                config.api.clone(),
                config.auth.clone(),
                None,
            )
            .map_err(|_| RuntimeError::Configuration)?,
        })
    }
    pub(super) fn router(self, api: Router) -> Router {
        let state = Arc::new(self);
        // Preserve the platform routes and wire formats used by the public SDK components.
        let platform = Router::new()
            .route("/api/apps/user/installation", get(installation))
            .route(
                "/api/apps/user/installations/{installation_id}/projects/list",
                post(projects),
            )
            .route("/oauth/cookie/userinfo", get(userinfo))
            .with_state(state.clone());
        api.merge(platform)
            .layer(middleware::from_fn_with_state(state.clone(), credential))
            .merge(
                Router::new()
                    .route("/oauth/cookie/login", post(login))
                    .route("/oauth/cookie/callback", get(callback))
                    .with_state(state),
            )
            .layer(middleware::from_fn(|req: Request, next: Next| async move {
                let mut response = next.run(req).await;
                response.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, no-store"),
                );
                response.headers_mut().insert(
                    header::REFERRER_POLICY,
                    HeaderValue::from_static("no-referrer"),
                );
                response
            }))
    }
}

fn same_origin(headers: &HeaderMap, origin: &str) -> bool {
    headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) == Some(origin)
}

#[derive(Deserialize)]
struct Login {
    #[serde(rename = "returnTo")]
    return_to: Option<String>,
    prompt: Option<String>,
}

fn return_path(origin: &str, requested: &str) -> String {
    if requested.len() > 1100
        || !requested.starts_with('/')
        || requested.starts_with("//")
        || requested.contains('\\')
        || requested.chars().any(char::is_control)
    {
        return "/".into();
    }
    let Ok(url) = Url::parse(&format!("{origin}{requested}")) else {
        return "/".into();
    };
    if url.origin().ascii_serialization() == origin
        && (matches!(url.path(), "/" | "/setup") || url.path().starts_with("/explore/"))
    {
        return url[url::Position::BeforePath..].to_owned();
    }
    "/".into()
}

async fn login(
    State(app): State<Arc<Sessions>>,
    headers: HeaderMap,
    Form(input): Form<Login>,
) -> Response {
    if !same_origin(&headers, &app.origin) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let return_to = return_path(&app.origin, input.return_to.as_deref().unwrap_or("/"));
    let Some((pending, location)) =
        app.authorization(return_to, input.prompt.as_deref() == Some("consent"))
    else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Some(cookie) = app.cookies.seal(LOGIN, pending, now() + 600) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let mut response = Redirect::to(location.as_str()).into_response();
    response.headers_mut().insert(header::SET_COOKIE, cookie);
    response
}

#[derive(Deserialize)]
struct Callback {
    code: Option<String>,
    state: Option<String>,
    iss: Option<String>,
    error: Option<String>,
}
async fn callback(
    State(app): State<Arc<Sessions>>,
    headers: HeaderMap,
    Query(input): Query<Callback>,
) -> Response {
    let mut response = match complete(&app, &headers, input).await {
        Ok((location, cookie)) => {
            let mut response = Redirect::to(&location).into_response();
            response.headers_mut().append(header::SET_COOKIE, cookie);
            response
        }
        Err(status) => (status, Html("<p>Spiral sign-in could not be completed.</p><a href='/'>Return to Observability</a>")).into_response(),
    };
    response
        .headers_mut()
        .append(header::SET_COOKIE, clear(LOGIN));
    response
}
async fn complete(
    app: &Sessions,
    headers: &HeaderMap,
    input: Callback,
) -> Result<(String, HeaderValue), StatusCode> {
    let pending = app
        .cookies
        .open::<Pending>(headers, LOGIN)
        .ok_or(StatusCode::BAD_REQUEST)?;
    if input.error.is_some()
        || input.iss.as_deref() != Some(&app.issuer)
        || input.state.as_deref() != Some(&pending.state)
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let code = input
        .code
        .filter(|c| !c.is_empty())
        .ok_or(StatusCode::BAD_REQUEST)?;
    let started = now();
    let issued = app
        .exchange(code, pending.verifier)
        .await
        .ok_or(StatusCode::BAD_GATEWAY)?;
    if !issued.token_type.eq_ignore_ascii_case("bearer")
        || issued
            .resource
            .as_deref()
            .is_some_and(|v| v.trim_end_matches('/') != app.resource)
    {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let token = issued.access_token.expose_secret();
    let delegated = app
        .delegated
        .authenticate(&AuthHeader::new(format!("Bearer {token}")))
        .await
        .map_err(|err| {
            StatusCode::from_u16(err.http_status()).unwrap_or(StatusCode::SERVICE_UNAVAILABLE)
        })?;
    let expiry = (delegated.expires_at_unix_nanos() / 1_000_000_000)
        .min(started + issued.expires_in.unwrap_or(900).min(900));
    let cookie = app
        .cookies
        .seal(
            SESSION,
            Session {
                token: token.to_owned(),
                marker: Uuid::new_v4(),
                expiry,
            },
            expiry,
        )
        .ok_or(StatusCode::BAD_GATEWAY)?;
    Ok((return_path(&app.origin, &pending.return_to), cookie))
}

async fn credential(State(app): State<Arc<Sessions>>, mut req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let platform = path.starts_with("/api/apps/") || path == "/oauth/cookie/userinfo";
    let identity = path == SESSION_PATH;
    let ending = identity && req.method() == Method::DELETE;
    let session = app.cookies.open::<Session>(req.headers(), SESSION);
    if req.headers().contains_key(header::AUTHORIZATION) {
        if platform || ending || session.is_some() {
            return api_error(O11yError::InvalidArgument {});
        }
        return next.run(req).await;
    }
    if !matches!(*req.method(), Method::GET | Method::HEAD)
        && (session.is_some() || ending)
        && !same_origin(req.headers(), &app.origin)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(session) = session else {
        if ending {
            let mut response = axum::Json(()).into_response();
            response
                .headers_mut()
                .append(header::SET_COOKIE, clear(SESSION));
            return response;
        }
        if platform {
            return api_error(O11yError::Unauthenticated {});
        }
        return next.run(req).await;
    };
    let marker = session.marker.to_string();
    if !(identity && req.method() == Method::GET)
        && req.headers().get(MARKER).and_then(|v| v.to_str().ok()) != Some(&marker)
    {
        return api_error(O11yError::Unauthenticated {});
    }
    if ending {
        let mut response = if app.revoke(&session.token).await.is_some() {
            axum::Json(()).into_response()
        } else {
            api_error(O11yError::Unavailable {})
        };
        response
            .headers_mut()
            .append(header::SET_COOKIE, clear(SESSION));
        return response;
    }
    let Ok(mut bearer) = HeaderValue::from_str(&format!("Bearer {}", session.token)) else {
        return api_error(O11yError::Unauthenticated {});
    };
    bearer.set_sensitive(true);
    req.headers_mut().remove(header::COOKIE);
    req.headers_mut().insert(header::AUTHORIZATION, bearer);
    let mut response = next.run(req).await;
    if identity && response.status().is_success() {
        response.headers_mut().insert(
            "x-o11y-session-expiry",
            HeaderValue::from_str(&session.expiry.to_string()).expect("integer header"),
        );
        response
            .headers_mut()
            .insert(MARKER, HeaderValue::from_str(&marker).expect("UUID header"));
    }
    response
}

// These fixed upstream paths implement existing public Spiral/OIDC operations. Request-selected
// destinations, upstream cookies, redirects and arbitrary platform routes are never forwarded.
async fn userinfo(State(app): State<Arc<Sessions>>, headers: HeaderMap) -> Response {
    forward(&app, &headers, format!("{}/userinfo", app.issuer), None).await
}
async fn installation(State(app): State<Arc<Sessions>>, headers: HeaderMap) -> Response {
    forward(
        &app,
        &headers,
        format!("{}/api/apps/user/installation", app.resource),
        None,
    )
    .await
}
async fn projects(
    State(app): State<Arc<Sessions>>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    if id.is_empty()
        || id.len() > 256
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let (parts, body) = req.into_parts();
    let Ok(bytes) = to_bytes(body, 16 * 1024).await else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    forward(
        &app,
        &parts.headers,
        format!(
            "{}/api/apps/user/installations/{id}/projects/list",
            app.resource
        ),
        Some(bytes),
    )
    .await
}
async fn forward(
    app: &Sessions,
    headers: &HeaderMap,
    url: String,
    body: Option<bytes::Bytes>,
) -> Response {
    let Some(auth) = headers.get(header::AUTHORIZATION) else {
        return api_error(O11yError::Unauthenticated {});
    };
    let call = match body {
        Some(body) => app
            .http
            .post(url)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body),
        None => app.http.get(url),
    };
    let Ok(upstream) = call
        .header(header::AUTHORIZATION, auth)
        .header(header::ACCEPT, "application/json")
        .send()
        .await
    else {
        return api_error(O11yError::Unavailable {});
    };
    let status = upstream.status();
    if status.is_redirection() || status.is_server_error() {
        return api_error(O11yError::Unavailable {});
    }
    if !status.is_success() {
        return status.into_response();
    }
    let Some(bytes) = bounded_bytes(upstream, 1024 * 1024).await else {
        return api_error(O11yError::Unavailable {});
    };
    (
        status,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        Body::from(bytes),
    )
        .into_response()
}
async fn bounded_bytes(mut response: reqwest::Response, limit: usize) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > limit - bytes.len() {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    Some(bytes)
}

#[cfg(test)]
mod tests;
