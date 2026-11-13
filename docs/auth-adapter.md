# Producer authentication adapter

`o11y-auth` implements producer and delegated-user trusted boundaries for Task #5.
The delegated request adapter is documented in [delegated-auth.md](delegated-auth.md).
This page covers producer authentication. It uses
public `spiral::auth::AppTokenVerifier` from pinned source
`60ab1a75bc127431fae15b66634251327e83536c`, with default SDK features disabled
and `app-token-verifier` plus `ring`. It loads no query engine or disk cache.
The library requires an explicit SDK verifier and state providers. It performs
no ambient credential discovery, queue append or storage write.

Configure a canonical HTTPS origin such as `https://o11y.example` and construct
the SDK verifier for that same origin. The only accepted audience is exactly `https://o11y.example`. HTTP routes select
the sink; standard gRPC methods require one canonical UUID in `x-o11y-sink-id`.
Routing never grants authority: each selected sink independently checks the Workload allowlist. Descendants,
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
credentials for the owning Application and its expected client ID. The host
owns credential provisioning and renewal.

Every request reads the installation by ID through the authenticated
Application's generated client. This metadata read works during suspension
and checks the exact installation, Organization, Application and active
status. A missing, denied or inactive installation returns the same opaque
NotFound response. Transport and protocol failures, throttling and server
errors return Unavailable with no upstream diagnostic text. Project and Table
operations use the installation's own credentials.

This check gates producer admission on both intake paths. Synchronous intake
acknowledges after Catalog publication. For the configured buffered logs sink,
intake checks that the approved grant covers the destination Project and the
`catalog:read`, `catalog:write`, `tables:read` and `tables:write` scopes before
submitting the batch to Pub/Sub. Intake acknowledges after Pub/Sub accepts it.

On replay, the writer checks the current sink lifecycle, installation binding
and approved grant for the retained destination. Spiral checks authorization
on the actual Table and Catalog operations under the installation credential.
Pub/Sub is acknowledged only after publication. If the installation is
suspended or its approved grant is narrowed, accepted messages remain eligible
for redelivery within the subscription's retention period.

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

The SDK caches the issuer's JWKS for five minutes and rate-limits unknown-key
refresh to ten seconds. Removing a Workload key stops new grants signed with
that key. To stop requests using already-issued producer tokens, remove the
Workload from the current sink allowlist or suspend the installation. Current
authorization is checked at admission and replay. An operation already past
its authority check can race a policy change. Coordinate snapshot retention
with durable acceptance as described in [domain contracts](domain-contracts.md).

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
