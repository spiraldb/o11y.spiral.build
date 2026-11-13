# Observability web client

The user guide ships in the web application at `/docs` (also `/docs/`). It is public
and opens before sign-in or deployment configuration, so setup instructions remain
available when the application cannot connect. The docs-next Apps page is a short
overview linking to the application. Static hosting must preserve the SPA fallback
for `/docs`, as the included nginx configuration does.

The default web client signs users in with the public `@spiraldb/sdk` `BrowserAuth` authorization
code + PKCE flow. The SDK restores and refreshes the browser session and revokes it on
sign-out. The refresh credential uses tab-scoped session storage; access tokens stay in
SDK memory. Do not place client secrets or Workload private keys in Vite variables.

### Seven-day HttpOnly cookie sessions

For an HTTPS deployment with confidential managed-Application authorization enabled in Spiral,
register the exact callback `https://YOUR_WEB_HOST/oauth/cookie/callback`. Give the backend the
registered Application signing key and a separate `O11Y_BROWSER_COOKIE_KEY` secret containing
64 random bytes encoded as standard base64. All web-serving replicas use the same secret.
`O11Y_BROWSER_ORIGIN` defaults to `O11Y_PUBLIC_ORIGIN`. Set it to the exact browser HTTPS
origin if the ingest origin differs. The backend requests `O11Y_PLATFORM_API_URL` as its
resource and uses `O11Y_PLATFORM_AUTH_URL` as its issuer. Set `VITE_O11Y_COOKIE_SESSION=1`
at web build time after configuring the matching backend. The release workflow reads this
switch from the `O11Y_COOKIE_SESSION` environment variable in GitHub's deployment settings.

The server exchanges the authorization code using PKCE and a registered-key assertion.
One sign-in lasts up to seven days from its original callback. The backend seals the session
identity, short-lived access credential and rotating refresh grant in separate host-only
`Secure`, `HttpOnly`, `SameSite=Strict` cookies. The OAuth transaction cookie uses `SameSite=Lax`
for the issuer redirect. Each credential cookie belongs to one login. The absolute deadline
survives tab and browser restarts and stays fixed across successful refreshes.

The browser checks its session on entry, on focus and at access-token expiry. On HTTPS browsers
with Web Locks, tabs serialize session restoration and logout across the origin. Under the lock,
the server can use a still-valid access cookie or redeem the current refresh grant. Ordinary
resource requests only use the access credential. Each rotation checks the user, Organization,
Application and resource. After the deadline or a rejected grant, the user can sign in again.
A browser without Web Locks, or a grant issued without refresh, supports sign-in for the access
token's lifetime. A lost refresh response can require a new sign-in. The browser lock covers
tabs sharing the same cookie jar; a copied credential is subject to the issuer's replay policy.

Cookie-authenticated mutations check the browser origin and the resource request's session
binding. Logout clears the active cookies and attempts issuer revocation. A copied grant can
remain usable up to the original deadline if the issuer cannot process revocation. Rotating
the sealing key invalidates cookies encrypted under the old key. Session handling creates no
SQL rows. The public Spiral Project picker uses the same-origin credential adapters.

The hosted public-client flow uses the existing callback and remains the deployment default.
Qualify cookie mode with a real confidential registration, the actual token size, two tabs, and
browser restart before enabling it on the hosted origin. The required platform work is tracked
in [Spiral #9904](https://github.com/spiraldb/spiraldb/issues/9904).

### Public browser-client configuration

Configure public build-time settings before running Vite or building the static client:

| Variable                   | Value                                                                                                |
| -------------------------- | ---------------------------------------------------------------------------------------------------- |
| `VITE_SPIRAL_CLIENT_ID`    | Registered Observability Application client ID; required to enable sign-in.                          |
| `VITE_SPIRAL_API_URL`      | Public stack API base URL; defaults to `https://api.spiraldb.dev`.                                   |
| `VITE_SPIRAL_AUTH_URL`     | Authorization server base URL; defaults to `https://auth.spiraldb.com`.                              |
| `VITE_SPIRAL_RESOURCE_URL` | Exact approved OAuth resource audience; defaults to the API URL. Set explicitly when those differ.   |
| `VITE_O11Y_ORIGIN`         | HTTPS ingest origin; defaults to the page origin. Set for an HTTP UI to backend `O11Y_PUBLIC_ORIGIN`. |

Endpoints use HTTPS, or HTTP on loopback for local development. The public ingest origin
uses HTTPS. The Application must
register the UI's exact `/oauth/callback` redirect URL and exact browser CORS origin.
Use the same Application ID for `VITE_SPIRAL_CLIENT_ID` and the backend
`O11Y_APP_CLIENT_ID`. Its approved scopes must cover `openid profile email projects:read catalog:read
catalog:write tables:read tables:write`. The stack must allow browser API access for
that registered origin. Serve the static application's callback path through its SPA
fallback. The OAuth resource is the actual stack audience, not an invented app proxy.

```sh
VITE_SPIRAL_CLIENT_ID=client_example \
VITE_O11Y_ORIGIN=https://YOUR_APP_ORIGIN npm run dev
npm run typecheck
npm test
npm run build
```

Vite listens on `http://127.0.0.1:5183` with a strict port to match the registered
local callback. The generated application client always calls the UI's origin.
Local `/api` and `/sinks` requests are forwarded to `O11Y_API_ORIGIN`, defaulting to
`http://127.0.0.1:8080`. Production hosting must likewise route those application
paths to its backend. `VITE_O11Y_ORIGIN` controls the canonical displayed Collector
endpoint/audience independently of that UI transport; a local test can use an HTTP
proxy with an HTTPS audience registered for the fixture. Set it to exactly the backend’s
`O11Y_PUBLIC_ORIGIN`. When the UI uses HTTP and this setting is missing, Collector setup
shows configuration guidance until a public HTTPS ingest address is supplied; sign-in and
exploration remain available. Restart Vite or rebuild the static client after changing
this build-time setting.

The callback is completed once using the SDK before React effects mount. A successful
sign-in returns to the requested workspace route. The callback URL is removed before
rendering, including after a failed exchange. `SpiralProvider`
and its public hooks supply auth, profile, installation and authorized Project choices.
Organization membership enumeration is first-party only, so Change Organization
returns to Spiral's supported consent/sign-in flow rather than inventing a membership
API. Installation setup links come from the verified API response. Returning from
Studio does not approve access locally: Recheck access fetches the actual grant again.

Every generated `O11yClient` request obtains its delegated access token from the SDK
asynchronously. It has no producer or background-installation credential fallback.
Account/Organization changes retire the public SDK query scope, abort old reads and
clear their cache; private screens remount for the new scope. A completed old request
cannot replace the new account's state. Cancellation does not undo an already admitted
server mutation. A sink creation retry retains its generated UUID while its request
fields remain unchanged.

The workspace supports logs sinks, opt-in traces and metrics, name/producer/state edits and bounded
committed log/span/raw-point search, native metric discovery and explicit evaluated metric
ranges. The expandable [metric alert panel](../../docs/alert-rules.md) adds rule editing,
explicit draft/saved previews and separately loaded durable evaluation status. Firing condition
and evaluation health are distinct; notification delivery is not available yet.
The [metrics UI guide](../../docs/metrics-ui.md) describes official aliases, input
scope, supported evaluation and chart limits. Create the first sink from the initial form.
For additional sinks, open **Manage** and select **New sink**.

The workspace uses browser routes under `/explore/{sink_id}/` for `logs`, `traces`,
`metrics`, and `manage`. These links restore the sink and view on refresh and work
with browser history. `/setup` opens the sink creation form. Serve these routes through
the same static fallback as `/docs`. The `/sinks/` prefix belongs to Collector traffic.

The generated **Collector setup** configuration targets OpenTelemetry Collector Contrib
`v0.165.0`. Stock `oauth2client/spiral` signs a JWT bearer grant with a registered Workload RSA
key in PEM format. Mount that key read-only at `/etc/otelcol/collector.pem` and set
`SPIRAL_WORKLOAD_KEY_ID` to the registered key ID. If the configuration references
`SPIRAL_WORKLOAD_ID`, set it to the allowed Workload to use. The assertion's audience is
Spiral's token endpoint, and the grant's `resource` is the exact sink URL. The
[credential guide](../../docs/collector-credentials.md) covers key registration and renewal.

The minimal forwarding configuration
accepts SDK OTLP HTTP/gRPC at the stock Collector and sends uncompressed OTLP HTTP logs
and enabled traces/metrics to the application, with its export queue off. It is not a complete
persistent-queue or fleet deployment configuration.
Keep an existing qualified queue/retry policy for outage and restart tolerance; see the
[Collector persistent-queue reference](../../deploy/local/collector-qualification.md).

Log searches default to the last hour and use inclusive start/exclusive end event time.
Service and body filters are literal and case sensitive. Rows keep stored order from
one committed Table version; they are not claimed to be newest-first or a live tail.
The client reports row/response-byte truncation and preserves nanosecond timestamp
fractions with integer arithmetic. Only string bodies appear in this first table view.
No sample production data or successful empty fallback is supplied when a service fails.

Enable traces to provision the spans Table in the sink's existing Project. Trace search
uses a span-start-time window and optional exact service name; lookup uses one nonzero
32-character hexadecimal trace ID. Log record details link to that trace when enabled.
Span rows show exact timing, duration, status and whether each parent appears in the
returned results. Late spans, sampling and result limits can leave gaps; duplicates
are retained. No complete-trace or indexed lookup performance claim is made.

Enable metrics to provision one stable raw-points Table in the sink's Project. Search an exact
metric name or canonical series key, a point observation/end-time window, and an optional exact
service name. Results show the committed version, stored order and point/response-size limits.
Series keys are variable-length canonical bytes beginning `o11y/otel-series/v1\0`, displayed
as lowercase, even-length hexadecimal, with at most 64 KiB of decoded bytes. They are not hashes.
Copy a full key from point details; the plot selector uses short numbered service/name labels
with the selected full key in advanced details. Duplicate observations remain present. Integer values remain exact decimal strings; floating
values show decoded binary64 values and their original unsigned bit patterns, including NaN,
infinities and negative zero. Each point shows family, temporality, monotonicity and flags.
`NO_RECORDED_VALUE` markers appear explicitly as missing/stale observations and are never plotted.
Histogram bucket/quantile arrays, exemplars and attributes remain in the customer Table; this
first view exposes the scalar projection rather than reconstructing those structures.

The metrics explorer and its chart code load only for an enabled metrics destination.
The public `@spiraldb/react/charts` ScatterPlot shows raw numeric observations for one selected
series. Its x coordinates are relative seconds from an exact BigInt nanosecond origin. It does
not join observations with lines or compute rates, delta totals, percentiles or PromQL. The UI
reports omitted points: non-finite values, values outside ±9,007,199,254,740,991, unknown times,
unsafe time offsets, missing/stale markers and points without scalar numeric values remain in
the raw table. Truncated snapshots may omit relevant observations and are not a complete stream.

DOM tests use real published components and generated clients with explicit test
transports/auth-state doubles. They cover auth rendering, callback handoff, delegated
headers, installation failures, stale-request cancellation, creation retry identity and
bounded log/trace results, trace enablement, correlation and missing-parent display. They do not establish a live browser sign-in or deployed end-to-end
journey. Full browser/real-service qualification is a separate check.

Metric DOM tests additionally cover opt-in enablement, generated delegated name/key requests,
exact integers and exceptional float bits, stale markers, duplicate/limited results, one-series
plot selection, and retired query/session cancellation. The actual public chart mounts in
JSDOM with explicit observer/media shims; zero layout prevents canvas initialization. Canvas
visualization and a complete real-service browser journey remain unqualified here.
