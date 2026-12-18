# Delegated interactive authentication

The app's [Worker](../apps/worker/README.md#session) holds the browser session. It serves
`@spiraldb/appkit`'s session contract (`GET /session`, `POST /oauth/cookie/login`,
`GET /oauth/cookie/callback`, `POST /oauth/cookie/logout`), seals the delegated credentials in an
HttpOnly cookie, and refreshes and revokes them. It sends the Rust HTTP host the person's access
token as a bearer. Interactive handlers verify and forward that user credential to the public
Spiral API, as they do for programmatic delegated bearer calls. The Rust host holds no browser
session and no cookie key. [Browser sessions](../apps/web/README.md#sessions)

`DelegatedAuthenticator` takes only trusted expected Application ID and API/auth/
remote ScanDAL endpoints. `authenticate(&AuthHeader)` builds a fresh SDK Client
with the incoming bearer value explicitly. It never reads environment/default
credentials, uses a background token or shares a user cache. The platform's
`verify_forwarded_credential` verifies audience/signature/issuer/lifetime and
returns typed caller/delegation metadata. This adapter requires a User caller,
nonempty current user/Organization IDs, the exact expected delegation client ID,
and identical delegated and caller user/Organization. Workload, Application and
nondelegated first-party User credentials are rejected. Actor/scope restrictions
are preserved in the original credential and enforced by every platform call.

The same Client calls generated `Apps.get_user_installation`. Active installation
metadata must match the expected Application, verified Organization and configured
API. A missing, requested, suspended or unknown-status installation produces a
setup-only context with typed status and optional `configurationUrl` from Apps.
It cannot obtain a resource client: `require_installation()` and `client()` return
NotFound. This lets the host render setup using platform-provided navigation
without turning an uninstalled app into a resource-read fallback. Missing setup
URLs stay absent; the app does not invent a Studio address.

The resulting `DelegatedContext` has private fields and no Debug/Clone implementation.
Its guarded `client()` returns the SAME incoming-user SDK Client only with an
active installation and unexpired verified credential. Actual SDK Table reads,
writes and Catalog publication continue to enforce current user intersected with
installation authority. Build a context for every request, including cached-result
reads and cursor continuations. Do not retain one as a session, cache credentials,
log headers or derive query authority from the producer/background adapters.
Remote ScanDAL configuration is retained by the SDK builder; execution requires
the SDK's Table features in the calling application. This crate enables no query
engine or desktop disk cache itself.

`authorize_configuration_write(table_id, version_id)` covers app-owned state that
has no native Table mutation to enforce authorization. It first reads exact Table
metadata through the delegated client, then checks the delegable `table:write`
permission on the owning Project returned by that metadata. It accepts no parent
Project ID and does not probe a native Table UUID in generic Authz's registered-ID
namespace. The permission response must still identify the same verified User.
A denied/hidden Table stops before any Project permission probe. The returned
non-secret permit is request-local; its derived Project ID is not configuration
to store alongside the Table ID.

Configuration handlers must authorize every existing destination they mutate or
remove and every proposed new destination before committing state. Do not authorize
only a new destination and thereby overwrite a hidden existing sink. List/read
handlers similarly filter with actual delegated resource reads before limits and
counts. The helper does not replace sink ownership checks, compare-and-set revisions
or platform authorization of eventual Table writes. Ordinary revocation races follow
platform semantics; there is no cross-service authorization transaction.

Errors expose no SDK bodies, JWTs or token-derived diagnostic text. Invalid or
expired credentials use 401; denied/hidden/missing resources and inactive
installation requirements use the same 404; transport/protocol failures and
unavailable services use 503. A verified setup-only response is not an auth error.
The host maps these domain errors into its generated HTTP contract.

Tests use typed public SDK objects and actual generated HTTP clients against
loopback service fixtures. They cover identity/client/Organization binding,
setup-only states, original bearer forwarding, exact Table-to-Project derivation,
concealed metadata denials and opaque failure mapping. These are adapter tests,
not a real browser sign-in or deployed delegated-user qualification. No new cloud
fixtures, browser login, external notification or GCP deployment is performed.

## Browser reads

The web UI runs log search, log summary, log OTLP detail, trace lookup and search, metric point
search, metric name discovery and metric series search in the browser, against the sink's Tables
through `@spiraldb/sdk` and the hosted ScanDAL. The browser holds no Spiral token. The session's
access token is issued for two RFC 8707 resources, the stack API and ScanDAL's capability audience
(`https://scandal.spiraldb.dev`), and the app's Worker relays the SDK's requests with it under
`/spiral/`:

- `GET /spiral/api/catalog/projects/{project}/branches/by-name` and
  `POST /spiral/api/catalog/projects/{project}/commits/{commit}/namespace/resolve`, the Catalog
  reads that resolve a sink's Table, to the stack API;
- `POST /spiral/scandal/{operation}` for `tables/describe`, `scans/plan`, `scans/read` and
  `scans/merge-agg`, to ScanDAL;
- the installation and its Projects, and the Organization's name, for the Spiral components.

Any other path under `/spiral/`, including every ScanDAL write and blob read, answers 404 without
reaching Spiral. The relay forwards the method, path, query, body and the `content-type`, `accept`
and `scandal-request` headers with the session's token, never the browser's cookies or
Authorization header, and streams the response back with its status, body, content type and
`retry-after`. ScanDAL binds each Table's storage with the user's token, so the browser receives no
storage credential, and it conceals a Table the user cannot read as missing. The relay reaches
whatever the session's token may read; it does not narrow reads to one sink. Request bodies are
bounded at 16 MiB, a chosen bound sized for aggregate merges. The rotating grant stays in the
Worker's sealed cookie and installation credentials stay on the service. PromQL, metric
definitions, time-bucketed values and alerts run only on the service.

A Project sink is addressed by its Project and tag. The browser reads its `o11y_logs_{tag}`,
`o11y_traces_{tag}` and `o11y_metrics_{tag}` Tables through the same relay; their rows carry the
Project ID as `sink_id`. Their time-bucketed metric values come from
`POST /api/projects/{project_id}/sinks/{tag}/metrics/timeseries`; alerts and PromQL are not
offered. `POST /api/projects/{project_id}/sinks/{tag}/resource-columns` adds a
`resource.<attribute key>` column to the logs Table, publishing the schema change with the
delegated user's authority after checking that they may write the Table.
`PATCH /api/projects/{project_id}/sinks/{tag}` renames the sink after the same write check; the
name is stored only in o11y's database.
