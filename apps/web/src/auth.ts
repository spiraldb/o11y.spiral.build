import { Client } from "@spiraldb/sdk";
import { withHttpPolicy } from "@spiraldb/sdk/http";
import { O11yClient } from "@o11y/api";

import { appSinks, projectSinks, signalQueries } from "./browser-query/index.ts";
import { CookieAuth } from "./cookie-auth.ts";

export interface WebEnvironment {
  VITE_SPIRAL_CLIENT_ID?: string;
  VITE_SPIRAL_AUTH_URL?: string;
  VITE_O11Y_ORIGIN?: string;
  VITE_O11Y_APP_AUDIENCE?: string;
  VITE_O11Y_COLLECTOR_URL?: string;
}

export interface BrowserConfiguration {
  clientId: string;
  authUrl: string;
  o11yOrigin: string;
  /** The audience Spiral assigns this app, `<stack API>/apps/<app_id>`, for Collector tokens. */
  appAudience: string;
  /**
   * The hosted o11y collector. When set, new sinks are Projects that a stock Collector writes
   * keylessly through it; otherwise new sinks use the app's own intake.
   */
  collectorUrl?: string;
  origin: string;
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
  return {
    origin,
    clientId,
    authUrl: endpoint(
      environment.VITE_SPIRAL_AUTH_URL ?? "https://auth.spiraldb.com",
      "VITE_SPIRAL_AUTH_URL",
    ),
    o11yOrigin: endpoint(
      environment.VITE_O11Y_ORIGIN ?? origin,
      "VITE_O11Y_ORIGIN",
      true,
    ),
    // An unset build argument arrives as an empty string. Match the backend's
    // O11Y_APP_AUDIENCE default for the production stack.
    appAudience: endpoint(
      environment.VITE_O11Y_APP_AUDIENCE?.trim() ||
        `https://api.spiraldb.dev/apps/${clientId}`,
      "VITE_O11Y_APP_AUDIENCE",
    ),
    collectorUrl: environment.VITE_O11Y_COLLECTOR_URL?.trim()
      ? endpoint(environment.VITE_O11Y_COLLECTOR_URL, "VITE_O11Y_COLLECTOR_URL", true)
      : undefined,
  };
}

export function createRuntime(
  config: BrowserConfiguration,
  fetch?: typeof globalThis.fetch,
) {
  const { origin } = config;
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
  const api = new O11yClient(origin, { fetch: transport, cache: "no-store" });
  return {
    config,
    auth,
    sdk: new Client({ apiUrl: origin, fetch: transport }),
    api,
    queries: signalQueries(appSinks(api), auth),
    /** Reads of sinks on the hosted collector, addressed by Project ID. */
    projectQueries: signalQueries(projectSinks(api), auth),
  };
}
export type BrowserRuntime = ReturnType<typeof createRuntime>;
