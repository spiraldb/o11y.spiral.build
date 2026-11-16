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
  private accessDeadline = 0;
  private serverTimeOffset = 0;
  private restoration?: Promise<void>;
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
      redirectUri: `${origin}/oauth/callback`,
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
    const restoring =
      url.pathname === sessionPath && (method === "GET" || method === "POST");
    if (
      !restoring &&
      !(url.pathname === sessionPath && method === "DELETE") &&
      this.marker &&
      this.accessDeadline <= performance.now()
    ) {
      const previous = this.marker;
      await this.restoreSession();
      if (this.marker !== previous)
        throw new AuthError(
          "signed_out",
          "The session has changed. Start again.",
        );
    }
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
      const serverTime = Number(response.headers.get("x-o11y-server-time")) * 1000;
      const accessExpiry = Number(response.headers.get("x-o11y-access-expiry")) * 1000;
      this.cookieExpiry =
        Number(response.headers.get("x-o11y-session-expiry")) * 1000;
      if (
        !Number.isSafeInteger(this.cookieExpiry) ||
        this.cookieExpiry <= 0 ||
        !Number.isSafeInteger(accessExpiry) ||
        accessExpiry <= 0 ||
        !Number.isSafeInteger(serverTime) ||
        serverTime <= 0
      )
        throw new Error("Invalid session expiry.");
      const marker = response.headers.get(markerHeader);
      if (!marker)
        throw new Error(
          "The session response is missing its identity binding.",
        );
      this.marker = marker;
      // Map the server's timestamps onto the browser's monotonic clock.
      this.serverTimeOffset = performance.now() - serverTime;
      this.accessDeadline = accessExpiry + this.serverTimeOffset;
    } else if (!restoring && response.status === 401) {
      void this.restoreSession();
    }
    return response;
  };

  readonly restoreSession = (): Promise<void> => {
    if (this.ending || this.closed) return Promise.resolve();
    if (!this.restoration) {
      this.restoration = this.readSession().finally(() => {
        this.restoration = undefined;
      });
    }
    return this.restoration;
  };

  private async readSession() {
    const stamp = ++this.epoch;
    try {
      // Each tab reads the current cookie jar after acquiring the origin-wide lock.
      // Only this POST rotates credentials. Resource requests never spend refresh grants.
      const session = navigator.locks
        ? await navigator.locks.request("o11y-session-rotation", () =>
            this.api.restoreBrowserSession(),
          )
        : await this.api.getBrowserSession();
      if (stamp !== this.epoch || this.closed) return;
      const credentialExpiry = Number(session.expiresAt) * 1000;
      if (!Number.isSafeInteger(credentialExpiry) || credentialExpiry <= 0)
        throw new Error("Invalid credential expiry.");
      const sessionDeadline = this.cookieExpiry + this.serverTimeOffset;
      this.accessDeadline = Math.min(
        this.accessDeadline,
        credentialExpiry + this.serverTimeOffset,
        sessionDeadline,
      );
      const now = performance.now();
      if (sessionDeadline <= now) {
        this.signedOut();
        return;
      }
      clearTimeout(this.timer);
      this.timer = setTimeout(
        () => void this.restoreSession(),
        Math.max(0, this.accessDeadline - now) + 1000,
      );
      this.update({
        status: "signed-in",
        userId: session.userId,
        organizationId: session.organizationId,
        expiresAt: Math.round(Date.now() + (sessionDeadline - now)),
      });
    } catch (error) {
      if (stamp !== this.epoch || this.closed) return;
      this.signedOut();
      const unauthorized =
        error &&
        typeof error === "object" &&
        "status" in error &&
        error.status === 401;
      if (!unauthorized) {
        this.update({
          status: "error",
          error: new AuthError(
            "network",
            "Could not check your browser session.",
          ),
        });
      }
    }
  }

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
      if (navigator.locks) {
        await navigator.locks.request("o11y-session-rotation", () =>
          this.api.endBrowserSession(),
        );
      } else {
        await this.api.endBrowserSession();
      }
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
