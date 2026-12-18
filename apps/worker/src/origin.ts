import { Unavailable } from "./oauth.ts";
import { type Context, currentSession, serviceError } from "./session.ts";

/**
 * The paths of the Rust origin's OTLP intake: OTLP/HTTP per sink and per Project sink, and the
 * standard OTLP/gRPC services. A Collector authenticates itself, so these carry its credential
 * through untouched and never the page's session.
 */
const INTAKE = [
  /^\/sinks\/[^/]+\/v1\/(logs|traces|metrics)$/,
  /^\/projects\/[^/]+\/sinks\/[^/]+\/v1\/(logs|traces|metrics)$/,
  /^\/projects\/[^/]+\/sinks\/[^/]+\/workloads\/[^/]+\/v1\/(logs|traces|metrics)$/,
  /^\/opentelemetry\.proto\.collector\.(logs|trace|metrics)\.v1\.(Logs|Trace|Metrics)Service\/Export$/,
];

export function isIntake(path: string): boolean {
  return INTAKE.some((pattern) => pattern.test(path));
}

/** Headers no hop forwards: the connection's own, and the browser's cookies, which hold the session. */
const HOP_HEADERS = ["connection", "keep-alive", "proxy-connection", "transfer-encoding", "upgrade", "host", "cookie"];

function forwardedHeaders(request: Request): Headers {
  const headers = new Headers(request.headers);
  for (const name of HOP_HEADERS) headers.delete(name);
  return headers;
}

/** The origin's answer, without any cookie it set: the Worker alone manages the browser's cookies. */
function relayed(upstream: Response): Response {
  const headers = new Headers(upstream.headers);
  headers.delete("set-cookie");
  return new Response(upstream.body, { status: upstream.status, statusText: upstream.statusText, headers });
}

async function toOrigin(context: Context, headers: Headers): Promise<Response> {
  const { request, settings } = context;
  const url = new URL(request.url);
  try {
    return relayed(
      await fetch(`${settings.upstream}${url.pathname}${url.search}`, {
        method: request.method,
        headers,
        body: request.method === "GET" || request.method === "HEAD" ? undefined : request.body,
        redirect: "manual",
        // A streamed body is sent as it arrives; Node's fetch, which the tests run on, requires saying so.
        duplex: "half",
      } as RequestInit),
    );
  } catch {
    return serviceError("Unavailable");
  }
}

/**
 * OTLP intake on the app's own hostname, so released Collectors keep working: the body and the
 * Collector's credential go to the origin, which admits the producer, writes and acknowledges.
 * The Worker never acknowledges or buffers.
 */
export function intake(context: Context): Promise<Response> {
  return toOrigin(context, forwardedHeaders(context.request));
}

/**
 * `/api/*`: o11y's own contract API, served by the Rust origin with the signed-in person's token.
 * A visitor's request goes without one, and the origin answers it as it answers any.
 */
export async function api(context: Context): Promise<Response> {
  const { request } = context;
  if (!["GET", "HEAD"].includes(request.method) && context.hasSessionCookie() && !context.sameOrigin())
    return new Response("Forbidden", { status: 403 });
  const headers = forwardedHeaders(request);
  headers.delete("authorization");
  try {
    const session = await currentSession(context);
    if (session) headers.set("authorization", `Bearer ${session.access}`);
  } catch (error) {
    if (error instanceof Unavailable) return serviceError("Unavailable");
    throw error;
  }
  return toOrigin(context, headers);
}
