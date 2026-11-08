# Configured local/proxy runtime

`o11y::runtime::configured_router()` composes the real generated control-plane
routes and synchronous OTLP logs intake. It returns None only when no configured
runtime variables are present; the caller can then serve the default health shell.
Partial, invalid or unauthorized configuration returns an opaque startup error and
must stop startup. It never converts such an error into an unconfigured shell.

Set all four required variables:

```sh
export O11Y_APP_CLIENT_ID=client_YOUR_APPLICATION
export O11Y_PUBLIC_ORIGIN=https://YOUR_APP_ORIGIN
export O11Y_APP_JWK_FILE=/private/operator/application-private.jwk.json
export O11Y_DATABASE_URL='host=127.0.0.1 port=5432 user=o11y dbname=o11y'
```

Supply any database password within the DSN through the operator's private
environment/secret configuration. Never commit real values or shell traces containing them.
The JWK must be registered to this Application, readable only by its owner on Unix,
and at most 64 KiB. The runtime reads it at startup and uses the public SDK
`PrivateKeyJwtProvider` with explicit credentials. It never looks for personal
`SPIRAL_*` tokens, saved user logins, ambient workload credentials or static
installation-token fallbacks. Startup verifies the authenticated app is the exact
configured active Application before opening the service.

Optional endpoint variables default to:

| Variable | Default |
| --- | --- |
| `O11Y_PLATFORM_API_URL` | `https://api.spiraldb.dev` |
| `O11Y_PLATFORM_AUTH_URL` | `https://auth.spiraldb.com` |
| `O11Y_SCANDAL_URL` | `https://scandal.spiraldb.dev` |

Endpoint URLs must use HTTPS, or HTTP on loopback for explicit local service tests.
The public audience is always a canonical HTTPS origin with no path, credentials,
query, fragment or trailing slash. An HTTP server may sit behind its TLS reverse
proxy; the configured origin, not an untrusted Host header, defines sink audiences.
Changing any runtime setting requires restart. Merely setting an optional endpoint
without the required configuration fails closed.

This implementation supports plaintext PostgreSQL only on literal loopback,
localhost or an absolute Unix socket path. All supplied hosts/hostaddrs must satisfy
that restriction; a remote DSN or `sslmode=require` is rejected. This is a local
or colocated/proxy deployment limitation, not production PostgreSQL TLS support.
The host owns the connected driver's lifecycle and the runtime initializes committed
state migrations once. Request-scoped installation handles reuse that connection.
PostgreSQL disconnects surface as opaque request failures; no DSN or SDK response
body is logged. Connection setup and complete runtime initialization have bounds.

The operator app's renewable SDK credential source exchanges into installation
clients with the SDK's public trusted-issuer flow. The runtime shares a redirect-
disabled HTTP pool and caches at most 128 installation Clients. Cache construction,
network/credential resolution and evicted Client destruction stay outside the
short cache lock. It caches connection/token providers, not installation status or
authorization decisions. Producer admission calls real `SpiralInstallationAdmission`
on every request; actual Table writes and Catalog publication enforce current
destination grants through that installation's client.

Intake loads `directory.retained_named(admitted_snapshot.reference)`, requires exact
snapshot equality, and reads the historical logs locator from that revision.
Missing locators and mismatched snapshots fail closed. The writer resolves the
configured Project/branch/path and requires the expected stable Table ID before
append, then awaits real Catalog publication. It never reloads current routing,
uses a fake publisher, acknowledges an in-memory handoff or substitutes a broader
operator/user identity. Timeouts and ambiguous commits may cause duplicate delivery
on Collector retry; this is conventional at-least-once behavior.

Interactive routes use `DelegatedAuthenticator`, preserving the original incoming
user credential and active installation intersection. API routes are bounded to
32 concurrent requests with immediate canonical Unavailable errors, a 30-second
deadline, 1 MiB body buffering and parsed header limits of 64 values/16 KiB. These
limits use generated contract errors, not hand-written JSON. OTLP keeps its own
16-request/30-second/1-MiB limits and protobuf failures. The routers are merged
without combining two custom fallbacks.

The listening server/reverse proxy must bound connections, raw header parsing,
HTTP header-read time and TLS; middleware limits apply after headers are parsed.
Configure shutdown in the server owner so in-flight requests can finish. The
example binds loopback by default and uses Ctrl-C shutdown:

```sh
cargo run -p o11y --example configured
```

No Table is automatically created, no cloud fixture is provisioned and no telemetry
is sent by startup. Tests cover configuration absence/partial failure, local DSN
restrictions, private key permissions, exact-revision routing, bounded Client cache
and canonical API limits. They do not claim production TLS, durability, capacity or
a new deployed end-to-end qualification. No GCP deployment is part of this runtime.
