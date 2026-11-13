import { O11yClient } from "@o11y/api";
import {
  AuthError,
  BrowserAuth,
  type AuthState,
  type SignInOptions,
  type UserInfo,
} from "@spiraldb/sdk";

const sessionPath = "/api/browser/session";
const markerHeader = "x-o11y-session";

/** Adapt the public Spiral provider to an HTTP-only session. Its SDK clients use the
 * same-origin fetch below. The browser never supplies a bearer credential. */
export class CookieAuth extends BrowserAuth {
  private current: AuthState = { status: "restoring" };
  private readonly subscribers = new Set<() => void>();
  private readonly api: O11yClient;
  private marker?: string;
  private cookieExpiry = 0;
  private ending = false;
  private epoch = 0;
  private timer?: ReturnType<typeof setTimeout>;
  private closed = false;
  private readonly channel: BroadcastChannel | undefined;
  private readonly pageOrigin: string;

  constructor(
    clientId: string,
    private readonly transport: typeof fetch,
    origin: string,
  ) {
    // The provider currently types its auth prop as the concrete SDK class. Disable
    // its persistence and redirect flow. All application auth operations are overridden.
    super({
      clientId,
      storage: "memory",
      redirectUri: `${origin}/oauth/cookie/callback`,
      scopes: ["openid"],
      resources: [],
      fetch: transport,
    });
    this.pageOrigin = origin;
    this.api = new O11yClient(origin, {
      fetch: this.sessionFetch,
      cache: "no-store",
    });
    this.channel =
      typeof BroadcastChannel === "undefined"
        ? undefined
        : new BroadcastChannel("o11y-cookie-session");
    this.channel?.addEventListener("message", this.restoreSession);
    window.addEventListener("focus", this.restoreSession);
  }

  override getState = () => this.current;
  override subscribe = (fn: () => void) => {
    this.subscribers.add(fn);
    return () => this.subscribers.delete(fn);
  };
  override getAccessToken = async () => undefined;
  override isRedirect() {
    return false;
  }
  override async handleRedirect(): Promise<{ returnTo: string }> {
    throw new Error("The server handles this OAuth callback.");
  }
  override async switchOrganization() {
    await this.signIn({ prompt: "consent", returnTo: "/" });
  }

  private update(state: AuthState) {
    if (this.closed) return;
    this.current = state;
    for (const notify of this.subscribers) notify();
  }

  private signedOut() {
    clearTimeout(this.timer);
    this.marker = undefined;
    this.update({ status: "signed-out" });
  }

  readonly sessionFetch: typeof fetch = async (input, init) => {
    const url = new URL(
      input instanceof Request ? input.url : String(input),
      this.pageOrigin,
    );
    if (url.origin !== this.pageOrigin)
      throw new Error("Session requests require the application origin.");
    const method =
      init?.method ?? (input instanceof Request ? input.method : "GET");
    const headers = new Headers(
      init?.headers ?? (input instanceof Request ? input.headers : undefined),
    );
    headers.delete("authorization");
    const restoring = url.pathname === sessionPath && method === "GET";
    const stamp = this.epoch;
    const sentMarker = this.marker;
    if (!restoring) {
      if (!this.marker)
        throw new AuthError("signed_out", "Sign in with Spiral to continue.");
      headers.set(markerHeader, this.marker);
    }
    const response = await this.transport(input, {
      ...init,
      method,
      headers,
      credentials: "same-origin",
      cache: "no-store",
      redirect: "error",
    });
    if (
      (restoring ? stamp !== this.epoch : sentMarker !== this.marker) ||
      this.closed
    )
      throw new DOMException("Session changed", "AbortError");
    if (restoring && response.ok) {
      this.cookieExpiry =
        Number(response.headers.get("x-o11y-session-expiry")) * 1000;
      if (!Number.isSafeInteger(this.cookieExpiry) || this.cookieExpiry <= 0)
        throw new Error("Invalid session expiry.");
      const marker = response.headers.get(markerHeader);
      if (!marker)
        throw new Error(
          "The session response is missing its identity binding.",
        );
      this.marker = marker;
    } else if (!restoring && response.status === 401) {
      this.signedOut();
      void this.restoreSession();
    }
    return response;
  };

  readonly restoreSession = async () => {
    if (this.ending || this.closed) return;
    const stamp = ++this.epoch;
    const expired =
      this.current.status === "signed-in" &&
      this.current.expiresAt <= Date.now();
    try {
      const session = await this.api.getBrowserSession();
      if (stamp !== this.epoch || this.closed) return;
      const expiresAt = Math.min(
        this.cookieExpiry,
        Number(session.expiresAt) * 1000,
      );
      if (!Number.isSafeInteger(expiresAt) || expiresAt <= Date.now()) {
        this.signedOut();
        return;
      }
      clearTimeout(this.timer);
      this.timer = setTimeout(
        () => void this.restoreSession(),
        Math.min(900_000, expiresAt - Date.now()),
      );
      this.update({
        status: "signed-in",
        userId: session.userId,
        organizationId: session.organizationId,
        expiresAt,
      });
    } catch (error) {
      if (stamp !== this.epoch || this.closed) return;
      this.signedOut();
      const unauthorized =
        error &&
        typeof error === "object" &&
        "status" in error &&
        error.status === 401;
      if (unauthorized && expired && document.visibilityState === "visible") {
        await this.signIn();
      } else if (!unauthorized) {
        this.update({
          status: "error",
          error: new AuthError(
            "network",
            "Could not check your browser session.",
          ),
        });
      }
    }
  };

  override async signIn(options: SignInOptions = {}) {
    const form = document.createElement("form");
    form.method = "post";
    form.action = "/oauth/cookie/login";
    for (const [name, value] of Object.entries({
      returnTo:
        options.returnTo ?? location.pathname + location.search + location.hash,
      prompt: options.prompt,
    })) {
      if (!value) continue;
      const field = document.createElement("input");
      field.type = "hidden";
      field.name = name;
      field.value = value;
      form.append(field);
    }
    document.body.append(form);
    form.submit();
    form.remove();
  }

  override async user(
    options: { signal?: AbortSignal } = {},
  ): Promise<UserInfo> {
    const response = await this.sessionFetch(
      `${this.pageOrigin}/oauth/cookie/userinfo`,
      options,
    );
    if (!response.ok)
      throw new AuthError(
        "invalid_response",
        "Could not read the signed-in user.",
      );
    const user = await response.json();
    if (typeof user?.sub !== "string")
      throw new AuthError(
        "invalid_response",
        "Invalid OpenID user information.",
      );
    return user;
  }

  override async signOut() {
    this.ending = true;
    ++this.epoch;
    try {
      await this.api.endBrowserSession();
      this.signedOut();
      this.channel?.postMessage("session-changed");
    } catch (error) {
      this.ending = false;
      await this.restoreSession();
      throw error;
    } finally {
      this.ending = false;
    }
  }

  override dispose() {
    this.closed = true;
    clearTimeout(this.timer);
    window.removeEventListener("focus", this.restoreSession);
    this.channel?.close();
    this.subscribers.clear();
    super.dispose();
  }
}
