import { Hono } from "hono";

import { settings, type Env } from "./config.ts";
import { api, intake, isIntake } from "./origin.ts";
import { Context, callback, login, logout, sessionRoute } from "./session.ts";
import { SPIRAL_PREFIX, relay } from "./spiral.ts";

/**
 * o11y's Worker: the only public entry point, and the only place a Spiral credential lives.
 *
 * - `/oauth/cookie/*` and `/session`: the session routes appkit's `SpiralApp` expects.
 * - `/spiral/*`: allow-listed platform reads with the person's token, or a narrowed demo token.
 * - `/api/*`: o11y's contract API on the Rust origin, with the person's token.
 * - OTLP intake: forwarded to the Rust origin with the Collector's own credential.
 * - Everything else: the built frontend, with its single-page fallback.
 */
export const app = new Hono<{ Bindings: Env; Variables: { context: Context } }>();

app.use("*", async (c, next) => {
  const path = new URL(c.req.url).pathname;
  // Static assets need no settings; everything else reads them, and fails closed without them.
  if (!isWorkerPath(path)) return next();
  let context: Context;
  try {
    context = await Context.create(settings(c.env), c.req.raw);
  } catch {
    return new Response("Observability is not configured.", { status: 500 });
  }
  c.set("context", context);
  await next();
  c.res = context.finish(c.res);
  c.res.headers.set("referrer-policy", "no-referrer");
});

app.post("/oauth/cookie/login", (c) => login(c.var.context));
app.get("/oauth/cookie/callback", (c) => callback(c.var.context));
app.post("/oauth/cookie/logout", (c) => logout(c.var.context));
app.get("/session", (c) => sessionRoute(c.var.context));
app.all(`${SPIRAL_PREFIX}/*`, (c) => relay(c.var.context));
app.all("/api/*", (c) => api(c.var.context));
app.post("*", async (c, next) => (isIntake(new URL(c.req.url).pathname) ? intake(c.var.context) : next()));
app.all("*", (c) => c.env.ASSETS.fetch(c.req.raw));

/** The paths the Worker answers itself; `wrangler.jsonc` runs the Worker first for the same ones. */
export function isWorkerPath(path: string): boolean {
  return (
    path === "/session" ||
    path.startsWith("/oauth/") ||
    path.startsWith(`${SPIRAL_PREFIX}/`) ||
    path.startsWith("/api/") ||
    isIntake(path)
  );
}

export default app;
