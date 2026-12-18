import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { SignJWT, exportJWK, generateKeyPair } from "jose";

import type { Env } from "./config.ts";
import { resetDemoCaches, demoToken, NotDemo } from "./demo.ts";
import { app } from "./index.ts";
import { resetOAuthCaches } from "./oauth.ts";
import { returnPath } from "./session.ts";
import { settings as readSettings } from "./config.ts";

const ORIGIN = "https://o11y.test";
const ISSUER = "https://auth.test";
const API = "https://api.test";
const SCANDAL = "https://scandal.test";
const UPSTREAM = "https://origin.test";
const CLIENT = "client_o11y";

const { privateKey, publicKey } = await generateKeyPair("ES256", { extractable: true });
const jwk = { ...(await exportJWK(publicKey)), kid: "issuer-key", alg: "ES256" };
const clientKeys = await generateKeyPair("ES256", { extractable: true });
const clientJwk = JSON.stringify({ ...(await exportJWK(clientKeys.privateKey)), kid: "app-key", alg: "ES256" });

function env(overrides: Partial<Env> = {}): Env {
  return {
    ASSETS: { fetch: async () => new Response("<!doctype html>app") } as unknown as Fetcher,
    PUBLIC_ORIGIN: ORIGIN,
    SPIRAL_CLIENT_ID: CLIENT,
    SPIRAL_AUTH_URL: ISSUER,
    SPIRAL_API_URL: API,
    SPIRAL_SCANDAL_URL: SCANDAL,
    O11Y_ORIGIN_URL: UPSTREAM,
    SESSION_KEY: btoa(String.fromCharCode(...new Uint8Array(32).fill(7))),
    SPIRAL_CLIENT_KEY: clientJwk,
    DEMO_INSTALLATION_ID: "inst_demo",
    DEMO_PROJECTS: JSON.stringify([{ id: "proj_demo", name: "Demo" }]),
    ...overrides,
  };
}

async function accessToken(claims: Record<string, unknown> = {}, lifetime = 3600) {
  return new SignJWT({ client_id: CLIENT, org_id: "org_1", ...claims })
    .setProtectedHeader({ alg: "ES256", kid: "issuer-key" })
    .setIssuer(ISSUER)
    .setSubject((claims.sub as string) ?? "user_1")
    .setAudience([API, "https://scandal.spiraldb.dev"])
    .setIssuedAt()
    .setExpirationTime(Math.floor(Date.now() / 1000) + lifetime)
    .sign(privateKey);
}

interface Call {
  url: string;
  method: string;
  headers: Headers;
  body: string;
}

/** A fake issuer, stack, ScanDAL and origin. `token` decides each token-endpoint answer. */
class Spiral {
  calls: Call[] = [];
  token: (form: URLSearchParams) => Promise<Response> = async (form) => this.defaultToken(form);
  installation: unknown = {
    installation: { id: "inst_1", status: "active", applicationId: CLIENT, organizationId: "org_1" },
    configurationUrl: "https://studio.test/install",
  };

  async defaultToken(form: URLSearchParams): Promise<Response> {
    switch (form.get("grant_type")) {
      case "authorization_code":
        return Response.json({ access_token: await accessToken(), token_type: "Bearer", expires_in: 3600, refresh_token: "refresh-1" });
      case "refresh_token":
        return Response.json({ access_token: await accessToken(), token_type: "Bearer", expires_in: 3600, refresh_token: "refresh-2" });
      default:
        return Response.json({ access_token: `issued-${form.get("grant_type")}`, token_type: "Bearer", expires_in: 3600 });
    }
  }

  fetch = async (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
    const request = new Request(input, init);
    const url = new URL(request.url);
    const body = request.method === "GET" ? "" : await request.text();
    this.calls.push({ url: request.url, method: request.method, headers: request.headers, body });
    if (url.href === `${ISSUER}/.well-known/openid-configuration`)
      return Response.json({
        issuer: ISSUER,
        authorization_endpoint: `${ISSUER}/oauth/authorize`,
        token_endpoint: `${ISSUER}/oauth/token`,
        jwks_uri: `${ISSUER}/.well-known/jwks.json`,
        userinfo_endpoint: `${ISSUER}/userinfo`,
        revocation_endpoint: `${ISSUER}/oauth/revoke`,
        authorization_response_iss_parameter_supported: true,
      });
    if (url.href === `${ISSUER}/.well-known/jwks.json`) return Response.json({ keys: [jwk] });
    if (url.href === `${ISSUER}/oauth/token`) return this.token(new URLSearchParams(body));
    if (url.href === `${ISSUER}/oauth/revoke`) return new Response(null, { status: 200 });
    if (url.href === `${ISSUER}/userinfo`) return Response.json({ sub: "user_1", name: "Ada", email: "ada@example.com" });
    if (url.href === `${API}/api/organizations/org_1`) return Response.json({ id: "org_1", name: "Analytical Engines" });
    if (url.href === `${API}/api/apps/user/installation`) return Response.json(this.installation);
    if (url.href === `${API}/api/apps/user/installations/inst_1/projects/list`) return Response.json({ projects: [{ id: "proj_own", organizationId: "org_1" }] });
    if (url.origin === API || url.origin === SCANDAL || url.origin === UPSTREAM) return Response.json({ relayed: url.pathname });
    return new Response("unexpected", { status: 599 });
  };

  tokenRequests(grant: string): URLSearchParams[] {
    return this.calls
      .filter((call) => call.url === `${ISSUER}/oauth/token`)
      .map((call) => new URLSearchParams(call.body))
      .filter((form) => form.get("grant_type") === grant);
  }
}

let spiral: Spiral;
beforeEach(() => {
  spiral = new Spiral();
  vi.stubGlobal("fetch", spiral.fetch);
  resetOAuthCaches();
  resetDemoCaches();
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

function request(path: string, init: RequestInit & { cookies?: string[] } = {}) {
  const headers = new Headers(init.headers);
  if (init.cookies?.length) headers.set("cookie", init.cookies.map((c) => c.split(";")[0]).join("; "));
  return app.request(`${ORIGIN}${path}`, { ...init, headers }, env());
}

/** The cookies a response sets, keeping only those still set (not cleared). */
function setCookies(response: Response): string[] {
  return response.headers.getSetCookie();
}

function form(values: Record<string, string>) {
  return { method: "POST", body: new URLSearchParams(values), headers: { origin: ORIGIN } };
}

/** Signs in through login and callback, returning the session's cookies. */
async function signIn(returnTo = "/explore/sink/logs"): Promise<string[]> {
  const started = await request("/oauth/cookie/login", form({ returnTo }));
  const authorize = new URL(started.headers.get("location")!);
  const loginCookies = setCookies(started);
  const finished = await request(`/oauth/cookie/callback?code=good-code&state=${authorize.searchParams.get("state")}&iss=${encodeURIComponent(ISSUER)}`, { cookies: loginCookies });
  expect(finished.status).toBe(303);
  expect(finished.headers.get("location")).toBe(`${ORIGIN}${returnTo}`);
  return setCookies(finished).filter((cookie) => cookie.startsWith("__Host-o11y-session") && !cookie.includes("Max-Age=0"));
}

describe("session routes", () => {
  it("answers a visitor with the demo Projects", async () => {
    const response = await request("/session");
    expect(response.status).toBe(200);
    expect(await response.json()).toEqual({ status: "anonymous", projects: [{ id: "proj_demo", name: "Demo", isDemo: true }] });
  });

  it("starts sign-in with PKCE, both resources and the prompt, from the app's own pages only", async () => {
    const response = await request("/oauth/cookie/login", form({ returnTo: "/explore/x/logs?q=1", prompt: "select_account" }));
    expect(response.status).toBe(303);
    const location = new URL(response.headers.get("location")!);
    expect(location.origin + location.pathname).toBe(`${ISSUER}/oauth/authorize`);
    expect(location.searchParams.get("client_id")).toBe(CLIENT);
    expect(location.searchParams.get("redirect_uri")).toBe(`${ORIGIN}/oauth/cookie/callback`);
    expect(location.searchParams.get("code_challenge_method")).toBe("S256");
    expect(location.searchParams.get("prompt")).toBe("select_account");
    expect(location.searchParams.getAll("resource")).toEqual([API, "https://scandal.spiraldb.dev"]);
    expect(setCookies(response).some((c) => c.startsWith("__Host-o11y-login=") && c.includes("HttpOnly") && c.includes("Secure"))).toBe(true);

    const crossSite = await app.request(`${ORIGIN}/oauth/cookie/login`, { ...form({}), headers: { origin: "https://evil.test" } }, env());
    expect(crossSite.status).toBe(403);
  });

  it("finishes sign-in as a confidential client and reports the person, Organization, installation and Projects", async () => {
    const cookies = await signIn();
    const exchange = spiral.tokenRequests("authorization_code")[0]!;
    expect(exchange.get("client_assertion_type")).toBe("urn:ietf:params:oauth:client-assertion-type:jwt-bearer");
    expect(exchange.getAll("resource")).toEqual([API, "https://scandal.spiraldb.dev"]);
    expect(exchange.get("code_verifier")).toBeTruthy();
    expect(cookies.every((cookie) => cookie.includes("HttpOnly") && cookie.includes("SameSite=Lax"))).toBe(true);

    const response = await request("/session", { cookies });
    expect(await response.json()).toEqual({
      status: "signed-in",
      user: { id: "user_1", name: "Ada", email: "ada@example.com" },
      organization: { id: "org_1", name: "Analytical Engines" },
      installation: { status: "active" },
      projects: [
        { id: "proj_own", isDemo: false },
        { id: "proj_demo", name: "Demo", isDemo: true },
      ],
    });
  });

  it("reports an installation the Organization still needs, with where to set it up", async () => {
    const cookies = await signIn();
    spiral.installation = { installation: null, configurationUrl: "https://studio.test/install" };
    const body = (await (await request("/session", { cookies })).json()) as { installation: unknown };
    expect(body.installation).toEqual({ status: "none", configurationUrl: "https://studio.test/install" });
  });

  it("refuses a callback without its sign-in, or with another state", async () => {
    const lost = await request(`/oauth/cookie/callback?code=good-code&state=x&iss=${encodeURIComponent(ISSUER)}`);
    expect(lost.status).toBe(400);
    const started = await request("/oauth/cookie/login", form({}));
    const forged = await request(`/oauth/cookie/callback?code=good-code&state=forged&iss=${encodeURIComponent(ISSUER)}`, { cookies: setCookies(started) });
    expect(forged.status).toBe(400);
    expect(spiral.tokenRequests("authorization_code")).toHaveLength(0);
  });

  it("refreshes tokens that are due while serving, and keeps the session when the issuer is down", async () => {
    const cookies = await signIn();
    vi.useFakeTimers({ toFake: ["Date"] });
    vi.setSystemTime(Date.now() + 3600_000);
    const refreshed = await request("/session", { cookies });
    expect(refreshed.status).toBe(200);
    expect(spiral.tokenRequests("refresh_token")[0]!.get("refresh_token")).toBe("refresh-1");
    const renewed = setCookies(refreshed).filter((c) => c.startsWith("__Host-o11y-session") && !c.includes("Max-Age=0"));
    expect(renewed.length).toBeGreaterThan(0);

    spiral.token = async () => new Response(JSON.stringify({ error: "temporarily_unavailable" }), { status: 503, headers: { "content-type": "application/json" } });
    const down = await request("/session", { cookies });
    expect(down.status).toBe(503);
    expect(setCookies(down)).toEqual([]);
  });

  it("ends a session whose refresh the issuer refuses", async () => {
    const cookies = await signIn();
    vi.useFakeTimers({ toFake: ["Date"] });
    vi.setSystemTime(Date.now() + 3600_000);
    spiral.token = async () => new Response(JSON.stringify({ error: "invalid_grant" }), { status: 400, headers: { "content-type": "application/json" } });
    const response = await request("/session", { cookies });
    expect(await response.json()).toEqual({ status: "expired", projects: [{ id: "proj_demo", name: "Demo", isDemo: true }] });
    expect(setCookies(response).some((c) => c.startsWith("__Host-o11y-session=;") && c.includes("Max-Age=0"))).toBe(true);
  });

  it("treats a cookie sealed for another deployment as an ended session", async () => {
    const cookies = await signIn();
    const other = await app.request(`${ORIGIN}/session`, { headers: { cookie: cookies.map((c) => c.split(";")[0]).join("; ") } }, env({ SPIRAL_CLIENT_ID: "client_other" }));
    expect(((await other.json()) as { status: string }).status).toBe("expired");
  });

  it("signs out: revokes the refresh token, clears the cookie, goes home", async () => {
    const cookies = await signIn();
    const response = await request("/oauth/cookie/logout", { ...form({}), cookies });
    expect(response.status).toBe(303);
    expect(response.headers.get("location")).toBe(`${ORIGIN}/`);
    const revoked = spiral.calls.find((call) => call.url === `${ISSUER}/oauth/revoke`)!;
    expect(new URLSearchParams(revoked.body).get("token")).toBe("refresh-1");
    expect(setCookies(response).some((c) => c.startsWith("__Host-o11y-session=;"))).toBe(true);
  });

  it("returns only to paths on this origin", () => {
    expect(returnPath(ORIGIN, "/explore/a/logs?x=1#y")).toBe("/explore/a/logs?x=1#y");
    for (const bad of ["https://evil.test/", "//evil.test", "/\\evil.test", "/oauth/cookie/login", "relative", null, "/a\nb"])
      expect(returnPath(ORIGIN, bad)).toBe("/");
  });
});

describe("o11y's API and the OTLP intake", () => {
  it("sends the API to the origin with the person's token and never their cookies", async () => {
    const cookies = await signIn();
    const response = await request("/api/sinks/list", { method: "POST", body: "{}", headers: { origin: ORIGIN, authorization: "Bearer forged" }, cookies });
    expect(await response.json()).toEqual({ relayed: "/api/sinks/list" });
    const sent = spiral.calls.at(-1)!;
    expect(sent.url).toBe(`${UPSTREAM}/api/sinks/list`);
    expect(sent.headers.get("authorization")).toMatch(/^Bearer ey/);
    expect(sent.headers.get("cookie")).toBeNull();
  });

  it("refuses a cross-site write that carries the session", async () => {
    const cookies = await signIn();
    expect((await request("/api/sinks/list", { method: "POST", headers: { origin: "https://evil.test" }, cookies })).status).toBe(403);
  });

  it("forwards OTLP with the Collector's own credential", async () => {
    for (const path of ["/sinks/abc/v1/logs", "/projects/p/sinks/t/v1/metrics", "/opentelemetry.proto.collector.trace.v1.TraceService/Export"]) {
      const response = await request(path, { method: "POST", body: "otlp", headers: { authorization: "Bearer collector", cookie: "__Host-o11y-session=x" } });
      expect(response.status).toBe(200);
      const sent = spiral.calls.at(-1)!;
      expect(sent.url).toBe(`${UPSTREAM}${path}`);
      expect(sent.headers.get("authorization")).toBe("Bearer collector");
      expect(sent.headers.get("cookie")).toBeNull();
      expect(sent.body).toBe("otlp");
    }
  });

  it("serves the frontend for every other path", async () => {
    expect(await (await request("/explore/x/logs")).text()).toContain("app");
  });
});

describe("platform reads", () => {
  it("relays allow-listed reads with the person's token and nothing else", async () => {
    const cookies = await signIn();
    const read = await request("/spiral/api/catalog/projects/proj_own/branches/by-name?name=main", { cookies });
    expect(await read.json()).toEqual({ relayed: "/api/catalog/projects/proj_own/branches/by-name" });
    expect(spiral.calls.at(-1)!.url).toBe(`${API}/api/catalog/projects/proj_own/branches/by-name?name=main`);
    const scan = await request("/spiral/scandal/scans/plan", { method: "POST", body: "{}", headers: { origin: ORIGIN, "content-type": "application/json" }, cookies });
    expect(scan.status).toBe(200);
    expect(spiral.calls.at(-1)!.url).toBe(`${SCANDAL}/scans/plan`);

    const before = spiral.calls.length;
    for (const [path, method] of [
      ["/spiral/scandal/tables/write", "POST"],
      ["/spiral/api/catalog/projects/proj_own/commits", "POST"],
      ["/spiral/api/apps/installations", "GET"],
      ["/spiral/api/catalog/projects/..%2F..%2Fadmin/branches/by-name", "GET"],
    ] as const)
      expect((await request(path, { method, headers: { origin: ORIGIN }, cookies })).status).toBe(404);
    expect(spiral.calls.slice(before).filter((call) => call.url.startsWith(API) || call.url.startsWith(SCANDAL))).toEqual([]);
  });

  it("reads a demo Project for a visitor with the installation's token narrowed to that Project", async () => {
    const response = await request("/spiral/api/catalog/projects/proj_demo/branches/by-name?name=main");
    expect(response.status).toBe(200);
    const [bearer] = spiral.tokenRequests("urn:ietf:params:oauth:grant-type:jwt-bearer");
    expect(bearer!.get("client_id")).toBe("inst_demo");
    expect(bearer!.get("assertion")).toBe("issued-client_credentials");
    const [exchange] = spiral.tokenRequests("urn:ietf:params:oauth:grant-type:token-exchange");
    expect(exchange!.get("subject_token")).toBe("issued-urn:ietf:params:oauth:grant-type:jwt-bearer");
    expect(JSON.parse(exchange!.get("authorization_details")!)).toEqual([
      { type: "spiral:access", restrictions: [{ resource_id: "proj_demo", scopes: ["projects:read", "catalog:read", "tables:read"] }] },
    ]);
    expect(spiral.calls.at(-1)!.headers.get("authorization")).toBe("Bearer issued-urn:ietf:params:oauth:grant-type:token-exchange");

    // The narrowed token is reused until it is near expiry.
    await request("/spiral/api/catalog/projects/proj_demo/branches/by-name?name=main");
    expect(spiral.tokenRequests("urn:ietf:params:oauth:grant-type:token-exchange")).toHaveLength(1);
  });

  it("conceals every other Project from a visitor, as missing, without minting anything", async () => {
    for (const path of ["/spiral/api/catalog/projects/proj_other/branches/by-name", "/spiral/api/apps/user/installation"])
      expect((await request(path)).status).toBe(404);
    expect(spiral.calls.filter((call) => call.url.endsWith("/oauth/token"))).toEqual([]);
  });

  it("never narrows a token to a Project outside the demo list", async () => {
    const settings = readSettings(env());
    await expect(demoToken(settings, ["proj_demo", "proj_other"])).rejects.toBeInstanceOf(NotDemo);
    await expect(demoToken(settings, [])).rejects.toBeInstanceOf(NotDemo);
    await expect(demoToken(readSettings(env({ DEMO_PROJECTS: "[]" })), ["proj_demo"])).rejects.toBeInstanceOf(NotDemo);
    expect(spiral.calls).toEqual([]);
  });
});
