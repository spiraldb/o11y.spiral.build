# Observability web client

The user guide ships in the web application at `/docs` (also `/docs/`). It is public
and opens before sign-in or deployment configuration, so setup instructions remain
available when the application cannot connect. The docs-next Apps page is a short
overview linking to the application. Static hosting must preserve the SPA fallback
for `/docs`, as the included nginx configuration does.

### Seven-day HttpOnly cookie sessions

Use the managed Application's public OAuth registration with the exact callback
`https://YOUR_WEB_HOST/oauth/callback`. The backend and all its web-serving replicas share
`O11Y_BROWSER_COOKIE_KEY`, a secret containing 64 random bytes encoded as standard base64.
`O11Y_BROWSER_ORIGIN` defaults to `O11Y_PUBLIC_ORIGIN`. Set it to the exact browser HTTPS
origin if the ingest origin differs. The OAuth audience defaults to `O11Y_PLATFORM_API_URL`. Set
`O11Y_PLATFORM_RESOURCE_URL` on the backend if Spiral grants a different audience. Use the
exact published issuer identifier for `O11Y_PLATFORM_AUTH_URL`, including any trailing slash.
Spiral advertises issuer identification in its OAuth metadata, so the callback requires a matching `iss`.

The backend exchanges the code with its PKCE verifier. It identifies the public client by
`client_id` when exchanging the code, refreshing tokens and revoking the grant.
One sign-in lasts up to seven days from its original callback. The backend seals the session
identity, short-lived access credential and rotating refresh grant in separate host-only
`Secure`, `HttpOnly`, `SameSite=Strict` cookies. The OAuth transaction cookie uses `SameSite=Lax`
for the issuer redirect. Each credential cookie belongs to one login. The absolute deadline
survives tab and browser restarts and stays fixed across successful refreshes.

The browser checks its session on entry, on focus and at access-token expiry. On HTTPS browsers
with Web Locks, tabs serialize session restoration and logout across the origin. Under the lock,
the server can use a still-valid access cookie or redeem the current refresh grant. Ordinary
resource requests only use the access credential. Each rotation checks the user, Organization,
Application and resource. The access token is for the stack API and ScanDAL, so the backend can relay the
browser's Table reads; a session from before ScanDAL was requested must sign in again. After the
deadline or a rejected grant, the user can sign in again.
A browser without Web Locks, or a grant issued without refresh, supports sign-in for the access
token's lifetime. During a temporary outage the tab retains its workspace and retries session
restoration with delays from one second up to one minute, within the original session deadline.
The server preserves the grant when it cannot connect or the issuer explicitly refuses a request
temporarily. A lost or unreadable refresh response, including a gateway error with an unknown
rotation outcome, can require a new sign-in. The browser lock covers
tabs sharing the same cookie jar; a copied credential is subject to the issuer's replay policy.

Cookie-authenticated mutations check the browser origin and the resource request's session
binding. Logout clears the active cookies and attempts issuer revocation. A copied raw
refresh token can be redeemed directly at Spiral until the issuer expires or revokes it.
The seven-day deadline limits the o11y cookies. Rotating
the sealing key invalidates cookies encrypted under the old key. Session handling creates no
SQL rows.

Verify the registered callback, credential sizes, sign-in, renewal and logout on the hosted
origin when rolling out the paired images. A later rollout can authenticate these requests
with the Application signing key after Spiral supports confidential managed clients.
Existing users can sign in again when their earlier grant stops working. [Spiral #9912](https://github.com/spiraldb/spiraldb/pull/9912)

### Web build configuration

Configure public build-time settings before running Vite or building the static client:

| Variable                   | Value                                                                                                |
| -------------------------- | ---------------------------------------------------------------------------------------------------- |
| `VITE_SPIRAL_CLIENT_ID`    | Registered Observability Application client ID; required to enable sign-in.                          |
| `VITE_SPIRAL_AUTH_URL`     | Authorization server base URL; defaults to `https://auth.spiraldb.com`.                              |
| `VITE_O11Y_ORIGIN`         | HTTPS ingest origin; defaults to the page origin. Set for an HTTP UI to backend `O11Y_PUBLIC_ORIGIN`. |
| `VITE_O11Y_APP_AUDIENCE`   | Collector token audience; defaults to `https://api.spiraldb.dev/apps/<VITE_SPIRAL_CLIENT_ID>`. Match the backend's `O11Y_APP_AUDIENCE`. |

Use the same Application ID in `VITE_SPIRAL_CLIENT_ID` and `O11Y_APP_CLIENT_ID`. Its approved
scopes must cover `openid profile email projects:read catalog:read catalog:write tables:read tables:write`.
Proxy `/oauth/callback`, `/oauth/cookie/`, `/api/`, `/sinks/` and `/projects/` to the backend,
without buffering responses under `/api/scandal/`, which stream Arrow. To test browser sign-in locally,
serve the Vite app through an HTTPS origin matching the callback registered with Spiral.

```sh
VITE_SPIRAL_CLIENT_ID=client_example \
VITE_O11Y_ORIGIN=https://YOUR_APP_ORIGIN npm run dev
npm run typecheck
npm test
npm run build
```

Vite listens on `http://127.0.0.1:5183` and forwards backend requests to `O11Y_API_ORIGIN`
(default `http://127.0.0.1:8080`). `VITE_O11Y_ORIGIN` sets the public Collector address.
The Rust backend handles the OAuth callback and returns the user to the requested workspace.
The browser sends same-origin session cookies for generated app and platform requests, and holds
no Spiral token: its log, trace and metric reads go through the backend's relay to the Catalog
and ScanDAL ([browser reads](../../docs/delegated-auth.md#browser-reads)). `SpiralProvider`
and its public hooks supply auth, profile and installation information.
Organization membership enumeration is first-party only, so Change Organization
returns to Spiral's supported consent/sign-in flow rather than inventing a membership
API. Installation setup links come from the verified API response. Returning from
Studio does not approve access locally: Recheck access fetches the actual grant again.

Account/Organization changes retire the public SDK query scope, abort old reads and
clear their cache; private screens remount for the new scope. A completed old request
cannot replace the new account's state. Cancellation does not undo an already admitted
server mutation. A sink creation retry retains its generated UUID while its request
fields remain unchanged.

The workspace supports logs sinks, opt-in metrics, existing trace destinations, name/producer/state edits and bounded
committed log/span search and a metrics explorer. The expandable [metric alert panel](../../docs/alert-rules.md) adds rule editing,
explicit draft/saved previews and separately loaded durable evaluation status. Firing condition
and evaluation health are distinct; notification delivery is not available yet.
The [metrics UI guide](../../docs/metrics-ui.md) describes the explorer. Create the first sink from the initial form.
Enter a name and select **Choose Project in Spiral**. In Studio, select an eligible
Project or create one if permitted. Approve the choice, return to the same tab and
confirm the destination with **Create sink**.
Under **Collector**, optionally approve scheduled ingest in Studio, allow the Workload,
copy the configuration or coding agent prompt, then select **Verify data** to check
for recent records. Enable metrics under **General** and refresh the configuration
after adding a signal. For additional sinks, open the sink menu and select **New sink**.

The workspace uses browser routes under `/explore/{sink_id}/` for `logs`, `traces`,
`metrics`, and `manage`. These links restore the sink and view on refresh and work
with browser history. `/setup` opens the sink creation form. Serve these routes through
the same static fallback as `/docs`. The `/sinks/` and `/projects/` prefixes belong to Collector traffic.

The generated **Collector setup** configuration targets OpenTelemetry Collector Contrib
`v0.165.0`. Stock `oauth2client/spiral` signs a JWT bearer grant with a registered Workload RSA
key in PEM format. Mount that key read-only at `/etc/otelcol/collector.pem` and set
`SPIRAL_WORKLOAD_KEY_ID` to the registered key ID. If the configuration references
`SPIRAL_WORKLOAD_ID`, set it to the allowed Workload to use. The assertion's audience is
Spiral's token endpoint, and the grant's `resource` is the configured Application audience
(Spiral's assigned app URL or the legacy application origin).
The exporter endpoint still names the sink, whose current Workload grant authorizes intake. The
[credential guide](../../docs/collector-credentials.md) covers key registration and renewal.

The minimal forwarding configuration
accepts SDK OTLP HTTP/gRPC at the stock Collector and sends uncompressed OTLP HTTP logs
and enabled traces/metrics to the application, with its export queue off. It is not a complete
persistent-queue or fleet deployment configuration.
Keep an existing qualified queue/retry policy for outage and restart tolerance; see the
[Collector persistent-queue reference](../../deploy/local/collector-qualification.md).

Log searches default to the last hour and apply an inclusive start and exclusive end
to the stored [log timestamp](../../docs/storage-adapter.md#bounded-delegated-log-search).
Service and body filters are literal and case sensitive. Rows are newest first from
one committed Table version; they are not a live tail.
The client reports row/response-byte truncation and preserves nanosecond timestamp
fractions with integer arithmetic. Only string bodies appear in this first table view.
No sample production data or successful empty fallback is supplied when a service fails.

The Traces view appears on sinks with an existing spans Table. Trace search
uses a span-start-time window and optional exact service name; lookup uses one nonzero
32-character hexadecimal trace ID. Log record details link to that trace when enabled.
Span rows show exact timing, duration, status and whether each parent appears in the
returned results. Late spans, sampling and result limits can leave gaps; duplicates
are retained. No complete-trace or indexed lookup performance claim is made.

Enable metrics to provision one stable raw-points Table in the sink's Project. The Metrics page
is the **Explorer**, modelled on Datadog's Metrics Explorer. Each query row, lettered `a` to `f`,
reads as a sentence: graph a metric from tag filters, aggregated across series and grouped by tag
keys, with a time aggregation. **Add query** adds rows (up to six); a row's letter shows or hides
it, and **Add formula** adds up to four expressions over the letters (`+ − × ÷`, numbers and
parentheses, such as `(a - b) / a * 100`), evaluated per bucket in the browser. Formulas join
lines of grouped queries on identical group tag values; a query without group-by applies to every
group, and queries grouped by different tags are refused with an explanation. A missing operand or
a division by zero is a gap. Hidden queries still load when a drawn formula uses them.

Metric names load in the background when the page opens, and each query's tag keys and values as
soon as its metric is set, so pickers open populated. Filter chips take `key:value`, several
values and negation (`!key:value`); resource attributes have dashed chips. The time aggregation
offers only what the server accepts for the metric: rate and increase for monotonic sums and
distributions, which count observations, and no min or max for histograms or summaries, whose avg
is the mean observation. A query takes at most 20 filters of 100 values and 10 group-by tags.

Time range and interval are shared. The browser computes the automatic interval with the server's
rule (the smallest of 1m to 1d giving at most 300 buckets from the start aligned down to the
interval) and sends it with every query, so all lines share bucket edges; fixed intervals that
would exceed 1,000 buckets are disabled. The chart draws lines over real time with gaps for empty
buckets, from the response's bucket-aligned start. The y axis includes zero and takes the first
line's unit; the tooltip and legend show each line in its own unit (a formula keeps its queries'
unit only for sums, differences and constant scaling). There is one tooltip: the bucket time and
every line's value, highest first, with the line nearest the pointer emphasised. Drag across the
chart to zoom to the selected buckets; that sets an absolute range, turns Live off and adds a
history entry, so Back undoes it. The chart draws at most 50 lines, taking each row's highest
averages in turn, and says when lines are left out. Selecting a legend row shows only that line;
selecting it again restores the rest. A window without series is an empty result, shown as no
data. Budget and unsupported-aggregation errors say what to change, per query. The whole view
lives in the URL search; a single-query link reads as before (`metric=…`), and later queries use
prefixed parameters (`b.metric=…`). Live moves the window every 30 seconds while the tab is
visible and is off by default. Times are UTC.

The metrics explorer and its chart code load only for an enabled metrics destination.

DOM tests use real published components and generated clients with explicit test
transports/auth-state doubles. They cover auth rendering, cookie restoration, session-bound
requests, installation failures, stale-request cancellation, creation retry identity and
bounded log/trace results, trace enablement, correlation and missing-parent display. They do not establish a live browser sign-in or deployed end-to-end
journey. Full browser/real-service qualification is a separate check.

Metric DOM tests additionally cover explorer request building from a shared URL, superseded
request cancellation, relative ranges, background name and tag loading, several queries on shared
buckets with a formula joined by group, legend isolation, the single tooltip, drag-to-zoom with
history, URL restoration after leaving the view, budget/unsupported guidance, an empty window and
opt-in enablement; the explorer's model and formula tests cover multi-query URL round trips,
request building, the automatic interval, the formula parser, evaluator and group join,
aggregations per metric shape, unit formatting and zoom ranges. The actual public chart mounts in
JSDOM with explicit observer/media shims; zero layout prevents canvas initialization. Canvas
visualization and a complete real-service browser journey remain unqualified here.
