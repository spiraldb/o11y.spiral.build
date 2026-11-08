# Producer authentication adapter

`o11y-auth` implements the producer-only trusted boundary for Task #5. It uses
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
Its implementation must check current active installation and destination
Project/Table grants using authorized public platform APIs, then return the
exact installation scope and a bounded expiry. Denial uses opaque NotFound;
transport or unavailable authorization dependencies use Unavailable. There is
no allow-all implementation, historical-token fallback or admission cache.
Offline JWT verification alone cannot detect uninstall or grant revocation.
No production installation checker is supplied or qualified by this slice.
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
keys or current-authority dependencies to 503. This crate mounts no route and
adds no duplicate app-owned HTTP wire types.

Tests sign real RS256 and ES256 JWTs with aws-lc-rs and serve local OIDC/JWKS
HTTP fixtures through the actual SDK verifier. Repository and installation
providers are explicitly test doubles: they establish adapter semantics,
not deployed service or native installation qualification. Interactive BFF
OAuth, browser callbacks, real delegated-user authority and renewal of native
installation credentials remain Task #5 work. No SPA auth provider or fake
working login is mounted. No GCP deployment or external notification is made.
