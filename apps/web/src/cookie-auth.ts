import { HttpError, O11yClient, ServiceError, TransportError } from "@o11y/api";
import { withHttpPolicy } from "@spiraldb/sdk/http";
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
  private serverTime = 0;
  private observedWallTime = 0;
  private observedMonotonicTime = 0;
  private retryDelay = 0;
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
      // OAuth belongs to the same-origin host; the base class must not discover
      // an issuer or start a second browser authentication flow.
      authUrl: origin,
      storage: "memory",
      redirectUri: `${origin}/oauth/callback`,
      scopes: ["openid"],
      resources: [],
      fetch: transport,
    });
    this.pageOrigin = origin;
    this.api = new O11yClient(origin, {
      fetch: withHttpPolicy(this.sessionFetch, {
        retryOwner: { operation: "o11y-session-restore" },
      }),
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
    await this.signIn({ selectOrganization: true, returnTo: "/" });
  }

  private update(state: AuthState) {
    if (this.closed) return;
    this.current = state;
    for (const notify of this.subscribers) notify();
  }

  private signedOut() {
    clearTimeout(this.timer);
    this.retryDelay = 0;
    this.marker = undefined;
    this.update({ status: "signed-out" });
  }

  private serverNow() {
    // Wall time includes OS sleep. Monotonic time covers a wall clock set backwards.
    return (
      this.serverTime +
      Math.max(
        performance.now() - this.observedMonotonicTime,
        Date.now() - this.observedWallTime,
      )
    );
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
      this.accessDeadline <= this.serverNow()
    ) {
      const previous = this.marker;
      if (!this.retryDelay) await this.restoreSession();
      if (this.marker !== previous)
        throw new AuthError(
          "signed_out",
          "The session has changed. Start again.",
        );
      if (this.accessDeadline <= this.serverNow())
        throw new AuthError("network", "Could not renew your browser session.");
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
      const cookieExpiry =
        Number(response.headers.get("x-o11y-session-expiry")) * 1000;
      if (
        !Number.isSafeInteger(cookieExpiry) ||
        cookieExpiry <= 0 ||
        !Number.isSafeInteger(accessExpiry) ||
        accessExpiry <= 0 ||
        !Number.isSafeInteger(serverTime) ||
        serverTime <= 0
      )
        throw new AuthError("invalid_response", "Invalid session expiry.");
      const marker = response.headers.get(markerHeader);
      if (!marker)
        throw new AuthError(
          "invalid_response",
          "The session response is missing its identity binding.",
        );
      this.marker = marker;
      this.serverTime = serverTime;
      this.observedWallTime = Date.now();
      this.observedMonotonicTime = performance.now();
      this.accessDeadline = accessExpiry;
      this.cookieExpiry = cookieExpiry;
    } else if (!restoring && response.status === 401 && !this.retryDelay) {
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
      this.accessDeadline = Math.min(
        this.accessDeadline,
        credentialExpiry,
        this.cookieExpiry,
      );
      const now = this.serverNow();
      if (this.cookieExpiry <= now) {
        this.signedOut();
        return;
      }
      clearTimeout(this.timer);
      this.retryDelay = 0;
      this.timer = setTimeout(
        () => void this.restoreSession(),
        Math.max(0, this.accessDeadline - now) + 1000,
      );
      this.update({
        status: "signed-in",
        userId: session.userId,
        organizationId: session.organizationId,
        expiresAt: Math.round(Date.now() + (this.cookieExpiry - now)),
      });
    } catch (error) {
      if (stamp !== this.epoch || this.closed) return;
      const status =
        error instanceof HttpError || error instanceof ServiceError
          ? error.status
          : undefined;
      const remaining = this.marker
        ? this.cookieExpiry - this.serverNow()
        : Infinity;
      if (status === 401 || remaining <= 0) {
        this.signedOut();
        return;
      }
      const temporary =
        (error instanceof TransportError && !(error.cause instanceof AuthError)) ||
        status === 408 ||
        status === 429 ||
        (status !== undefined && status >= 500);
      if (temporary) {
        this.retryDelay = Math.min(this.retryDelay * 2 || 1000, 60_000);
        clearTimeout(this.timer);
        this.timer = setTimeout(this.restoreSession, Math.min(this.retryDelay, remaining));
      } else {
        this.signedOut();
      }
      if (this.current.status !== "signed-in") {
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
      // The backend passes one prompt on; choosing an Organization leads to consent anyway.
      prompt: options.selectOrganization ? "select_account" : options.prompt,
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
