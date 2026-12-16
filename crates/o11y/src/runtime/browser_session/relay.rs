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

use super::{Sessions, api_error};

/// The path prefix of the relayed ScanDAL operations.
pub(in crate::runtime) const SCANDAL_PREFIX: &str = "/api/scandal/";
/// The path prefix of the relayed Catalog reads.
pub(super) const CATALOG_PREFIX: &str = "/api/catalog/";
/// The largest request body relayed, chosen rather than measured. A merge of an aggregate's
/// results is the largest request the read path sends: the groups every split returned, such as
/// up to 100,000 series keys each. ScanDAL sets no smaller bound. Raise it if a sink's
/// aggregates outgrow it; until then such a query fails as an invalid request.
pub(in crate::runtime) const RELAY_BODY_LIMIT: usize = 16 * 1024 * 1024;
/// How long a relayed request may wait for a connection, for the next bytes of its response,
/// and in all. The API's own 30 s deadline also bounds the wait for the response to begin. A
/// browser query ends at its own 20 s deadline well within these.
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

/// The response headers relayed besides the content type: ScanDAL's backoff when it sheds load.
const RELAYED_RESPONSE_HEADERS: [HeaderName; 2] = [header::CONTENT_TYPE, header::RETRY_AFTER];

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
    let Ok(url) = Url::parse(&format!("{}/{operation}", app.scandal)) else {
        return api_error(O11yError::Unavailable {});
    };
    relay(&app, request, url).await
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
        (&Method::GET, ["projects", project, "branches", "by-name"]) => is_catalog_id(project),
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
        ) => is_catalog_id(project) && is_catalog_id(commit),
        _ => false,
    };
    if !allowed {
        return api_error(O11yError::NotFound {});
    }
    let Ok(mut url) = Url::parse(&app.api) else {
        return api_error(O11yError::Unavailable {});
    };
    let Ok(mut path) = url.path_segments_mut() else {
        return api_error(O11yError::Unavailable {});
    };
    // Each segment is encoded again, so an ID cannot add a segment upstream.
    path.pop_if_empty()
        .extend(["api", "catalog"])
        .extend(&segments);
    drop(path);
    relay(&app, request, url).await
}

/// A Catalog project or commit ID that is safe to place in a relayed path: nonempty, at most
/// 128 bytes, no control characters, and no dot segment.
fn is_catalog_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !matches!(id, "." | "..")
        && !id.chars().any(char::is_control)
}

/// Send `request` to `url` with the session's bearer, which the session middleware put in its
/// Authorization header, and stream the response back with its status, body, content type and
/// `retry-after`.
/// A failure to reach the upstream, or a redirect, answers 503.
async fn relay(app: &Sessions, request: Request, mut url: Url) -> Response {
    let (parts, body) = request.into_parts();
    let Some(bearer) = parts.headers.get(header::AUTHORIZATION) else {
        return api_error(O11yError::Unauthenticated {});
    };
    let Ok(body) = to_bytes(body, RELAY_BODY_LIMIT).await else {
        return api_error(O11yError::InvalidArgument {});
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
    let relayed: Vec<_> = RELAYED_RESPONSE_HEADERS
        .iter()
        .filter_map(|name| Some((name, upstream.headers().get(name)?.clone())))
        .collect();
    let mut response = (status, Body::from_stream(chunks(upstream))).into_response();
    let headers = response.headers_mut();
    for (name, value) in relayed {
        headers.insert(name, value);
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
