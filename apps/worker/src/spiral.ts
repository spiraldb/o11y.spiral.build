import type { Settings } from "./config.ts";
import { NotDemo, demoToken, isDemoProject } from "./demo.ts";
import { Unavailable } from "./oauth.ts";
import { type Context, currentSession, serviceError } from "./session.ts";

/** Where the page's SDK client sends Spiral's platform requests; the Worker attaches the token. */
export const SPIRAL_PREFIX = "/spiral";

/**
 * The largest request body relayed, chosen rather than measured: an aggregate's merge of the
 * groups every split returned is the largest request the read path sends.
 */
const BODY_LIMIT = 16 * 1024 * 1024;

/** Request headers relayed besides the token. An Arrow-bodied ScanDAL call carries its JSON in `scandal-request`. */
const REQUEST_HEADERS = ["content-type", "accept", "scandal-request"];
/** Response headers relayed: the body's type and ScanDAL's backoff when it sheds load. */
const RESPONSE_HEADERS = ["content-type", "retry-after"];

/** The ScanDAL operations of the browser's read path. Every write and blob read answers 404. */
const SCANDAL_READS = new Set(["tables/describe", "scans/plan", "scans/read", "scans/merge-agg"]);

/** One allowed platform request: where it goes, and which demo Projects a visitor's token may name. */
interface Route {
  url: string;
  /**
   * The demo Projects this request reads with a narrowed demo token: `path` when the path names a
   * listed one, for everyone, since a person's own token cannot reach Spiral's Organization;
   * `visitor` for every listed one, for visitors only, when the request names no Project.
   */
  demo?: "path" | "visitor";
  project?: string;
}

function safeId(id: string | undefined): id is string {
  return !!id && id.length <= 128 && id !== "." && id !== ".." && !/[\p{Cc}/\\]/u.test(id);
}

/** The platform route a `/spiral/*` path names, if it is one the page may use. */
function route(settings: Settings, method: string, path: string, search: string): Route | undefined {
  const segments = path.slice(SPIRAL_PREFIX.length + 1).split("/").map(decodeURIComponent);
  const api = (...parts: string[]) => `${settings.api}/api/${parts.map(encodeURIComponent).join("/")}`;
  const [first, ...rest] = segments;
  if (first === "scandal") {
    const operation = rest.join("/");
    if (method !== "POST" || !SCANDAL_READS.has(operation)) return undefined;
    // ScanDAL resolves the Table from the body; a visitor's token reaches only the demo Projects.
    return { url: `${settings.scandal}/${operation}`, demo: "visitor" };
  }
  if (first !== "api") return undefined;
  const [service, ...parts] = rest;
  if (service === "apps" && method === "GET" && parts.join("/") === "user/installation") return { url: api("apps", "user", "installation") };
  if (service === "apps" && method === "POST" && parts.length === 5 && parts[0] === "user" && parts[1] === "installations" && safeId(parts[2]) && parts[3] === "projects" && parts[4] === "list")
    return { url: api("apps", "user", "installations", parts[2], "projects", "list") };
  if (service === "organizations" && method === "GET" && parts.length === 1 && safeId(parts[0])) return { url: api("organizations", parts[0]) };
  if (service === "catalog" && parts[0] === "projects" && safeId(parts[1])) {
    const project = parts[1];
    const demo = { demo: "path", project } as const;
    if (method === "GET" && parts.length === 4 && parts[2] === "branches" && parts[3] === "by-name")
      return { url: api("catalog", "projects", project, "branches", "by-name") + search, ...demo };
    if (method === "POST" && parts.length === 6 && parts[2] === "commits" && safeId(parts[3]) && parts[4] === "namespace" && parts[5] === "resolve")
      return { url: api("catalog", "projects", project, "commits", parts[3], "namespace", "resolve"), ...demo };
  }
  return undefined;
}

/** A missing resource, in the shape the SDK reads: what a visitor sees for anything outside the demos. */
function notFound(): Response {
  return serviceError("NotFound");
}

/**
 * `/spiral/*`: an allow-listed platform request, sent on with the signed-in person's token, or
 * for a visitor with a demo token narrowed to the demo Projects it names.
 */
export async function relay(context: Context): Promise<Response> {
  const { request, settings } = context;
  const url = new URL(request.url);
  let target: Route | undefined;
  try {
    target = route(settings, request.method, url.pathname, url.search);
  } catch {
    target = undefined; // A malformed percent-encoding.
  }
  if (!target) return notFound();
  if (request.method !== "GET" && context.hasSessionCookie() && !context.sameOrigin()) return new Response("Forbidden", { status: 403 });
  const length = Number(request.headers.get("content-length") ?? 0);
  if (length > BODY_LIMIT) return serviceError("InvalidArgument");
  let token: string;
  try {
    const session = await currentSession(context);
    if (target.demo === "path" && target.project && isDemoProject(settings, target.project)) {
      token = await demoToken(settings, [target.project]);
    } else if (session) {
      token = session.access;
    } else if (target.demo === "visitor" && settings.demo) {
      token = await demoToken(settings, settings.demo.projects.map((project) => project.id));
    } else {
      return context.hasSessionCookie() ? serviceError("Unauthenticated") : notFound();
    }
  } catch (error) {
    if (error instanceof NotDemo) return notFound();
    if (error instanceof Unavailable) return serviceError("Unavailable");
    throw error;
  }
  return send(request, target.url, token);
}

async function send(request: Request, url: string, token: string): Promise<Response> {
  const headers = new Headers({ authorization: `Bearer ${token}` });
  for (const name of REQUEST_HEADERS) {
    const value = request.headers.get(name);
    if (value !== null) headers.set(name, value);
  }
  let upstream: Response;
  try {
    upstream = await fetch(url, {
      method: request.method,
      headers,
      body: request.method === "GET" || request.method === "HEAD" ? undefined : request.body,
      // The token reaches only the configured stack API and ScanDAL.
      redirect: "manual",
      // A streamed body is sent as it arrives; Node's fetch, which the tests run on, requires saying so.
      duplex: "half",
    } as RequestInit);
  } catch {
    return serviceError("Unavailable");
  }
  if (upstream.status >= 300 && upstream.status < 400) return serviceError("Unavailable");
  const relayed = new Headers({ "x-content-type-options": "nosniff", "cache-control": "private, no-store" });
  for (const name of RESPONSE_HEADERS) {
    const value = upstream.headers.get(name);
    if (value !== null) relayed.set(name, value);
  }
  // The body streams, so an Arrow response reaches the page batch by batch.
  return new Response(upstream.body, { status: upstream.status, headers: relayed });
}
