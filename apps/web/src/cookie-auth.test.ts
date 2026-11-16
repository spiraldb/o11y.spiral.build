// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { CookieAuth } from "./cookie-auth.ts";
import { configuration, createRuntime } from "./auth.ts";

const origin = window.location.origin;
const expiry = Math.floor(Date.now() / 1000) + 300;
function identity(marker: string, accessExpiry = expiry, serverTime = expiry - 300) {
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
        "x-o11y-session-expiry": String(expiry + 600000),
      },
    },
  );
}
const opened: CookieAuth[] = [];
afterEach(() => {
  opened.splice(0).forEach((auth) => auth.dispose());
  sessionStorage.clear();
  vi.restoreAllMocks();
  vi.useRealTimers();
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
  await runtime.sdk.apps.getUserInstallation();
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
