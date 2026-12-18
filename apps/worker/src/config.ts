/** The Worker's bindings: `wrangler.jsonc` sets the variables, `wrangler secret put` the secrets. */
export interface Env {
  /** The built frontend, from Workers Static Assets. */
  ASSETS: Fetcher;
  /** The app's canonical origin, such as `https://o11y.spiral.build`. */
  PUBLIC_ORIGIN: string;
  /** The app's OAuth client ID, which is also its Application ID. */
  SPIRAL_CLIENT_ID: string;
  /** The issuer; defaults to `https://auth.spiraldb.com`. */
  SPIRAL_AUTH_URL?: string;
  /** The stack API; defaults to `https://api.spiraldb.dev`. */
  SPIRAL_API_URL?: string;
  /** The hosted ScanDAL the browser's Table reads go to; defaults to `https://scandal.spiraldb.dev`. */
  SPIRAL_SCANDAL_URL?: string;
  /** The Rust origin that serves o11y's contract API and its OTLP intake. */
  O11Y_ORIGIN_URL: string;
  /** Secret: the standard base64 of 32 random bytes, the key that seals session cookies. */
  SESSION_KEY: string;
  /**
   * Secret, optional: the app's private JWK, with the `kid` it was registered with. With it the
   * Worker authenticates at the token endpoint with `private_key_jwt`, which the issuer's refresh
   * rotation grace period needs. Without it the Worker is a public client.
   */
  SPIRAL_CLIENT_KEY?: string;
  /** The app's installation in Spiral's own Organization, which reads the demo Projects. */
  DEMO_INSTALLATION_ID?: string;
  /** The demo Projects as JSON, `[{ "id": "…", "name": "…" }]`: the only ones a visitor can read. */
  DEMO_PROJECTS?: string;
}

/** The audience of ScanDAL, whose Table reads the Worker relays with the session's token. */
export const SCANDAL_AUDIENCE = "https://scandal.spiraldb.dev";

/** What a signed-in session may do: read and write the Tables of the sinks the person opens. */
export const SCOPES =
  "openid profile email projects:read catalog:read catalog:write tables:read tables:write";

/** What a visitor's narrowed demo token may do on a listed demo Project. */
export const DEMO_SCOPES = ["projects:read", "catalog:read", "tables:read"];

export interface DemoProject {
  id: string;
  name?: string;
}

export interface Settings {
  origin: string;
  clientId: string;
  issuer: string;
  api: string;
  scandal: string;
  upstream: string;
  sessionKey: string;
  clientKey?: string;
  demo?: { installationId: string; projects: DemoProject[] };
}

function endpoint(value: string, name: string): string {
  const url = new URL(value);
  const loopback = ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);
  if (
    (url.protocol !== "https:" && !(url.protocol === "http:" && loopback)) ||
    url.username ||
    url.password ||
    url.search ||
    url.hash
  ) {
    throw new Error(`${name} must be an HTTPS URL, or HTTP on loopback.`);
  }
  return url.href.replace(/\/$/, "");
}

function demoProjects(value: string | undefined): DemoProject[] {
  if (!value?.trim()) return [];
  const parsed: unknown = JSON.parse(value);
  if (!Array.isArray(parsed)) throw new Error("DEMO_PROJECTS must be a JSON array.");
  return parsed.map((entry) => {
    const { id, name } = (entry ?? {}) as Record<string, unknown>;
    if (typeof id !== "string" || !/^[A-Za-z0-9_-]{1,128}$/.test(id))
      throw new Error("Every demo Project needs a Project ID.");
    return { id, name: typeof name === "string" ? name : undefined };
  });
}

/** Reads and checks the bindings. A deployment with a missing or malformed one fails every request. */
export function settings(env: Env): Settings {
  const origin = endpoint(env.PUBLIC_ORIGIN, "PUBLIC_ORIGIN");
  if (new URL(origin).pathname !== "/") throw new Error("PUBLIC_ORIGIN must be an origin.");
  if (!env.SPIRAL_CLIENT_ID?.trim()) throw new Error("SPIRAL_CLIENT_ID is required.");
  if (!env.SESSION_KEY?.trim()) throw new Error("SESSION_KEY is required.");
  const projects = demoProjects(env.DEMO_PROJECTS);
  const installationId = env.DEMO_INSTALLATION_ID?.trim();
  return {
    origin,
    clientId: env.SPIRAL_CLIENT_ID.trim(),
    issuer: endpoint(env.SPIRAL_AUTH_URL || "https://auth.spiraldb.com", "SPIRAL_AUTH_URL"),
    api: endpoint(env.SPIRAL_API_URL || "https://api.spiraldb.dev", "SPIRAL_API_URL"),
    scandal: endpoint(env.SPIRAL_SCANDAL_URL || SCANDAL_AUDIENCE, "SPIRAL_SCANDAL_URL"),
    upstream: endpoint(env.O11Y_ORIGIN_URL, "O11Y_ORIGIN_URL"),
    sessionKey: env.SESSION_KEY,
    clientKey: env.SPIRAL_CLIENT_KEY?.trim() || undefined,
    // Demo reads need both the installation and at least one listed Project.
    demo: installationId && projects.length ? { installationId, projects } : undefined,
  };
}
