# o11y's Worker

A Cloudflare Worker serves the app at its public hostname. It serves the built frontend
(`apps/web/dist`) and holds every Spiral credential. The page holds no token and runs no SDK
sign-in: it reads `/session`, posts forms to sign in and out, and sends every other request to
this Worker on its own origin.

| Path | What the Worker does |
| --- | --- |
| `GET /session` | Always 200 with `@spiraldb/appkit`'s `SessionResponse`, or 503 when Spiral cannot be reached. |
| `POST /oauth/cookie/login` | Starts authorization code with PKCE. Form fields: `returnTo` (a same-origin path) and `prompt`. |
| `GET /oauth/cookie/callback` | Exchanges the code, verifies the access token, seals the session and returns to `returnTo`. |
| `POST /oauth/cookie/logout` | Revokes the grant (best effort), clears the cookies and returns to `/`. |
| `/spiral/*` | Relays an allow-listed set of stack API and ScanDAL requests with the person's token (or a narrowed demo token). |
| `/api/*` | Relays o11y's contract API to the Rust origin with the person's token in place of the cookie. |
| OTLP | Forwards `/sinks/…/v1/{logs,traces,metrics}`, `/projects/…/v1/…` and the gRPC `Export` methods to the Rust origin unchanged. |
| anything else | The built frontend, with an SPA fallback. |

## Session

- **Sign-in.** Standard OAuth with `openid-client` against the issuer's discovery document. Resources (RFC 8707) are the stack API and ScanDAL; scopes are in `src/config.ts`. The callback requires the issuer's `iss` parameter and checks the access token offline against the issuer's JWKS. Checks: issuer, the stack API audience, this app's `client_id`, a `sub` and an `org_id`.
- **Cookies.** `__Host-o11y-session` holds the access token, refresh token, user and Organization. It is a `dir`/`A256GCM` JWE under a key derived from `SESSION_KEY`, with this deployment's origin as its audience. It is `Secure; HttpOnly; SameSite=Lax; Path=/`, and is split into at most four chunks under the browser's per-cookie limit. A session lasts seven days from sign-in, whatever the refreshes. `__Host-o11y-login` holds the PKCE verifier, `state` and `returnTo` for ten minutes.
- **Refresh.** While serving, the Worker refreshes an access token due within 60 seconds and checks that the new token names the same person and Organization. Concurrent refreshes from several tabs are safe: with `SPIRAL_CLIENT_KEY` the Worker authenticates with `private_key_jwt`, and the issuer accepts the previous refresh token for 60 seconds after rotation for authenticated clients (spiraldb/spiraldb#11951). A temporary failure keeps the cookie and answers 503. A refused refresh ends the session, and `SpiralApp` says so.
- **Origins.** Every cookie-authenticated request that is not a `GET` must carry this origin's `Origin` header.

## Demo reads

A visitor without a session can read the Projects listed in `DEMO_PROJECTS`, and nothing else.
The Worker takes the app's token (client credentials with `private_key_jwt`), exchanges it for
the installation `DEMO_INSTALLATION_ID` (jwt-bearer with `client_id` set to the installation),
and narrows that per request with an RFC 8693 token exchange. The exchange carries
`authorization_details: [{ type: "spiral:access", restrictions: [{ resource_id: <project>,
scopes: projects:read catalog:read tables:read }] }]`. `demoToken` refuses any Project that is
not listed, and the relay only asks for one when the request names a listed Project.
Unlisted resources answer 404, as a missing one would. Until a demo Project exists both
settings are empty, and visitors see the splash and the documentation.

## Configuration

`wrangler.jsonc` sets the variables (`PUBLIC_ORIGIN`, `SPIRAL_CLIENT_ID`, the Spiral endpoints,
`O11Y_ORIGIN_URL`, the demo settings). `O11Y_ORIGIN_URL` is the Cloud Run service's own URL,
`https://o11y-v0-2whfyzpoya-uk.a.run.app`: only the Worker calls it, so it needs no hostname of
its own. The secrets are set once with `wrangler secret put` (or in the dashboard), never by CI:

- `SESSION_KEY`: the standard base64 of 32 random bytes (`openssl rand -base64 32`). Rotating it ends every session.
- `SPIRAL_CLIENT_KEY`: the app's private JWK with the `kid` and `alg` it was registered with. Without it the Worker is a public client, which has no refresh grace and no demo reads.

The app's OAuth client must list `https://<host>/oauth/cookie/callback` as a redirect URI, and
must be registered for `private_key_jwt` with the matching public key.

## Deploying

The deploy workflow (`.github/workflows/deploy.yml`) deploys the Worker from develop, after the
Rust service and on the same commit: its `worker` job builds the page and runs `wrangler deploy`
in the `cloudflare` environment, which holds `CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID`
and allows only develop. Production is never deployed by hand. CI bundles the Worker on every
change with `wrangler deploy --dry-run`.

`wrangler.jsonc` declares no route or custom domain, so a deploy reaches only
`o11y.<account subdomain>.workers.dev`. The first cutover, in order:

1. Register the redirect URI and key with Spiral (a spiraldb change).
2. Merge. The deploy releases the Rust service, which no longer signs anyone in, and then the
   Worker. Until step 5, `o11y.spiral.build` still points at Cloud Run and cannot sign in.
3. Set `SESSION_KEY` and `SPIRAL_CLIENT_KEY` on the Worker.
4. Check the Worker on workers.dev: the page, an anonymous `/session`, and an OTLP send to a sink
   path. `PUBLIC_ORIGIN` names o11y.spiral.build, so signing in works only after step 5.
5. Move `o11y.spiral.build` to the Worker: remove the Cloud Run domain mapping and its DNS
   record, and add the hostname as the Worker's custom domain. Then sign in there.
6. Declare the custom domain in `wrangler.jsonc`, so later deploys keep it.

## Local development

```sh
npm run build --workspace @o11y/web   # or run Vite (below) for the page
cd apps/worker
printf 'SESSION_KEY=%s\nSPIRAL_CLIENT_KEY=%s\n' "$(openssl rand -base64 32)" "$(cat dev-key.jwk)" > .dev.vars
npx wrangler dev --var PUBLIC_ORIGIN:http://localhost:5183 --var O11Y_ORIGIN_URL:http://127.0.0.1:8080
```

Vite (`npm run dev` in `apps/web`) proxies `/session`, `/oauth/`, `/spiral/`, `/api/`, `/sinks/`
and `/projects/` to `O11Y_WORKER_ORIGIN` (default `http://127.0.0.1:8787`). A local sign-in
needs an OAuth client whose redirect URIs include `http://localhost:5183/oauth/cookie/callback`.

`npx vitest run apps/worker` tests the Worker against a stand-in issuer, API, ScanDAL and
origin. Those tests do not qualify the live issuer, a deployed Worker or gRPC through
Cloudflare.
