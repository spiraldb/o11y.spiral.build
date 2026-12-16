//! Relays the browser SDK's Table reads to Spiral with the session's access token. The browser
//! holds no Spiral credential: it resolves a Table through two Catalog reads and reads it through
//! ScanDAL only by these fixed routes, which the session middleware authenticates and binds to
//! the page (origin and session marker) before they run.
use std::{sync::Arc, time::Duration};

use axum::{
    body::{Body, Bytes, to_bytes},
    extract::{Path, Request, State},
    http::{HeaderName, HeaderValue, Method, header},
    response::{IntoResponse, Response},
};
use futures::{Stream, stream};
use o11y_api::objects::O11yError;
use url::Url;

use super::{Sessions, api_error, is_platform_id};

/// The path prefix of the relayed ScanDAL operations.
pub(in crate::runtime) const SCANDAL_PREFIX: &str = "/api/scandal/";
/// The path prefix of the relayed Catalog reads.
pub(super) const CATALOG_PREFIX: &str = "/api/catalog/";
/// The largest request body relayed. A merge of an aggregate's per-split results is the
/// largest request the read path sends: up to 100,000 series groups from each split.
pub(in crate::runtime) const RELAY_BODY_LIMIT: usize = 16 * 1024 * 1024;
/// How long a relayed request may wait for a connection, for the next bytes of its response,
/// and in all. A browser query ends at its own 20 s deadline well within these.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// The ScanDAL operations of the browser's read path: an exact version's schema, planning and
/// reading a scan, and merging an aggregate's per-split results. Every other operation,
/// including every write and blob read, answers 404 without reaching ScanDAL.
const SCANDAL_READS: [&str; 4] = [
    "tables/describe",
    "scans/plan",
    "scans/read",
    "scans/merge-agg",
];

/// The request headers relayed besides the session's bearer. An operation whose body is Arrow,
/// such as merging an aggregate, carries its JSON request in `scandal-request`.
const RELAYED_HEADERS: [HeaderName; 3] = [
    header::CONTENT_TYPE,
    header::ACCEPT,
    HeaderName::from_static("scandal-request"),
];

/// The HTTP client of relayed requests. It never follows a redirect, so the session's token
/// reaches only the configured ScanDAL and stack API.
pub(super) fn client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(IDLE_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .build()
}

/// One ScanDAL read operation, relayed to the configured ScanDAL.
pub(super) async fn scandal(
    State(app): State<Arc<Sessions>>,
    Path(operation): Path<String>,
    request: Request,
) -> Response {
    if request.method() != Method::POST || !SCANDAL_READS.contains(&operation.as_str()) {
        return api_error(O11yError::NotFound {});
    }
    let url = format!("{}/{operation}", app.scandal);
    relay(&app, request, &url).await
}

/// One of the two Catalog reads that resolve a Table, relayed to the stack API: a branch's head
/// by name, and the resource bound at a path in a commit.
pub(super) async fn catalog(
    State(app): State<Arc<Sessions>>,
    Path(path): Path<String>,
    request: Request,
) -> Response {
    let segments: Vec<&str> = path.split('/').collect();
    let allowed = match (request.method(), segments.as_slice()) {
        (&Method::GET, ["projects", project, "branches", "by-name"]) => is_platform_id(project),
        (
            &Method::POST,
            [
                "projects",
                project,
                "commits",
                commit,
                "namespace",
                "resolve",
            ],
        ) => is_platform_id(project) && is_platform_id(commit),
        _ => false,
    };
    if !allowed {
        return api_error(O11yError::NotFound {});
    }
    let url = format!("{}/api/catalog/{path}", app.api);
    relay(&app, request, &url).await
}

/// Send `request` to `url` with the session's bearer, which the session middleware put in its
/// Authorization header, and stream the response back with its status, content type and body.
/// A failure to reach the upstream, or a redirect, answers 503.
async fn relay(app: &Sessions, request: Request, url: &str) -> Response {
    let (parts, body) = request.into_parts();
    let Some(bearer) = parts.headers.get(header::AUTHORIZATION) else {
        return api_error(O11yError::Unauthenticated {});
    };
    let Ok(body) = to_bytes(body, RELAY_BODY_LIMIT).await else {
        return api_error(O11yError::InvalidArgument {});
    };
    let Ok(mut url) = Url::parse(url) else {
        return api_error(O11yError::Unavailable {});
    };
    url.set_query(parts.uri.query());
    let mut upstream = app
        .relay
        .request(parts.method.clone(), url)
        .header(header::AUTHORIZATION, bearer);
    for name in &RELAYED_HEADERS {
        for value in parts.headers.get_all(name) {
            upstream = upstream.header(name, value);
        }
    }
    if !body.is_empty() {
        upstream = upstream.body(body);
    }
    let Ok(upstream) = upstream.send().await else {
        return api_error(O11yError::Unavailable {});
    };
    let status = upstream.status();
    if status.is_redirection() {
        return api_error(O11yError::Unavailable {});
    }
    let content_type = upstream.headers().get(header::CONTENT_TYPE).cloned();
    let mut response = (status, Body::from_stream(chunks(upstream))).into_response();
    let headers = response.headers_mut();
    if let Some(content_type) = content_type {
        headers.insert(header::CONTENT_TYPE, content_type);
    }
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
}

/// The response body as it arrives, so an Arrow stream reaches the browser batch by batch.
fn chunks(response: reqwest::Response) -> impl Stream<Item = reqwest::Result<Bytes>> {
    stream::try_unfold(response, |mut response| async move {
        Ok(response.chunk().await?.map(|chunk| (chunk, response)))
    })
}
