// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { CookieAuth } from "./cookie-auth.ts";
import { configuration, createRuntime } from "./auth.ts";

const origin = window.location.origin;
const expiry = Math.floor(Date.now() / 1000) + 300;
function identity(marker: string, accessExpiry = expiry, serverTime = expiry - 300, sessionExpiry = expiry + 600000) {
  return Response.json(
    {
      userId: "user_one",
      organizationId: "org_one",
      expiresAt: String(accessExpiry + 300),
    },
    {
      headers: {
        "x-o11y-server-time": String(serverTime),
        "x-o11y-session": marker,
        "x-o11y-access-expiry": String(accessExpiry),
        "x-o11y-session-expiry": String(sessionExpiry),
      },
    },
  );
}
const opened: CookieAuth[] = [];
afterEach(() => {
  opened.splice(0).forEach((auth) => auth.dispose());
  sessionStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

it("does not discover an issuer when the host owns the cookie session", async () => {
  const transport = vi.fn<typeof fetch>();
  const auth = new CookieAuth("client_test", transport, origin);
  opened.push(auth);
  await Promise.resolve();
  expect(transport).not.toHaveBeenCalled();
});

it("restores the sealed session and sends only the tab binding through both generated clients", async () => {
  const calls = vi.fn<typeof fetch>(async (input, init) => {
    const path = new URL(String(input)).pathname;
    if (path === "/api/browser/session")
      return init?.method === "DELETE"
        ? Response.json(null)
        : identity("binding-one");
    if (path === "/api/apps/user/installation") return Response.json({});
    if (path === "/oauth/cookie/userinfo")
      return Response.json({ sub: "user_one" });
    return Response.json({ sinks: [] });
  });
  const config = configuration(
    {
      VITE_SPIRAL_CLIENT_ID: "client_test",
      VITE_O11Y_ORIGIN: "https://o11y.example",
    },
    origin,
  )!;
  const legacy = `spiral.auth.${config.authUrl}.${config.clientId}.refresh`;
  sessionStorage.setItem(legacy, "old-session");
  const runtime = createRuntime(config, calls);
  expect(runtime.auth).toBeInstanceOf(CookieAuth);
  opened.push(runtime.auth);
  await vi.waitFor(() =>
    expect(runtime.auth.getState()).toEqual({
      status: "signed-in",
      userId: "user_one",
      organizationId: "org_one",
      expiresAt: expect.any(Number),
    }),
  );
  expect(sessionStorage.getItem(legacy)).toBeNull();
  expect(await runtime.auth.getAccessToken()).toBeUndefined();
  await runtime.api.listSinks({});
  await runtime.sdk.apps.getDelegatedInstallation();
  await runtime.auth.user();
  await runtime.auth.signOut();
  expect(runtime.auth.getState().status).toBe("signed-out");
  for (const [input, init] of calls.mock.calls.slice(1)) {
    expect(new URL(String(input)).origin).toBe(origin);
    const headers = new Headers(init?.headers);
    expect(headers.has("authorization")).toBe(false);
    expect(headers.get("x-o11y-session")).toBe("binding-one");
    expect(init?.credentials).toBe("same-origin");
  }
});

it("rejects remote requests and retires an old tab binding after an account switch", async () => {
  let marker = "first";
  const calls = vi.fn<typeof fetch>(async (input) =>
    new URL(String(input)).pathname === "/api/browser/session"
      ? identity(marker)
      : new Response(null, { status: 401 }),
  );
  const auth = new CookieAuth("client_test", calls, origin);
  opened.push(auth);
  await auth.restoreSession();
  await expect(
    auth.sessionFetch("https://other.example/resource"),
  ).rejects.toThrow(/application origin/);
  expect(calls).toHaveBeenCalledTimes(1);
  marker = "second";
  await auth.sessionFetch(`${origin}/api/sinks/one`);
  await vi.waitFor(() => expect(auth.getState().status).toBe("signed-in"));
  expect(
    new Headers(calls.mock.calls[1][1]?.headers).get("x-o11y-session"),
  ).toBe("first");
  expect(calls).toHaveBeenCalledTimes(3);
});

it("returns to sign-in when the issuer rejects renewal without starting another redirect", async () => {
  const calls = vi
    .fn<typeof fetch>()
    .mockResolvedValueOnce(identity("first"))
    .mockResolvedValueOnce(new Response(null, { status: 401 }));
  const auth = new CookieAuth("client_test", calls, origin);
  opened.push(auth);
  const signIn = vi.spyOn(auth, "signIn");
  await auth.restoreSession();
  await auth.restoreSession();
  expect(auth.getState().status).toBe("signed-out");
  expect(signIn).not.toHaveBeenCalled();
});

it.each([-48, 48])("renews on server time with a browser clock offset of %i hours", async (hours) => {
  vi.useFakeTimers();
  const serverTime = expiry - 300;
  vi.setSystemTime(new Date((serverTime + hours * 3600) * 1000));
  const transport = vi.fn<typeof fetch>()
    .mockResolvedValueOnce(identity("one", serverTime + 5, serverTime))
    .mockResolvedValueOnce(identity("one", serverTime + 305, serverTime + 6));
  const auth = new CookieAuth("client_test", transport, origin);
  opened.push(auth);
  await auth.restoreSession();
  const first = auth.getState();
  expect(first.status).toBe("signed-in");
  if (first.status === "signed-in")
    expect(first.expiresAt - Date.now()).toBe((expiry + 600000 - serverTime) * 1000);
  await vi.advanceTimersByTimeAsync(4999);
  expect(transport).toHaveBeenCalledTimes(1);
  await vi.advanceTimersByTimeAsync(1001);
  expect(transport).toHaveBeenCalledTimes(2);
  expect(auth.getState().status).toBe("signed-in");
});

it("retains the workspace and backs off while renewal is unavailable", async () => {
  vi.useFakeTimers();
  vi.stubGlobal("navigator", {
    locks: { request: (_name: string, run: () => Promise<unknown>) => run() },
  });
  const serverTime = expiry - 300;
  const transport = vi.fn<typeof fetch>()
    .mockResolvedValueOnce(identity("one", serverTime + 1, serverTime))
    .mockResolvedValueOnce(new Response(null, { status: 503 }))
    .mockRejectedValueOnce(new TypeError("Offline"))
    .mockResolvedValueOnce(identity("one", serverTime + 305, serverTime + 5))
    .mockResolvedValueOnce(Response.json({}));
  const auth = new CookieAuth("client_test", transport, origin);
  opened.push(auth);
  await auth.restoreSession();
  const workspace = auth.getState();
  await vi.advanceTimersByTimeAsync(2000);
  expect(auth.getState()).toBe(workspace);
  const write = () => auth.sessionFetch(`${origin}/api/sinks`, { method: "POST" });
  await expect(write()).rejects.toThrow(/renew/);
  expect(transport).toHaveBeenCalledTimes(2);
  await vi.advanceTimersByTimeAsync(1000);
  expect(auth.getState()).toBe(workspace);
  await vi.advanceTimersByTimeAsync(1999);
  expect(transport).toHaveBeenCalledTimes(3);
  await vi.advanceTimersByTimeAsync(1);
  expect(transport).toHaveBeenCalledTimes(4);
  await write();
  expect(transport.mock.calls.map(([, init]) => init?.method)).toEqual(Array(5).fill("POST"));
  expect(new Headers(transport.mock.calls[4][1]?.headers).get("x-o11y-session")).toBe("one");
});

it("ends retries at the original session deadline during an outage", async () => {
  vi.useFakeTimers();
  const serverTime = expiry - 300;
  const transport = vi.fn<typeof fetch>(async () => new Response(null, { status: 503 }))
    .mockResolvedValueOnce(identity("one", serverTime + 1, serverTime, serverTime + 4));
  const auth = new CookieAuth("client_test", transport, origin);
  opened.push(auth);
  await auth.restoreSession();
  await vi.advanceTimersByTimeAsync(3000);
  expect(auth.getState().status).toBe("signed-in");
  await vi.advanceTimersByTimeAsync(1000);
  expect(auth.getState().status).toBe("signed-out");
  const attempts = transport.mock.calls.length;
  await vi.advanceTimersByTimeAsync(60_000);
  expect(transport).toHaveBeenCalledTimes(attempts);
});

it("restores before the first write after sleep even when the monotonic clock paused", async () => {
  vi.useFakeTimers();
  const serverTime = expiry - 300;
  const transport = vi.fn<typeof fetch>()
    .mockResolvedValueOnce(identity("one", serverTime + 3, serverTime))
    .mockResolvedValueOnce(identity("one", serverTime + 3900, serverTime + 3600))
    .mockResolvedValueOnce(Response.json({}));
  const auth = new CookieAuth("client_test", transport, origin);
  opened.push(auth);
  await auth.restoreSession();
  vi.setSystemTime(Date.now() + 3600_000);
  await auth.sessionFetch(`${origin}/api/sinks`, { method: "POST" });
  expect(transport.mock.calls.map(([input]) => new URL(String(input)).pathname)).toEqual([
    "/api/browser/session", "/api/browser/session", "/api/sinks",
  ]);
});
