import * as oidc from "openid-client";

import { SCOPES, type DemoProject, type Settings } from "./config.ts";
import { CookieJar, now } from "./cookies.ts";
import { Rejected, Unavailable, classify, configuration, resources, verifyAccess } from "./oauth.ts";

/** The sealed session: both tokens, when it ends, and who it is for. */
export const SESSION_COOKIE = "__Host-o11y-session";
/** A sign-in in progress: its state, PKCE verifier and where to return. */
const LOGIN_COOKIE = "__Host-o11y-login";
/** A session lasts a week from sign-in, however often its tokens refresh. */
const WEEK = 7 * 24 * 60 * 60;
/** Tokens refresh when they have less than this left, so a request never carries one about to expire. */
const REFRESH_MARGIN = 60;

export interface Session {
  access: string;
  /** When `access` expires, in seconds since the epoch. */
  accessExpiresAt: number;
  refresh?: string;
  /** When the session ends, in seconds since the epoch. */
  expiresAt: number;
  user: { id: string; name?: string; email?: string; picture?: string };
  organization: { id: string; name?: string; avatarUrl?: string };
}

/** One request's view of the Worker: its settings, its cookies, and the cookies to set in reply. */
export class Context {
  /** `Set-Cookie` values the response carries, such as a refreshed session. */
  readonly cookies: string[] = [];

  private constructor(
    readonly settings: Settings,
    readonly jar: CookieJar,
    readonly request: Request,
  ) {}

  static async create(settings: Settings, request: Request): Promise<Context> {
    const binding = `o11y v1 ${settings.origin} ${settings.clientId} ${settings.issuer} ${settings.api}`;
    return new Context(settings, await CookieJar.create(settings.sessionKey, binding), request);
  }

  /** Adds the cookies this request set to `response`. */
  finish(response: Response): Response {
    if (!this.cookies.length) return response;
    const headers = new Headers(response.headers);
    for (const cookie of this.cookies) headers.append("set-cookie", cookie);
    return new Response(response.body, { status: response.status, statusText: response.statusText, headers });
  }

  /** Whether the request came from this app's own pages, for anything that changes state. */
  sameOrigin(): boolean {
    return this.request.headers.get("origin") === this.settings.origin;
  }

  /** Whether the request carries a session cookie at all, readable or not. */
  hasSessionCookie(): boolean {
    return CookieJar.has(this.request, SESSION_COOKIE);
  }

  endSession() {
    this.cookies.push(...this.jar.clear(this.request, SESSION_COOKIE));
  }

  async store(session: Session) {
    this.cookies.push(...(await this.jar.seal(SESSION_COOKIE, session, session.expiresAt, this.request)));
  }
}

/**
 * The request's session with an access token good for at least another minute, refreshing it if
 * it is due. Undefined when there is none or it has ended, which clears its cookie. A refresh that
 * cannot finish throws `Unavailable` and leaves the cookie, so the next request tries again: the
 * issuer's 60-second rotation grace lets concurrent refreshes of one session all succeed.
 */
export async function currentSession(context: Context): Promise<Session | undefined> {
  if (!context.hasSessionCookie()) return undefined;
  const session = await context.jar.open<Session>(context.request, SESSION_COOKIE);
  const time = now();
  if (!session || time >= session.expiresAt) {
    context.endSession();
    return undefined;
  }
  if (session.accessExpiresAt - time > REFRESH_MARGIN) return session;
  if (!session.refresh) {
    context.endSession();
    return undefined;
  }
  try {
    const config = await configuration(context.settings);
    const issued = await oidc.refreshTokenGrant(config, session.refresh, resources(context.settings));
    const identity = await verifyAccess(context.settings, config, issued.access_token, issued.expires_in);
    if (identity.userId !== session.user.id || identity.organizationId !== session.organization.id)
      throw new Rejected("The refreshed token is for someone else.");
    const renewed: Session = {
      ...session,
      access: issued.access_token,
      accessExpiresAt: Math.min(identity.expiresAt, session.expiresAt),
      // An omitted refresh token leaves the current one in use.
      refresh: issued.refresh_token || session.refresh,
    };
    await context.store(renewed);
    return renewed;
  } catch (error) {
    const sorted = classify(error);
    if (sorted instanceof Unavailable) throw sorted;
    context.endSession();
    return undefined;
  }
}

/** The return path a sign-in names, if it stays on this origin; otherwise the home page. */
export function returnPath(origin: string, requested: unknown): string {
  if (
    typeof requested !== "string" ||
    requested.length > 2048 ||
    !requested.startsWith("/") ||
    requested.startsWith("//") ||
    requested.includes("\\") ||
    /\p{Cc}/u.test(requested)
  )
    return "/";
  const url = new URL(requested, origin);
  if (url.origin !== origin || url.pathname.startsWith("/oauth/")) return "/";
  return url.pathname + url.search + url.hash;
}

interface PendingLogin {
  state: string;
  verifier: string;
  returnTo: string;
}

function callbackUrl(settings: Settings) {
  return `${settings.origin}/oauth/cookie/callback`;
}

/** `POST /oauth/cookie/login`: starts the authorization code flow and remembers how to finish it. */
export async function login(context: Context): Promise<Response> {
  if (!context.sameOrigin()) return new Response("Forbidden", { status: 403 });
  const form = await context.request.formData().catch(() => new FormData());
  const returnTo = returnPath(context.settings.origin, form.get("returnTo"));
  const prompt = form.get("prompt");
  let config;
  try {
    config = await configuration(context.settings);
  } catch {
    return page(503, "Spiral sign-in is unavailable. Try again in a moment.");
  }
  const pending: PendingLogin = { state: oidc.randomState(), verifier: oidc.randomPKCECodeVerifier(), returnTo };
  const parameters = new URLSearchParams({
    redirect_uri: callbackUrl(context.settings),
    scope: SCOPES,
    state: pending.state,
    code_challenge: await oidc.calculatePKCECodeChallenge(pending.verifier),
    code_challenge_method: "S256",
  });
  for (const [name, value] of resources(context.settings)) parameters.append(name, value);
  if (prompt === "select_account" || prompt === "consent") parameters.set("prompt", prompt);
  context.cookies.push(...(await context.jar.seal(LOGIN_COOKIE, pending, now() + 600, context.request)));
  return Response.redirect(oidc.buildAuthorizationUrl(config, parameters).href, 303);
}

/** `GET /oauth/cookie/callback`: exchanges the code, seals the session, returns to the page. */
export async function callback(context: Context): Promise<Response> {
  const pending = await context.jar.open<PendingLogin>(context.request, LOGIN_COOKIE);
  context.cookies.push(...context.jar.clear(context.request, LOGIN_COOKIE));
  if (!pending) return page(400, "This sign-in has expired. Start again from Observability.");
  const { settings } = context;
  const query = new URL(context.request.url).search;
  try {
    const config = await configuration(settings);
    const started = now();
    const issued = await oidc.authorizationCodeGrant(
      config,
      new URL(`${callbackUrl(settings)}${query}`),
      { pkceCodeVerifier: pending.verifier, expectedState: pending.state },
      resources(settings),
    );
    const identity = await verifyAccess(settings, config, issued.access_token, issued.expires_in);
    const [user, organization] = await Promise.all([
      oidc.fetchUserInfo(config, issued.access_token, identity.userId).catch(() => undefined),
      platformJson<{ name?: string | null; avatarUrl?: string | null }>(
        settings,
        issued.access_token,
        `/api/organizations/${encodeURIComponent(identity.organizationId)}`,
      ).catch(() => undefined),
    ]);
    const refresh = issued.refresh_token || undefined;
    const expiresAt = refresh ? started + WEEK : identity.expiresAt;
    await context.store({
      access: issued.access_token,
      accessExpiresAt: Math.min(identity.expiresAt, expiresAt),
      refresh,
      expiresAt,
      user: {
        id: identity.userId,
        name: text(user?.name),
        email: text(user?.email),
        picture: text(user?.picture),
      },
      organization: {
        id: identity.organizationId,
        name: organization?.name ?? undefined,
        avatarUrl: organization?.avatarUrl ?? undefined,
      },
    });
    return Response.redirect(`${settings.origin}${pending.returnTo}`, 303);
  } catch (error) {
    return classify(error) instanceof Unavailable
      ? page(503, "Spiral is unavailable, so sign-in could not finish. Try again in a moment.")
      : page(400, "Spiral sign-in could not be completed.");
  }
}

/** `POST /oauth/cookie/logout`: revokes the grant, clears the cookie and goes home. */
export async function logout(context: Context): Promise<Response> {
  if (!context.sameOrigin()) return new Response("Forbidden", { status: 403 });
  const session = await context.jar.open<Session>(context.request, SESSION_COOKIE);
  context.endSession();
  if (session) {
    try {
      const config = await configuration(context.settings);
      // Revoking the refresh token ends its grant and the access tokens issued from it.
      await oidc.tokenRevocation(
        config,
        session.refresh ?? session.access,
        { token_type_hint: session.refresh ? "refresh_token" : "access_token" },
      );
    } catch {
      // The cookie is gone either way; an unrevoked grant expires within the week.
    }
  }
  return Response.redirect(`${context.settings.origin}/`, 303);
}

/** appkit's `SessionResponse`, as `GET /session` answers it. */
type SessionResponse =
  | { status: "anonymous" | "expired"; projects: SessionProject[] }
  | {
      status: "signed-in";
      user: Session["user"];
      organization: Session["organization"];
      installation:
        | { status: "active" }
        | { status: "none" | "requested" | "suspended"; configurationUrl?: string };
      projects: SessionProject[];
    };
interface SessionProject {
  id: string;
  name?: string;
  isDemo: boolean;
}

function demoProjects(settings: Settings): SessionProject[] {
  return (settings.demo?.projects ?? []).map((project: DemoProject) => ({ ...project, isDemo: true }));
}

/**
 * `GET /session`: who is signed in, the app's installation in their Organization and the Projects
 * they can open. Always 200 with a `SessionResponse`, unless Spiral cannot be reached, which
 * answers 503 and leaves the cookie for the next try.
 */
export async function sessionRoute(context: Context): Promise<Response> {
  const { settings } = context;
  const demos = demoProjects(settings);
  const hadCookie = context.hasSessionCookie();
  let body: SessionResponse;
  try {
    const session = await currentSession(context);
    if (!session) {
      body = { status: hadCookie ? "expired" : "anonymous", projects: demos };
    } else {
      body = await signedIn(context, session, demos);
    }
  } catch (error) {
    if (error instanceof Rejected) {
      context.endSession();
      body = { status: "expired", projects: demos };
    } else {
      return serviceError("Unavailable");
    }
  }
  return json(body, 200);
}

async function signedIn(context: Context, session: Session, demos: SessionProject[]): Promise<SessionResponse> {
  const { settings } = context;
  const found = await platformJson<{
    configurationUrl?: string | null;
    installation?: { id: string; status: string; applicationId: string; organizationId: string } | null;
  }>(settings, session.access, "/api/apps/user/installation");
  const installation = found.installation;
  const configurationUrl = found.configurationUrl ?? undefined;
  const ours =
    installation &&
    installation.applicationId === settings.clientId &&
    installation.organizationId === session.organization.id;
  if (!ours || installation.status !== "active") {
    const status = ours && (installation.status === "requested" || installation.status === "suspended") ? installation.status : "none";
    return { status: "signed-in", user: session.user, organization: session.organization, installation: { status, configurationUrl }, projects: demos };
  }
  // The person's own Projects that the installation can reach; o11y lists them for the switcher.
  const page = await platformJson<{ projects: { id: string }[] }>(
    settings,
    session.access,
    `/api/apps/user/installations/${encodeURIComponent(installation.id)}/projects/list`,
    { pageSize: 100 },
  );
  const own = page.projects.map((project) => ({ id: project.id, isDemo: false }));
  const ownIds = new Set(own.map((project) => project.id));
  return {
    status: "signed-in",
    user: session.user,
    organization: session.organization,
    installation: { status: "active" },
    projects: [...own, ...demos.filter((project) => !ownIds.has(project.id))],
  };
}

/** A JSON read of the stack API with `token`. A refused token is `Rejected`; any other failure `Unavailable`. */
export async function platformJson<T>(settings: Settings, token: string, path: string, body?: unknown): Promise<T> {
  let response: Response;
  try {
    response = await fetch(`${settings.api}${path}`, {
      method: body === undefined ? "GET" : "POST",
      headers: {
        authorization: `Bearer ${token}`,
        accept: "application/json",
        ...(body === undefined ? {} : { "content-type": "application/json" }),
      },
      body: body === undefined ? undefined : JSON.stringify(body),
      redirect: "manual",
    });
  } catch (error) {
    throw new Unavailable("Spiral could not be reached.", { cause: error });
  }
  if (response.status === 401) throw new Rejected("Spiral refused the session's token.");
  if (!response.ok) throw new Unavailable(`Spiral answered ${response.status}.`);
  return (await response.json()) as T;
}

function text(value: unknown): string | undefined {
  return typeof value === "string" && value ? value : undefined;
}

const ERROR_CODES = {
  NotFound: [404, "NOT_FOUND"],
  Unauthenticated: [401, "UNAUTHENTICATED"],
  Unavailable: [503, "UNAVAILABLE"],
  InvalidArgument: [400, "INVALID_ARGUMENT"],
} as const;

/** One of o11y's contract errors, in the envelope the generated clients decode. */
export function serviceError(name: keyof typeof ERROR_CODES): Response {
  const [status, errorCode] = ERROR_CODES[name];
  return json({ errorCode, errorName: `O11Y:${name}`, errorInstanceId: crypto.randomUUID() }, status);
}

export function json(body: unknown, status: number): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json", "cache-control": "private, no-store" },
  });
}

function page(status: number, message: string): Response {
  const escaped = message.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
  return new Response(
    `<!doctype html><meta charset="utf-8"><title>Observability | Spiral</title><p>${escaped}</p><p><a href="/">Return to Observability</a></p>`,
    { status, headers: { "content-type": "text/html; charset=utf-8", "cache-control": "no-store" } },
  );
}
