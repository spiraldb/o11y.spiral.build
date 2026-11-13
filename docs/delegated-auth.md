# Delegated interactive authentication

In the default configuration, the browser signs in with public SDK `BrowserAuth` (authorization code and PKCE)
for the configured Application and platform API resource. App HTTP handlers are a
restricted delegated-platform proxy: they forward that same user credential to
public platform clients. They do not treat a platform-audience token as proof of
an independent app resource audience, or substitute app/installation credentials.
An app-audience JWT cannot be forwarded as a platform API token. This library does
not implement browser callbacks, routes, session storage, refresh tokens or wire
DTOs. In cookie mode the Rust HTTP host owns the callback, bounded cookie and revocation. Both transports supply the same per-request delegated credential. [Cookie session configuration](../apps/web/README.md#short-lived-httponly-cookie-sessions)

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
