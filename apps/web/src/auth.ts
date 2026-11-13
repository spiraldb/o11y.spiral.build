import { AuthError, BrowserAuth, Client } from "@spiraldb/sdk";
import { withHttpPolicy } from "@spiraldb/sdk/http";
import { O11yClient } from "@o11y/api";

import { CookieAuth } from "./cookie-auth.ts";
import { workspaceRoute } from "./routes.ts";

export interface WebEnvironment {
  VITE_O11Y_COOKIE_SESSION?: string;
  VITE_SPIRAL_CLIENT_ID?: string;
  VITE_SPIRAL_API_URL?: string;
  VITE_SPIRAL_AUTH_URL?: string;
  VITE_SPIRAL_RESOURCE_URL?: string;
  VITE_O11Y_ORIGIN?: string;
}

export interface BrowserConfiguration {
  cookieSession?: boolean;
  clientId: string;
  apiUrl: string;
  authUrl: string;
  resourceUrl: string;
  o11yOrigin: string;
  redirectUri: string;
}

function endpoint(value: string, name: string, originOnly = false): string {
  const url = new URL(value);
  const loopback = ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);
  if (
    (url.protocol !== "https:" && !(url.protocol === "http:" && loopback)) ||
    url.username ||
    url.password ||
    url.search ||
    url.hash ||
    (originOnly && url.pathname !== "/")
  ) {
    throw new Error(
      `${name} must be an HTTPS URL, or HTTP on loopback for local development.`,
    );
  }
  return url.href.replace(/\/$/, "");
}

export function configuration(
  environment: WebEnvironment,
  origin: string,
): BrowserConfiguration | undefined {
  const clientId = environment.VITE_SPIRAL_CLIENT_ID?.trim();
  if (!clientId) return undefined;
  const apiUrl = endpoint(
    environment.VITE_SPIRAL_API_URL ?? "https://api.spiraldb.dev",
    "VITE_SPIRAL_API_URL",
  );
  return {
    cookieSession: environment.VITE_O11Y_COOKIE_SESSION === "1",
    clientId,
    apiUrl,
    authUrl: endpoint(
      environment.VITE_SPIRAL_AUTH_URL ?? "https://auth.spiraldb.com",
      "VITE_SPIRAL_AUTH_URL",
    ),
    resourceUrl: endpoint(
      environment.VITE_SPIRAL_RESOURCE_URL ?? apiUrl,
      "VITE_SPIRAL_RESOURCE_URL",
    ),
    o11yOrigin: endpoint(
      environment.VITE_O11Y_ORIGIN ?? origin,
      "VITE_O11Y_ORIGIN",
      true,
    ),
    redirectUri: new URL("/oauth/callback", origin).href,
  };
}

export function createRuntime(
  config: BrowserConfiguration,
  fetch?: typeof globalThis.fetch,
) {
  const origin = new URL(config.redirectUri).origin;
  if (config.cookieSession) {
    // Clear credentials left by the previous tab-scoped SDK login at cutover.
    try {
      const prefix = `spiral.auth.${config.authUrl}.${config.clientId}`;
      for (const suffix of ["refresh", "pending"])
        sessionStorage.removeItem(`${prefix}.${suffix}`);
    } catch {
      /* Cookie sessions also work when web storage is unavailable. */
    }
    const auth = new CookieAuth(
      config.clientId,
      fetch ?? globalThis.fetch.bind(globalThis),
      origin,
    );
    const transport = withHttpPolicy(auth.sessionFetch, {
      retryOwner: { operation: "o11y-cookie-interaction" },
      maxRetries: 0,
    });
    void auth.restoreSession();
    return {
      config,
      auth,
      sdk: new Client({ apiUrl: origin, fetch: transport }),
      api: new O11yClient(origin, { fetch: transport, cache: "no-store" }),
    };
  }
  const auth = new BrowserAuth({
    clientId: config.clientId,
    authUrl: config.authUrl,
    redirectUri: config.redirectUri,
    resources: [config.resourceUrl],
    scopes: [
      "openid",
      "profile",
      "email",
      "projects:read",
      "catalog:read",
      "catalog:write",
      "tables:read",
      "tables:write",
    ],
    storage: "session",
    fetch,
  });
  const token = async () => {
    const value = await auth.getAccessToken();
    if (!value)
      throw new AuthError("signed_out", "Sign in with Spiral to continue.");
    return value;
  };
  return {
    config,
    auth,
    sdk: new Client({ apiUrl: config.apiUrl, token, fetch }),
    api: new O11yClient(new URL(config.redirectUri).origin, {
      token,
      fetch: withHttpPolicy(fetch ?? globalThis.fetch.bind(globalThis), {
        retryOwner: { operation: "o11y-browser-interaction" },
        maxRetries: 0,
      }),
      cache: "no-store",
    }),
  };
}
export type BrowserRuntime = ReturnType<typeof createRuntime>;

/** Complete the SDK's single-use callback before mounting React's effects. */
export async function finishRedirect(
  runtime: BrowserRuntime,
  location: Location,
  history: History,
): Promise<unknown> {
  if (!runtime.auth.isRedirect(location.href)) return;
  let destination = "/";
  let failure: unknown;
  try {
    const { returnTo } = await runtime.auth.handleRedirect(location.href);
    const target = new URL(returnTo, location.origin);
    if (
      target.origin === location.origin &&
      workspaceRoute(target.pathname).kind !== "unknown"
    ) {
      destination = target.pathname + target.search + target.hash;
    }
  } catch (error) {
    // The SDK retains an existing session on failure; still explain the failed new sign-in.
    failure = error;
  }
  history.replaceState(null, "", destination);
  return failure;
}
