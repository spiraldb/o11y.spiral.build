import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { BrowserRouter } from "react-router";
import { type AuthState } from "@spiraldb/sdk";
import { vi } from "vitest";
import {
  decodeErrorEnvelope,
  decodeO11yError,
  HttpError,
  type Objects,
} from "@o11y/api";

import { App } from "./App.tsx";
import type { SignalQueries } from "./browser-query/index.ts";
import {
  configuration,
  createRuntime,
  type BrowserRuntime,
  type WebEnvironment,
} from "./auth.ts";

export function resetRuntimeFixtures() {
  cleanup();
  sessionStorage.clear();
  window.history.replaceState(null, "", "/");
  vi.restoreAllMocks();
}
export const signedIn: AuthState = {
  status: "signed-in",
  userId: "user_one",
  organizationId: "org_one",
  expiresAt: Date.now() + 300_000,
};
export const installation = {
  configurationUrl:
    "https://app.spiraldb.com/organizations/org_one/applications?install=client_ui",
  installation: {
    id: "inst_one",
    applicationId: "client_ui",
    organizationId: "org_one",
    status: "active",
    approvedScopes: ["projects:read"],
    requestedScopes: ["projects:read"],
    apiUrl: "https://api.spiraldb.dev",
    approvedAllProjects: true,
  },
};
export const sink: Objects.O11ySink = {
  id: "00000000-0000-4000-8000-000000000001",
  name: "Production",
  revision: "1",
  lifecycle: "active",
  logsTableId: "00000000-0000-4000-8000-000000000002",
  logsBinding: { projectId: "project_one", branch: "main", path: "logs" },
  allowedProducerIds: ["work_producer"],
};
export function row(body: string, rowId = "0"): Objects.O11yLogRow {
  return {
    rowId,
    bodyText: body,
    sinkRevision: "1",
    resourceValues: {},
    attributeValues: [],
    serviceName: "checkout",
    severityNumber: 17,
    severityText: "ERROR",
    eventName: "",
    flags: 1,
    timeUnixNano: "1700000000000000001",
    observedTimeUnixNano: "1700000000000000009",
    ingestedAtUnixNano: "1700000000000000010",
    traceId: "0123456789abcdef",
    spanId: "12345678",
  };
}
export function logResponse(
  rows: Objects.O11yLogRow[] = [],
  truncation?: Objects.O11yLogTruncation,
): Objects.O11ySearchLogsResponse {
  return {
    tableId: sink.logsTableId,
    versionId: "00000000-0000-4000-8000-000000000003",
    commitId: "00000000-0000-4000-8000-000000000004",
    order: "newest_first",
    rows,
    sinkRevision: "1",
    resourceColumns: [],
    truncation,
  };
}
export function summaryResponse(
  matched = 0,
): Objects.O11ySummarizeLogsResponse {
  const none = {
    unspecified: "0",
    trace: "0",
    debug: "0",
    info: "0",
    warn: "0",
    error: "0",
    fatal: "0",
  };
  return {
    sinkRevision: "1",
    tableId: sink.logsTableId,
    versionId: "00000000-0000-4000-8000-000000000003",
    bucketWidthNanos: "60000000000",
    buckets: [],
    severities: { ...none, error: String(matched) },
    services: { values: [], otherCount: "0", complete: true },
    resourceFacets: [],
    matchedRows: String(matched),
  };
}
export async function platformResponse(
  input: RequestInfo | URL,
): Promise<Response> {
  if (String(input).endsWith("/logs/summary"))
    return Response.json(summaryResponse());
  if (String(input).endsWith("/userinfo"))
    return Response.json({ sub: "user_one", name: "Alex" });
  if (new URL(String(input)).pathname === "/api/apps/user/installation")
    return Response.json(installation);
  if (new URL(String(input)).pathname === "/api/organizations/org_one")
    return Response.json({ id: "org_one", name: "Analytical Engines" });
  if (String(input).includes("/projects/list"))
    return Response.json({
      projects: [
        {
          id: "project_one",
          organizationId: "org_one",
          description: "Production",
        },
      ],
    });
  if (String(input).includes("/api/sinks/list"))
    return Response.json({ sinks: [] });
  if (String(input).includes("/api/project-sinks/list"))
    return Response.json({ sinks: [] });
  if (/^\/api\/sinks\/[^/]+\/ingest$/.test(new URL(String(input)).pathname))
    return Response.json({ folds: [] });
  return Response.json({ status: "alive", version: "test" });
}
/**
 * The server's `/session` answer for a fixture's auth state: appkit's `SessionResponse`, with the
 * installation `request` reports, or 503 when that read fails, as the server's does.
 */
async function sessionResponse(state: AuthState, request: typeof fetch, origin: string): Promise<Response> {
  if (state.status !== "signed-in") return Response.json({ status: "anonymous", projects: [] });
  const found = await request(`${origin}/api/apps/user/installation`);
  if (found.status >= 500 || found.status === 429)
    return Response.json(
      { errorCode: 503, errorName: "O11Y:Unavailable", errorInstanceId: "fixture" },
      { status: 503 },
    );
  const body = found.ok
    ? ((await found.json()) as typeof installation | { installation?: null; configurationUrl?: string })
    : undefined;
  const summary = body?.installation;
  return Response.json({
    status: "signed-in",
    user: { id: state.userId, name: "Alex" },
    organization: { id: state.organizationId, name: "Analytical Engines" },
    installation:
      summary?.status === "active"
        ? { status: "active" }
        : {
            status: summary?.status === "requested" || summary?.status === "suspended" ? summary.status : "none",
            configurationUrl: body?.configurationUrl ?? undefined,
          },
    projects: [],
  });
}

/**
 * A runtime whose requests `fetcher` answers, behind a stand-in for the app's server: `/session`
 * reports `initial` (and whatever `emit` sets later), `/spiral/*` reaches `fetcher` at Spiral's own
 * paths, the page's other requests reach it as they are (all recorded as `server`), and `SpiralApp`'s sign-in and sign-out form posts are recorded as
 * `signIn` and `signOut`.
 */
export function fixture(
  initial: AuthState = { status: "signed-out" },
  fetcher: typeof fetch = platformResponse,
  environment: WebEnvironment = {},
) {
  const request = vi.fn(fetcher);
  const origin = window.location.origin;
  const config = configuration(
    {
      VITE_SPIRAL_CLIENT_ID: "client_ui",
      VITE_O11Y_ORIGIN: "https://ingest.example",
      ...environment,
    },
    origin,
  )!;
  let state = initial;
  // The server relays `/spiral/<path>` to Spiral's `<path>`; tests describe Spiral's paths.
  const server = vi.fn<typeof fetch>(async (input, init) => {
    const url = new URL(input instanceof Request ? input.url : String(input), origin);
    if (url.origin === origin && url.pathname.startsWith("/spiral/")) {
      url.pathname = url.pathname.slice("/spiral".length);
      return request(input instanceof Request ? new Request(url, input) : url.href, init);
    }
    return request(input, init);
  });
  // `SpiralApp` reads the session with the global fetch, as the page's same-origin request.
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const url = new URL(input instanceof Request ? input.url : String(input), origin);
    if (url.origin === origin && url.pathname === "/session")
      return sessionResponse(state, request, origin);
    return server(input, init);
  });
  const runtime = createRuntime(config, server);
  runtime.queries = routeQueries(server, origin);
  runtime.projectQueries = routeQueries(
    server,
    origin,
    // A Project sink's key is its Project ID and tag, split at the last slash.
    (key) => {
      const slash = key.lastIndexOf("/");
      return `/api/projects/${encodeURIComponent(key.slice(0, slash))}/sinks/${encodeURIComponent(key.slice(slash + 1))}`;
    },
  );
  /** Changes who the server says is signed in, and has `SpiralApp` read it again, as on focus. */
  const emit = (next: AuthState) => {
    state = next;
    window.dispatchEvent(new Event("focus"));
  };
  const signIn = vi.fn<(options: { returnTo?: string; prompt?: string }) => void>();
  const signOut = vi.fn<() => void>();
  vi.spyOn(HTMLFormElement.prototype, "submit").mockImplementation(function (this: HTMLFormElement) {
    const fields = Object.fromEntries(new FormData(this)) as Record<string, string>;
    const action = new URL(this.action, origin).pathname;
    if (action === "/oauth/cookie/login") signIn(fields);
    if (action === "/oauth/cookie/logout") {
      signOut();
      emit({ status: "signed-out" });
    }
  });
  return { runtime, request, server, emit, signIn, signOut };
}
/**
 * Browser queries answered by `fetcher` at the routes the o11y service once served them on, so
 * view tests describe responses as plain JSON. Browser-query tests cover the reads themselves.
 */
export function routeQueries(
  fetcher: typeof fetch,
  origin: string,
  sinkRoot = (sinkId: string) => `/api/sinks/${encodeURIComponent(sinkId)}`,
): SignalQueries {
  const post =
    (route: string) =>
    async (sinkId: string, request: unknown, options: { signal?: AbortSignal } = {}) => {
      const response = await fetcher(`${origin}${sinkRoot(sinkId)}/${route}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(request),
        signal: options.signal,
      });
      const text = await response.text();
      if (response.ok) return JSON.parse(text);
      let envelope;
      try {
        envelope = decodeErrorEnvelope(JSON.parse(text));
      } catch {
        envelope = undefined;
      }
      throw envelope
        ? decodeO11yError(response.status, envelope)
        : new HttpError(response.status, text);
    };
  return {
    searchLogs: post("logs/search"),
    summarizeLogs: post("logs/summary"),
    getLogOtlp: post("logs/otlp"),
    lookupTrace: post("traces/lookup"),
    searchTraces: post("traces/search"),
    searchMetricPoints: post("metrics/points/search"),
    discoverMetricNames: post("metrics/names/search"),
    searchMetricSeries: post("metrics/series/search"),
    queryMetricTimeseries: post("metrics/timeseries"),
  } as SignalQueries;
}
export function show(runtime?: BrowserRuntime) {
  return render(
    <BrowserRouter>
      <App runtime={runtime} />
    </BrowserRouter>,
  );
}
export function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

/** Navigate through the same accessible controls used by the workspace. */
export async function openSinkView(
  view: "Logs" | "Traces" | "Metrics" | "Manage",
) {
  const link = await screen.findByRole("link", {
    name: view === "Manage" ? "Settings" : view,
  });
  if (link.getAttribute("aria-current") !== "page") fireEvent.click(link);
}

/** Open Metrics in one of its secondary views; the Explorer is the default. */
/** Open a sub-page of the selected sink's Settings by its section link. */
export async function openSettingsSection(
  label: "General" | "Collector" | "Resource columns" | "Alerts",
) {
  await openSinkView("Manage");
  const nav = await screen.findByRole("navigation", {
    name: "Settings sections",
  });
  const link = within(nav).getByRole("link", { name: label });
  if (link.getAttribute("aria-current") !== "page") fireEvent.click(link);
}

/** Open the account menu at the end of the top bar. */
/** Presses an element the way a mouse does: UI SDK menus open on the pointer sequence, not on a key event alone. */
export async function press(element: Element) {
  const init = {
    bubbles: true,
    cancelable: true,
    button: 0,
    buttons: 1,
    pointerType: "mouse",
    pointerId: 1,
    isPrimary: true,
  };
  await act(async () => {
    element.dispatchEvent(new PointerEvent("pointerdown", init));
    element.dispatchEvent(new MouseEvent("mousedown", init));
    element.dispatchEvent(
      new PointerEvent("pointerup", { ...init, buttons: 0 }),
    );
    element.dispatchEvent(new MouseEvent("mouseup", { ...init, buttons: 0 }));
    element.dispatchEvent(new MouseEvent("click", { ...init, buttons: 0 }));
  });
}

/** Open the account menu in the top bar. */
export async function openAccountMenu() {
  const trigger = await screen.findByRole("button", {
    name: /^Account menu for /,
  });
  await press(trigger);
  return screen.findByRole("menu");
}

/** Open the sink menu in the top bar. */
export async function openSinkMenu() {
  const trigger = await screen.findByRole("button", { name: /^Sink: / });
  await press(trigger);
  return screen.findByRole("menu");
}

export async function selectSink(id: string) {
  const menu = await openSinkMenu();
  const item = await waitFor(() => {
    const found = menu.querySelector<HTMLElement>(`[data-sink-id="${id}"]`);
    if (!found) throw new Error(`Sink ${id} is not in the sink menu.`);
    return found;
  });
  fireEvent.click(item);
}
