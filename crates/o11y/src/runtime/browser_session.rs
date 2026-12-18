//! OAuth authorization code flow with PKCE for same-origin browser requests, and appkit's session
//! contract: `GET /session`, `POST /oauth/cookie/login`, `GET /oauth/cookie/callback` and
//! `POST /oauth/cookie/logout`. The page holds no token; every request it sends with the session
//! cookie gets the session's access token here, renewed from the grant when it has expired.
mod cookies;
mod oauth;
mod relay;

use super::{RuntimeConfig, RuntimeError, api_error};
use axum::{
    Form, Router,
    body::{Body, to_bytes},
    extract::{Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{any, get, post},
};
pub(super) use cookies::cookie_key;
use cookies::{Cookies, LOGIN, SESSION, WEEK, clear, now};
use o11y_api::objects::O11yError;
use o11y_auth::DelegatedAuthenticator;
use oauth::{Pending, Prompt};
use relay::CATALOG_PREFIX;
pub(super) use relay::{RELAY_BODY_LIMIT, SCANDAL_PREFIX};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use spiral::AuthHeader;
use spiral::auth::{OAuth2Grant, OAuth2TokenResponse};
use spiral::scandal::wire::CAPABILITY_AUDIENCE;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use url::Url;
use uuid::Uuid;

/// How long a renewal's result answers the same session's concurrent requests.
const RENEWAL_REUSE: u64 = 60;
/// `/session` renews a token this close to expiry. `SpiralApp` reads it once per tab focus, so
/// most renewals happen in that one request rather than in several concurrent ones, which
/// different replicas could serve.
const SESSION_REFRESH_WITHIN: u64 = 300;

pub(super) struct Sessions {
    origin: String,
    callback: String,
    issuer: String,
    api: String,
    /// The ScanDAL the browser's Table reads are relayed to.
    scandal: String,
    resource: String,
    client_id: String,
    cookies: Cookies,
    http: reqwest::Client,
    relay: reqwest::Client,
    delegated: DelegatedAuthenticator,
    /// The latest renewal of each session, so concurrent requests spend its grant once. The
    /// issuer rotates the grant on every refresh, and a public client has no grace period for a
    /// grant that was just rotated. This covers one process: replicas serving the same session at
    /// the same moment can still race.
    renewals: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<Option<Renewed>>>>>,
}

#[derive(Clone)]
struct Renewed {
    at: u64,
    access: Access,
    cookies: Vec<HeaderValue>,
}

/// Who signed in, as their verified access token says.
struct Identity {
    user_id: String,
    organization_id: String,
    expires_at: u64,
}

#[derive(Serialize, Deserialize)]
struct Session {
    marker: Uuid,
    expiry: u64,
    user: String,
    organization: String,
}

fn access_name(marker: Uuid) -> String {
    format!("__Host-o11y-access-{marker}")
}
fn grant_name(marker: Uuid) -> String {
    format!("__Host-o11y-grant-{marker}")
}

impl Session {
    // A response from an old refresh cannot replace a new login or recreate the anchor on logout.
    fn access_cookie(&self) -> String {
        access_name(self.marker)
    }
    fn grant_cookie(&self) -> String {
        grant_name(self.marker)
    }
    fn clear_credentials(&self, headers: &mut HeaderMap) {
        for name in [self.access_cookie(), self.grant_cookie()] {
            headers.append(header::SET_COOKIE, clear(&name));
        }
    }
}

impl Sessions {
    pub(super) fn new(
        origin: String,
        key: cookie::Key,
        config: &RuntimeConfig,
    ) -> Result<Self, RuntimeError> {
        let issuer = config.oauth_issuer.clone();
        let api = config.api.as_str().trim_end_matches('/').to_owned();
        let resource = config.oauth_resource.clone();
        let client_id = config.application_id.to_string();
        // A session is bound to the audiences its tokens were issued for, so a session from
        // before ScanDAL was one of them signs in again rather than failing every read.
        let cookies = Cookies {
            key,
            binding: format!("v2 {origin} {client_id} {issuer} {resource} {CAPABILITY_AUDIENCE}"),
        };
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(4))
            .timeout(Duration::from_secs(8))
            .build()
            .map_err(|_| RuntimeError::Configuration)?;
        Ok(Self {
            callback: format!("{origin}/oauth/callback"),
            http,
            relay: relay::client().map_err(|_| RuntimeError::Configuration)?,
            scandal: config.scandal.as_str().trim_end_matches('/').to_owned(),
            cookies,
            client_id,
            origin,
            issuer,
            api,
            resource,
            delegated: DelegatedAuthenticator::new(
                config.application_id.clone(),
                config.api.clone(),
                config.auth.clone(),
                None,
            )
            .map_err(|_| RuntimeError::Configuration)?,
            renewals: Mutex::default(),
        })
    }
    pub(super) fn router(self, api: Router) -> Router {
        let state = Arc::new(self);
        // Preserve the platform routes and wire formats used by the public SDK components.
        let platform = Router::new()
            .route("/api/apps/user/installation", get(installation))
            .route("/api/organizations/{organization_id}", get(organization))
            .route(
                "/api/apps/user/installations/{installation_id}/projects/list",
                post(projects),
            )
            .route("/api/scandal/{*operation}", any(relay::scandal))
            .route("/api/catalog/{*path}", any(relay::catalog))
            .with_state(state.clone());
        api.merge(platform)
            .layer(middleware::from_fn_with_state(state.clone(), credential))
            .merge(
                Router::new()
                    .route("/session", get(session_status))
                    .route("/oauth/cookie/login", post(login))
                    .route("/oauth/cookie/logout", post(logout))
                    // appkit's callback path. Sign-in still returns to the registered
                    // `/oauth/callback` until the client lists this one too.
                    .route("/oauth/cookie/callback", get(callback))
                    .route("/oauth/callback", get(callback))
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
    if url.origin().ascii_serialization() == origin && !url.path().starts_with("/oauth/") {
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
    let Some((pending, location)) = app.authorization(
        return_to,
        Prompt::from_form(input.prompt.as_deref()),
        app.cookies
            .open::<Session>(&headers, SESSION)
            .map(|s| s.marker),
    ) else {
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
        Ok((location, cookies)) => {
            let mut response = Redirect::to(&location).into_response();
            for cookie in cookies { response.headers_mut().append(header::SET_COOKIE, cookie); }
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
) -> Result<(String, Vec<HeaderValue>), StatusCode> {
    let pending = app
        .cookies
        .open::<Pending>(headers, LOGIN)
        .ok_or(StatusCode::BAD_REQUEST)?;
    // Spiral advertises authorization_response_iss_parameter_supported in issuer metadata.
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
        .request_tokens(OAuth2Grant::AuthorizationCode {
            code,
            code_verifier: pending.verifier,
            redirect_uri: app.callback.clone(),
        })
        .await?;
    let identity = verified_access(app, &issued, started).await?;
    let access_expiry = identity.expires_at;
    let deadline = if issued
        .refresh_token
        .as_deref()
        .is_some_and(|grant| !grant.is_empty())
    {
        started + WEEK
    } else {
        access_expiry.min(started + WEEK)
    };
    let session = Session {
        marker: Uuid::new_v4(),
        expiry: deadline,
        user: identity.user_id,
        organization: identity.organization_id,
    };
    let mut cookies = token_cookies(app, &session, &issued, access_expiry)?;
    cookies.push(
        app.cookies
            .seal(SESSION, &session, session.expiry)
            .ok_or(StatusCode::BAD_GATEWAY)?,
    );
    if let Some(previous) = pending.previous {
        cookies.extend([clear(&access_name(previous)), clear(&grant_name(previous))]);
    }
    Ok((return_path(&app.origin, &pending.return_to), cookies))
}

async fn verified_access(
    app: &Sessions,
    issued: &OAuth2TokenResponse,
    started: u64,
) -> Result<Identity, StatusCode> {
    if !issued.token_type.eq_ignore_ascii_case("bearer")
        || issued
            .resource
            .as_deref()
            .is_some_and(|v| v != app.resource)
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
        .min(started.saturating_add(issued.expires_in.unwrap_or(u64::MAX)));
    if expiry <= now() {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(Identity {
        user_id: delegated.user_id().to_string(),
        organization_id: delegated.organization_id().to_string(),
        expires_at: expiry,
    })
}

#[derive(Clone, Serialize, Deserialize)]
struct Access {
    token: String,
    expiry: u64,
}

fn token_cookies(
    app: &Sessions,
    session: &Session,
    issued: &OAuth2TokenResponse,
    access_expiry: u64,
) -> Result<Vec<HeaderValue>, StatusCode> {
    let expiry = access_expiry.min(session.expiry);
    let access = Access {
        token: issued.access_token.expose_secret().to_owned(),
        expiry,
    };
    let mut cookies = vec![
        app.cookies
            .seal(&session.access_cookie(), access, expiry)
            .ok_or(StatusCode::BAD_GATEWAY)?,
    ];
    // On refresh, an omitted grant leaves the existing cookie and its original deadline intact.
    if let Some(grant) = issued
        .refresh_token
        .as_deref()
        .filter(|grant| !grant.is_empty())
    {
        cookies.push(
            app.cookies
                .seal(&session.grant_cookie(), grant, session.expiry)
                .ok_or(StatusCode::BAD_GATEWAY)?,
        );
    }
    Ok(cookies)
}

enum RenewalError {
    EndSession(StatusCode),
    Unavailable(Option<HeaderValue>),
}

impl RenewalError {
    fn response(self, session: &Session) -> Response {
        match self {
            Self::EndSession(status) => {
                let mut response = if status == StatusCode::UNAUTHORIZED {
                    api_error(O11yError::Unauthenticated {})
                } else {
                    api_error(O11yError::Unavailable {})
                };
                session.clear_credentials(response.headers_mut());
                response
            }
            Self::Unavailable(grant) => {
                let mut response = api_error(O11yError::Unavailable {});
                if let Some(cookie) = grant {
                    response.headers_mut().append(header::SET_COOKIE, cookie);
                }
                response
            }
        }
    }
}

async fn renew(
    app: &Sessions,
    session: &Session,
    grant: String,
) -> Result<(Access, Vec<HeaderValue>), RenewalError> {
    let started = now();
    let issued = app
        .request_tokens(OAuth2Grant::RefreshToken {
            refresh_token: grant,
        })
        .await
        .map_err(|status| match status {
            StatusCode::SERVICE_UNAVAILABLE => RenewalError::Unavailable(None),
            status => RenewalError::EndSession(status),
        })?;
    let identity = match verified_access(app, &issued, started).await {
        Ok(identity) => identity,
        Err(StatusCode::SERVICE_UNAVAILABLE) => {
            // The issuer has accepted the grant. Save its replacement for the next verified
            // restore, but do not issue an access cookie for an unverified identity.
            let grant = issued
                .refresh_token
                .as_deref()
                .filter(|g| !g.is_empty())
                .map(|grant| {
                    app.cookies
                        .seal(&session.grant_cookie(), grant, session.expiry)
                        .ok_or(RenewalError::EndSession(StatusCode::BAD_GATEWAY))
                })
                .transpose()?;
            return Err(RenewalError::Unavailable(grant));
        }
        Err(status) => return Err(RenewalError::EndSession(status)),
    };
    let expiry = identity.expires_at.min(session.expiry);
    if identity.user_id != session.user
        || identity.organization_id != session.organization
        || now() >= session.expiry
    {
        return Err(RenewalError::EndSession(StatusCode::UNAUTHORIZED));
    }
    let cookies = token_cookies(app, session, &issued, expiry).map_err(RenewalError::EndSession)?;
    Ok((
        Access {
            token: issued.access_token.expose_secret().to_owned(),
            expiry,
        },
        cookies,
    ))
}

impl Sessions {
    /// The session's access token: its cookie's, or a renewal's when that has expired. Concurrent
    /// requests of one session share one renewal.
    async fn access(
        &self,
        headers: &HeaderMap,
        session: &Session,
        refresh_within: u64,
    ) -> Result<(Access, Vec<HeaderValue>), RenewalError> {
        let current = self
            .cookies
            .open::<Access>(headers, &session.access_cookie());
        if let Some(access) = current
            .as_ref()
            .filter(|a| a.expiry > now() + refresh_within)
        {
            return Ok((access.clone(), Vec::new()));
        }
        let Some(grant) = self
            .cookies
            .open::<String>(headers, &session.grant_cookie())
        else {
            return current
                .map(|access| (access, Vec::new()))
                .ok_or(RenewalError::EndSession(StatusCode::UNAUTHORIZED));
        };
        let slot = {
            let mut renewals = self.renewals.lock().expect("renewals lock");
            if renewals.len() > 1024 {
                renewals.retain(|_, slot| Arc::strong_count(slot) > 1);
            }
            renewals.entry(session.marker).or_default().clone()
        };
        let mut latest = slot.lock().await;
        if let Some(renewed) = latest.as_ref().filter(|r| r.at + RENEWAL_REUSE > now()) {
            return Ok((renewed.access.clone(), renewed.cookies.clone()));
        }
        let (access, cookies) = match renew(self, session, grant).await {
            Ok(renewed) => renewed,
            Err(error) => {
                drop(latest);
                if matches!(error, RenewalError::EndSession(_)) {
                    self.forget(session);
                }
                return Err(error);
            }
        };
        *latest = Some(Renewed {
            at: now(),
            access: access.clone(),
            cookies: cookies.clone(),
        });
        Ok((access, cookies))
    }

    /// Drops a session's shared renewal, so an ended session's token is never handed out again.
    fn forget(&self, session: &Session) {
        self.renewals
            .lock()
            .expect("renewals lock")
            .remove(&session.marker);
    }
}

/// Sends a request that carries the session cookie on with the session's access token, and
/// refuses one that names its own credential beside the cookie.
async fn credential(State(app): State<Arc<Sessions>>, mut req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let platform = path.starts_with("/api/apps/")
        || path.starts_with("/api/organizations/")
        || path.starts_with(SCANDAL_PREFIX)
        || path.starts_with(CATALOG_PREFIX);
    let session = app.cookies.open::<Session>(req.headers(), SESSION);
    if req.headers().contains_key(header::AUTHORIZATION) {
        if platform || session.is_some() {
            return api_error(O11yError::InvalidArgument {});
        }
        return next.run(req).await;
    }
    // The session cookie is `SameSite=Strict`; a write must also come from this origin.
    if !matches!(*req.method(), Method::GET | Method::HEAD)
        && session.is_some()
        && !same_origin(req.headers(), &app.origin)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(session) = session else {
        if platform {
            return api_error(O11yError::Unauthenticated {});
        }
        return next.run(req).await;
    };
    let (access, rotated) = match app.access(req.headers(), &session, 0).await {
        Ok(result) => result,
        // Another replica may have just rotated this grant, and its answer carries the new
        // cookies: refuse this request without clearing them. `/session` decides whether the
        // session has ended.
        Err(RenewalError::EndSession(StatusCode::UNAUTHORIZED)) => {
            return api_error(O11yError::Unauthenticated {});
        }
        Err(error) => return error.response(&session),
    };
    let Ok(mut bearer) = HeaderValue::from_str(&format!("Bearer {}", access.token)) else {
        return api_error(O11yError::Unauthenticated {});
    };
    bearer.set_sensitive(true);
    req.headers_mut().remove(header::COOKIE);
    req.headers_mut().insert(header::AUTHORIZATION, bearer);
    let mut response = next.run(req).await;
    for cookie in rotated {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

/// appkit's `SessionResponse`: who is signed in, to which Organization, the app's installation
/// there and the Projects they can open. Every session state answers 200; a failure to reach
/// Spiral answers 503, which the page reports rather than taking for a signed-out visitor.
async fn session_status(State(app): State<Arc<Sessions>>, headers: HeaderMap) -> Response {
    let Some(session) = app.cookies.open::<Session>(&headers, SESSION) else {
        return axum::Json(json!({"status": "anonymous", "projects": []})).into_response();
    };
    let (access, rotated) = match app.access(&headers, &session, SESSION_REFRESH_WITHIN).await {
        Ok(result) => result,
        Err(RenewalError::EndSession(_)) => return expired(&session),
        Err(error) => return error.response(&session),
    };
    let mut response = match signed_in(&app, &session, &access.token).await {
        Ok(body) => axum::Json(body).into_response(),
        Err(StatusCode::UNAUTHORIZED) => return expired(&session),
        Err(_) => api_error(O11yError::Unavailable {}),
    };
    for cookie in rotated {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

/// A session that can no longer be renewed: cleared, so the person signs in again.
fn expired(session: &Session) -> Response {
    let mut response = axum::Json(json!({"status": "expired", "projects": []})).into_response();
    session.clear_credentials(response.headers_mut());
    response
        .headers_mut()
        .append(header::SET_COOKIE, clear(SESSION));
    response
}

async fn signed_in(app: &Sessions, session: &Session, token: &str) -> Result<Value, StatusCode> {
    let found = app
        .platform_json(
            &format!("{}/api/apps/user/installation", app.api),
            token,
            None,
        )
        .await?;
    let installation = found.get("installation").filter(|v| !v.is_null());
    // An installation of another Application or Organization is not this one's.
    let ours = installation.filter(|i| {
        i["applicationId"].as_str() == Some(&app.client_id)
            && i["organizationId"].as_str() == Some(&session.organization)
    });
    let status = ours.and_then(|i| i["status"].as_str());
    let mut projects = Vec::new();
    let installation = match (ours, status) {
        (Some(installation), Some("active")) => {
            let id = installation["id"].as_str().filter(|id| is_platform_id(id));
            if let Some(id) = id {
                let listed = app
                    .platform_json(
                        &format!("{}/api/apps/user/installations/{id}/projects/list", app.api),
                        token,
                        Some(json!({"pageSize": 100})),
                    )
                    .await?;
                for project in listed["projects"].as_array().into_iter().flatten() {
                    if let Some(id) = project["id"].as_str() {
                        projects.push(json!({"id": id, "isDemo": false}));
                    }
                }
            }
            json!({"status": "active"})
        }
        (_, status) => json!({
            "status": status
                .filter(|s| matches!(*s, "requested" | "suspended"))
                .unwrap_or("none"),
            "configurationUrl": found["configurationUrl"].as_str(),
        }),
    };
    // Names are for display: without them the menu shows the IDs.
    let user = app
        .platform_json(
            &format!("{}/userinfo", app.issuer.trim_end_matches('/')),
            token,
            None,
        )
        .await
        .unwrap_or_default();
    let organization = app
        .platform_json(
            &format!("{}/api/organizations/{}", app.api, session.organization),
            token,
            None,
        )
        .await
        .unwrap_or_default();
    Ok(without_nulls(json!({
        "status": "signed-in",
        "user": {
            "id": session.user,
            "name": user["name"].as_str(),
            "email": user["email"].as_str(),
            "picture": user["picture"].as_str(),
        },
        "organization": {"id": session.organization, "name": organization["name"].as_str()},
        "installation": installation,
        "projects": projects,
    })))
}

/// appkit's optional fields are absent, not null.
fn without_nulls(value: Value) -> Value {
    match value {
        Value::Object(fields) => Value::Object(
            fields
                .into_iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k, without_nulls(v)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(without_nulls).collect()),
        other => other,
    }
}

impl Sessions {
    /// A platform JSON read with the session's token: 401 when Spiral refuses the token, 503
    /// when it cannot answer.
    async fn platform_json(
        &self,
        url: &str,
        token: &str,
        body: Option<Value>,
    ) -> Result<Value, StatusCode> {
        let call = match body {
            Some(body) => self.http.post(url).json(&body),
            None => self.http.get(url),
        };
        let upstream = call
            .bearer_auth(token)
            .header(header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        match upstream.status() {
            StatusCode::UNAUTHORIZED => Err(StatusCode::UNAUTHORIZED),
            status if !status.is_success() => Err(StatusCode::SERVICE_UNAVAILABLE),
            _ => {
                let bytes = bounded_bytes(upstream, 1024 * 1024)
                    .await
                    .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
                serde_json::from_slice(&bytes).map_err(|_| StatusCode::SERVICE_UNAVAILABLE)
            }
        }
    }
}

/// appkit's sign-out: revokes the grant (best effort), clears the session and goes home.
async fn logout(State(app): State<Arc<Sessions>>, headers: HeaderMap) -> Response {
    if !same_origin(&headers, &app.origin) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut response = Redirect::to("/").into_response();
    if let Some(session) = app.cookies.open::<Session>(&headers, SESSION) {
        app.forget(&session);
        match app
            .cookies
            .open::<String>(&headers, &session.grant_cookie())
        {
            Some(grant) => {
                app.revoke(&grant, "refresh_token").await;
            }
            None => {
                if let Some(access) = app
                    .cookies
                    .open::<Access>(&headers, &session.access_cookie())
                {
                    app.revoke(&access.token, "access_token").await;
                }
            }
        }
        session.clear_credentials(response.headers_mut());
    }
    response
        .headers_mut()
        .append(header::SET_COOKIE, clear(SESSION));
    response
}

// These fixed upstream paths implement existing public Spiral/OIDC operations. Request-selected
// destinations, upstream cookies, redirects and arbitrary platform routes are never forwarded.
async fn installation(State(app): State<Arc<Sessions>>, headers: HeaderMap) -> Response {
    forward(
        &app,
        &headers,
        format!("{}/api/apps/user/installation", app.api),
        None,
    )
    .await
}
/// The signed-in Organization's name and avatar, for appkit's account menu.
async fn organization(
    State(app): State<Arc<Sessions>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !is_platform_id(&id) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    forward(
        &app,
        &headers,
        format!("{}/api/organizations/{id}", app.api),
        None,
    )
    .await
}
/// A platform resource ID that is safe to place in a forwarded path.
fn is_platform_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
async fn projects(
    State(app): State<Arc<Sessions>>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    if !is_platform_id(&id) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let (parts, body) = req.into_parts();
    let Ok(bytes) = to_bytes(body, 16 * 1024).await else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    forward(
        &app,
        &parts.headers,
        format!("{}/api/apps/user/installations/{id}/projects/list", app.api),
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
