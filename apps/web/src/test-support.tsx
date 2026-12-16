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
import { AppTheme } from "@spiraldb/appkit";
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

const created: BrowserRuntime[] = [];
export function resetRuntimeFixtures() {
  cleanup();
  created.splice(0).forEach((runtime) => runtime.auth.dispose());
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
export function fixture(
  initial: AuthState = { status: "signed-out" },
  fetcher: typeof fetch = platformResponse,
  environment: WebEnvironment = {},
) {
  const request = vi.fn(fetcher);
  const config = configuration(
    {
      VITE_SPIRAL_CLIENT_ID: "client_ui",
      VITE_O11Y_ORIGIN: "https://ingest.example",
      ...environment,
    },
    window.location.origin,
  )!;
  const runtime = createRuntime(config, async (input, init) => {
    if (new URL(String(input)).pathname === "/api/browser/session") {
      if (initial.status !== "signed-in")
        return new Response(null, { status: 401 });
      const expiry = String(Math.floor(initial.expiresAt / 1000));
      return Response.json(
        {
          userId: initial.userId,
          organizationId: initial.organizationId,
          expiresAt: expiry,
        },
        {
          headers: {
            "x-o11y-server-time": String(Math.floor(Date.now() / 1000)),
            "x-o11y-session": "test-binding",
            "x-o11y-access-expiry": expiry,
            "x-o11y-session-expiry": expiry,
          },
        },
      );
    }
    return request(input, init);
  });
  runtime.queries = routeQueries(runtime.auth.sessionFetch, window.location.origin);
  runtime.projectQueries = routeQueries(
    runtime.auth.sessionFetch,
    window.location.origin,
    // A Project sink's key is its Project ID and tag, split at the last slash.
    (key) => {
      const slash = key.lastIndexOf("/");
      return `/api/projects/${encodeURIComponent(key.slice(0, slash))}/sinks/${encodeURIComponent(key.slice(slash + 1))}`;
    },
  );
  created.push(runtime);
  let state = initial;
  const listeners = new Set<() => void>();
  const restoring: AuthState = { status: "restoring" };
  let ready = false;
  void runtime.auth.restoreSession().then(() => {
    ready = true;
    listeners.forEach((listener) => listener());
  });
  vi.spyOn(runtime.auth, "getState").mockImplementation(() =>
    !ready && state.status === "signed-in" ? restoring : state,
  );
  vi.spyOn(runtime.auth, "subscribe").mockImplementation((listener) => {
    listeners.add(listener);
    return () => listeners.delete(listener);
  });
  const emit = (next: AuthState) => {
    state = next;
    listeners.forEach((listener) => listener());
  };
  const signIn = vi.spyOn(runtime.auth, "signIn").mockResolvedValue();
  const signOut = vi
    .spyOn(runtime.auth, "signOut")
    .mockImplementation(async () => {
      emit({ status: "signed-out" });
    });
  return { runtime, request, emit, signIn, signOut };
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
    <AppTheme appearance="dark">
      <BrowserRouter>
        <App runtime={runtime} />
      </BrowserRouter>
    </AppTheme>,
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
