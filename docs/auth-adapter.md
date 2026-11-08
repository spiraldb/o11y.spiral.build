# Producer authentication adapter

`o11y-auth` implements producer and delegated-user trusted boundaries for Task #5.
The delegated request adapter is documented in [delegated-auth.md](delegated-auth.md).
This page covers producer authentication. It uses
public `spiral::auth::AppTokenVerifier` from pinned source
`effb33017ee6039e2b0a69528200df81ec61e19d`, with default SDK features disabled
and `app-token-verifier` plus `ring`. It loads no query engine or disk cache.
The library requires an explicit SDK verifier and state providers. It performs
no ambient credential discovery, queue append or storage write.

Configure a canonical HTTPS origin such as `https://o11y.example` and construct
the SDK verifier for that same origin. For generated sink UUID `id`, the only
accepted audience is exactly `https://o11y.example/sinks/{id}`. Descendants,
extra audiences, query strings, fragments and trailing slashes fail. The SDK
checks RS256/ES256 signature, discovery issuer and lifetime; this adapter also
checks expiry without the SDK's 30-second clock-skew allowance. Subject and
client ID must be the same nonempty `work_` identity. Installation, Organization
and producer allowlist must match the current active sink snapshot.

`InstallationAdmission` is a mandatory async boundary, called on every request.
Its implementation must check current active installation binding using
authorized public platform APIs, then return the
exact installation scope and a bounded expiry. Denial uses opaque NotFound;
transport or unavailable authorization dependencies use Unavailable. There is
no allow-all implementation, historical-token fallback or admission cache.
Offline JWT verification alone cannot detect uninstall or suspension.
`SpiralInstallationAdmission` supplies the live implementation through the public
SDK. Construct it with an explicitly configured SDK `Client` holding renewable
installation credentials and the expected Application client ID. The host owns
credential provisioning and renewal; the provider never searches the environment
or substitutes app, user or producer authority. Use one provider per installation,
shared by its sinks.

Every request performs one live generated-client operation:
`installations().current().get()` must return the exact active installation,
Organization and Application. This endpoint requires installation authority.
A missing/denied/inactive installation is opaque NotFound. HTTP 401/403/404 also
maps to NotFound; transport/protocol failures, throttling and server errors map to
Unavailable without upstream diagnostic text.

This check admits the producer to synchronous intake; it does not authorize
resource writes or asynchronous durable acceptance. The writer uses renewable
installation authority, and actual Table append/version registration and Catalog
publication enforce current destination permissions before their effects. Intake
acknowledges only after publication succeeds. There is no Project-ID fallback or
broader identity. A generic Authz permission batch is unnecessary here: its
registered-resource ID namespace is not assumed to contain every native Table UUID.

The permit has a five-second immediate-use freshness window from completion of
the installation check. It records recent admission, not a promise that credentials
or grants stay valid until that deadline. It is not cached. Actual publication
independently enforces current platform authority. This follows ordinary platform
revocation semantics, with no distributed fence. A real owned fixture has qualified
active installation discovery; unit HTTP fixtures cover inactive/mismatched and
error responses. Storage writes and publication are independently qualified by the
shared synchronous logs run.
The returned producer identity expires at the earlier token/permit deadline.
Callers must not treat it as a reusable session or query authority.

Intake calls `authenticate_sink`, which returns `AuthenticatedSink` with private
fields and read-only producer/snapshot accessors. The snapshot is exactly the
immutable revision checked by the current installation gate. Use its destinations,
processing policy and reference when constructing the accepted envelope; do not
reload current state for routing after admission. `authenticate` remains an
identity-only convenience and supplies no proof for a later loaded revision.
A configuration change during admission can advance current state while the
returned checked revision remains unchanged and retained. This is no distributed
transaction or fence against revocation racing an already admitted request.

The SDK caches JWKS for five minutes and rate-limits unknown-key refresh to ten
seconds. This cache is signing-key state, not installation revocation state.
Key removal can remain effective only after that SDK cache expires; deployment
must accept that bound or obtain upstream support for a stricter policy.
Installation revocation is checked fresh, but no preflight check can fence a
platform change racing an already authorized request. Intake must coordinate
snapshot retention with durable acceptance as documented in domain-contracts.

HTTP adapters must read bearer values only from Authorization, never query
parameters, and must not log raw headers, JWTs, claims or SDK error messages.
`AdmissionError` drops all upstream error details. Invalid credentials map to
401, resource denial/missing/inactive state to the same 404, and unavailable
keys or installation-admission dependencies to 503. This crate mounts no route and
adds no duplicate app-owned HTTP wire types.

Tests sign real RS256 and ES256 JWTs with aws-lc-rs and serve local OIDC/JWKS
HTTP fixtures through the actual SDK verifier. Repository and trait-provider
doubles establish adapter semantics; the live provider tests exercise actual
generated SDK clients against local HTTP fixtures. Neither establishes deployed
service or native installation qualification. Browser OAuth callbacks are owned by
the public SDK. Deployed delegated-user qualification remains Task #5 work. No SPA auth provider or fake
working login is mounted. No GCP deployment or external notification is made.
