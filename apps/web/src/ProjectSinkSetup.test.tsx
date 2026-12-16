// @vitest-environment jsdom
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

import { draftKey } from "./project-sink-setup.tsx";
import {
  fixture,
  logResponse,
  platformResponse,
  row,
  resetRuntimeFixtures,
  show,
  signedIn,
} from "./test-support.tsx";

afterEach(() => {
  vi.useRealTimers();
  resetRuntimeFixtures();
});

const environment = { VITE_O11Y_ORIGIN: "https://o11y.example" };
const storageKey = draftKey("user_one", "org_one", "inst_one");
const setupRequest = "00000000-0000-4000-8000-0000000000a2";
const attempt = "00000000-0000-4000-8000-0000000000a3";
const project = "observability-12";
const tag = "k3x9";
const studioUrl = "https://studio.example/actions/request";
const suggested = {
  suggestedTrust: {
    issuer: "https://accounts.google.com",
    conditions: [{ key: "sub", value: "1234" }],
  },
  note: "The Collector runs on Google Cloud as service account 1234.",
};
const producer = {
  projectId: "observability-12",
  tag,
  name: "brisk-heron",
  workloadId: "work_collector",
  trust: {
    issuer: "https://container.googleapis.com/v1/projects/p/locations/l/clusters/c",
    conditions: [{ key: "sub", value: "system:serviceaccount:otel:collector" }],
  },
};

function path(input: RequestInfo | URL) {
  return new URL(String(input)).pathname;
}

it("proposes one request for the Project, its Tables and a producer suggested from the answer", async () => {
  const f = fixture(
    signedIn,
    async (input, init) => {
      if (path(input).startsWith("/api/project-sink-setups/") && init?.method === "POST")
        return Response.json({ requestId: setupRequest, studioUrl });
      if (path(input) === "/api/project-sinks/list") return Response.json({ sinks: [] });
      return platformResponse(input);
    },
    environment,
  );
  window.history.replaceState(null, "", "/setup");
  show(f.runtime);
  await screen.findByText("Where does your Collector run?");
  const assign = vi.fn();
  vi.spyOn(window, "location", "get").mockReturnValue({ ...window.location, assign });
  fireEvent.change(screen.getByLabelText("Service account unique ID"), {
    target: { value: "1234" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Set up in Spiral" }));
  await waitFor(() => expect(assign).toHaveBeenCalledWith(studioUrl));
  // The Project is chosen in the same approval and o11y names the sink, so the request names neither.
  const calls = f.request.mock.calls.filter(([input]) => path(input).startsWith("/api/project-sink-setups/"));
  expect(calls).toHaveLength(1);
  const request = { ...suggested, sink: null };
  expect(JSON.parse(String(calls[0]![1]?.body))).toEqual(request);
  const draft = JSON.parse(sessionStorage.getItem(storageKey)!);
  expect(draft).toMatchObject({ requestId: setupRequest, request });
  expect(path(calls[0]![0])).toBe(`/api/project-sink-setups/${draft.attempt}`);
  // The old intake's sink store is never written.
  expect(f.request.mock.calls.some(([input, init]) =>
    path(input).startsWith("/api/sinks/") && init?.method === "PUT")).toBe(false);
});

const LOGS_TABLE = "00000000-0000-4000-8000-0000000000b1";
const projectSink = {
  projectId: project,
  tag,
  name: "brisk-heron",
  logsTableId: LOGS_TABLE,
  tracesTableId: "00000000-0000-4000-8000-0000000000b2",
  metricsTableId: "00000000-0000-4000-8000-0000000000b3",
  logResourceColumns: [],
};

/** A Project sink's reads, at the routes the test queries answer them on. */
function projectReads(input: RequestInfo | URL, logsArrived: () => boolean) {
  const root = `/api/projects/${project}/sinks/${tag}`;
  if (path(input) === root) return Response.json(projectSink);
  if (path(input) === `${root}/logs/search`)
    return Response.json(logResponse(logsArrived() ? [row("arrived")] : []));
  if (path(input) === `${root}/traces/search`)
    return Response.json({
      order: "stored",
      spans: [],
      tableId: projectSink.tracesTableId,
      versionId: "00000000-0000-4000-8000-0000000000c1",
    });
  if (path(input) === `${root}/metrics/names/search`)
    return Response.json({
      names: [],
      tableId: projectSink.metricsTableId,
      versionId: "00000000-0000-4000-8000-0000000000c2",
    });
}

it("replays the tab's own request after approval and shows a keyless configuration", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  sessionStorage.setItem(
    storageKey,
    JSON.stringify({ attempt, requestId: setupRequest, request: { ...suggested, sink: null } }),
  );
  window.history.replaceState(null, "", `/setup?state=${attempt}&request_id=${setupRequest}`);
  let logsArrived = false;
  const f = fixture(
    signedIn,
    async (input) => {
      if (path(input) === `/api/project-sink-setups/${attempt}`)
        return Response.json({
          requestId: setupRequest,
          outcome: { type: "completed", completed: producer },
        });
      if (path(input) === "/api/project-sinks/list") return Response.json({ sinks: [] });
      return projectReads(input, () => logsArrived) ?? platformResponse(input);
    },
    environment,
  );
  show(f.runtime);
  await screen.findByText("Configure your Collector");
  const config = document.querySelector(".collector-config")!.textContent!;
  expect(config).toContain("bearertokenauth");
  expect(config).toContain(
    '"https://o11y.example/projects/observability-12/sinks/k3x9/workloads/work_collector"',
  );
  expect(config).not.toMatch(/\.pem|client_secret|key_id/i);
  fireEvent.click(screen.getByRole("radio", { name: "Pod spec" }));
  expect(document.querySelector(".collector-config")!.textContent).toContain(
    "serviceAccountName: collector",
  );
  const setup = f.request.mock.calls.find(([input]) => path(input).startsWith("/api/project-sink-setups/"))!;
  expect(JSON.parse(String(setup[1]?.body))).toEqual({ ...suggested, sink: null });

  // Every signal is checked with one-row reads of the Project sink's own Tables.
  const reads = (suffix: string) =>
    f.request.mock.calls.filter(([input]) => path(input) === `/api/projects/${project}/sinks/${tag}/${suffix}`);
  await waitFor(() => expect(reads("metrics/names/search")).toHaveLength(1));
  expect(JSON.parse(String(reads("logs/search")[0]![1]?.body)).limit).toBe(1);
  expect(reads("traces/search")).toHaveLength(1);
  expect(await screen.findAllByText(/Waiting for the first record/)).toHaveLength(3);
  logsArrived = true;
  await act(async () => {
    await vi.advanceTimersByTimeAsync(5_000);
  });
  const open = await screen.findByRole("link", { name: "Open in Logs" });
  expect(open.getAttribute("href")).toBe(`/project-sinks/${project}/${tag}/logs`);
  const settled = reads("logs/search").length;
  await act(async () => {
    await vi.advanceTimersByTimeAsync(15_000);
  });
  expect(reads("logs/search")).toHaveLength(settled);
  expect(reads("traces/search").length).toBeGreaterThan(2);
});

it("ignores a return that does not match this tab's request", async () => {
  sessionStorage.setItem(
    storageKey,
    JSON.stringify({ attempt, requestId: setupRequest, request: { ...suggested, sink: null } }),
  );
  window.history.replaceState(null, "", `/setup?state=forged&request_id=${setupRequest}`);
  const f = fixture(signedIn, async (input) => {
    if (path(input) === "/api/project-sinks/list") return Response.json({ sinks: [] });
    return platformResponse(input);
  }, environment);
  show(f.runtime);
  await screen.findByText(/doesn’t match a request in this tab/);
  expect(screen.getByText("Where does your Collector run?")).toBeTruthy();
  expect(f.request.mock.calls.some(([input]) => path(input).includes("sink-setups"))).toBe(false);
});

function resumeEnded(outcome: unknown) {
  sessionStorage.setItem(
    storageKey,
    JSON.stringify({ attempt, requestId: setupRequest, request: { sink: null } }),
  );
  window.history.replaceState(null, "", `/setup?state=${attempt}&request_id=${setupRequest}`);
  const f = fixture(signedIn, async (input) => {
    if (path(input).startsWith("/api/project-sink-setups/"))
      return Response.json({ requestId: setupRequest, outcome });
    if (path(input) === "/api/project-sinks/list") return Response.json({ sinks: [] });
    return platformResponse(input);
  }, environment);
  show(f.runtime);
}

it("reports a declined approval and offers a fresh attempt", async () => {
  resumeEnded({ type: "rejected", rejected: {} });
  await screen.findByText(/declined in Spiral, or it expired/);
  expect(screen.getByRole("button", { name: "Set up in Spiral" })).toBeTruthy();
});

it("names each failed step and why", async () => {
  resumeEnded({
    type: "failed",
    failed: {
      steps: [
        { step: "table", signal: "traces", failure: "table_schema_conflict" },
        { step: "table", signal: "logs", failure: "table_initialization_expired" },
        { step: "producer" },
      ],
    },
  });
  const traces = await screen.findByText("The traces Table");
  expect(traces.parentElement?.textContent).toMatch(/whose columns differ from the ones o11y writes/);
  expect(screen.getByText("The logs Table").parentElement?.textContent).toMatch(
    /needs a Worker to initialize Tables/,
  );
  expect(screen.getByText("The Collector’s Workload").parentElement?.textContent).toMatch(
    /request in Spiral shows why/,
  );
  expect(screen.getByRole("button", { name: "Set up in Spiral" })).toBeTruthy();
});

it("sends an ending it does not recognize to the request in Spiral", async () => {
  resumeEnded({ type: "withdrawn", withdrawn: {} });
  await screen.findByText(/Check the request in Spiral/);
});

it("pages past Projects without sinks, then opens the first sink's logs", async () => {
  const f = fixture(signedIn, async (input, init) => {
    if (path(input) === "/api/project-sinks/list")
      return JSON.parse(String(init?.body)).pageToken === "next"
        ? Response.json({ sinks: [projectSink] })
        : Response.json({ sinks: [], nextPageToken: "next" });
    return projectReads(input, () => true) ?? platformResponse(input);
  }, environment);
  show(f.runtime);
  await waitFor(() => expect(window.location.pathname).toBe(`/project-sinks/${project}/${tag}/logs`));
  // The Logs view reads the Project sink's own Table.
  await screen.findByText("arrived");
  expect(
    f.request.mock.calls.some(([input]) => path(input) === `/api/projects/${project}/sinks/${tag}/logs/search`),
  ).toBe(true);
  // Nothing addresses it as one of the app's own sinks.
  expect(f.request.mock.calls.some(([input]) => path(input).startsWith(`/api/sinks/${project}`))).toBe(false);
});

it("draws a Project sink's metrics from its own timeseries route", async () => {
  vi.stubGlobal("matchMedia", () => ({
    matches: false,
    addEventListener() {},
    removeEventListener() {},
  }));
  const metric = "http.server.request.duration";
  window.history.replaceState(
    null,
    "",
    `/project-sinks/${project}/${tag}/metrics?metric=${metric}&from=1700000000000&to=1700000240000`,
  );
  const root = `/api/projects/${project}/sinks/${tag}`;
  const version = "00000000-0000-4000-8000-0000000000c2";
  const definition = { metricName: metric, unit: "ms", family: "gauge", aggregationTemporality: 0 };
  const f = fixture(signedIn, async (input) => {
    if (path(input) === "/api/project-sinks/list") return Response.json({ sinks: [projectSink] });
    if (path(input) === `${root}/metrics/series/search`)
      return Response.json({
        tableId: projectSink.metricsTableId,
        versionId: version,
        definitions: [definition],
        totalSeries: 1,
        matchedSeries: 1,
        tags: [],
      });
    if (path(input) === `${root}/metrics/timeseries`)
      return Response.json({
        tableId: projectSink.metricsTableId,
        versionId: version,
        startTimeUnixNano: "1700000000000000000",
        intervalNanos: "60000000000",
        bucketCount: 4,
        definition,
        timeAggregation: "avg",
        spaceAggregation: "avg",
        matchedSeries: 1,
        series: [{ group: [], seriesCount: 1, points: [{ bucket: 0, value: 250 }] }],
      });
    if (path(input) === `${root}/metrics/names/search`)
      return Response.json({ tableId: projectSink.metricsTableId, versionId: version, names: [metric] });
    return projectReads(input, () => false) ?? platformResponse(input);
  }, environment);
  show(f.runtime);
  await waitFor(() =>
    expect(f.request.mock.calls.some(([input]) => path(input) === `${root}/metrics/timeseries`)).toBe(true),
  );
  expect(f.request.mock.calls.some(([input]) => path(input).startsWith(`/api/sinks/${project}`))).toBe(false);
  vi.unstubAllGlobals();
});

it("opens a Project sink's traces", async () => {
  window.history.replaceState(null, "", `/project-sinks/${project}/${tag}/traces`);
  const f = fixture(signedIn, async (input) => {
    if (path(input) === "/api/project-sinks/list") return Response.json({ sinks: [projectSink] });
    return projectReads(input, () => false) ?? platformResponse(input);
  }, environment);
  show(f.runtime);
  fireEvent.click(await screen.findByRole("button", { name: "Search spans" }));
  await waitFor(() =>
    expect(
      f.request.mock.calls.some(([input]) => path(input) === `/api/projects/${project}/sinks/${tag}/traces/search`),
    ).toBe(true),
  );
  expect(f.request.mock.calls.some(([input]) => path(input).startsWith(`/api/sinks/${project}`))).toBe(false);
});

it("manages a Project sink: its Tables, arriving data and Collector setup", async () => {
  window.history.replaceState(null, "", `/project-sinks/${project}/${tag}/manage`);
  const f = fixture(signedIn, async (input) => {
    if (path(input) === "/api/project-sinks/list") return Response.json({ sinks: [projectSink] });
    if (path(input).startsWith("/api/project-sink-setups/"))
      return Response.json({ requestId: setupRequest, studioUrl });
    return projectReads(input, () => false) ?? platformResponse(input);
  }, environment);
  const assign = vi.fn();
  vi.spyOn(window, "location", "get").mockReturnValue({ ...window.location, assign });
  show(f.runtime);
  const tables = await screen.findByRole("list", { name: "Sink Tables" });
  expect(screen.getByText(LOGS_TABLE)).toBeTruthy();
  // The sink goes by the name o11y gave it; its Project and Table names are details.
  expect(screen.getByRole("heading", { name: "brisk-heron" })).toBeTruthy();
  expect(screen.getAllByText(project).length).toBeGreaterThan(0);
  expect(within(tables).getByText("o11y_logs_k3x9")).toBeTruthy();
  // Checking for data reads every Table repeatedly, so it waits to be asked.
  expect(f.request.mock.calls.some(([input]) => path(input).endsWith("/logs/search"))).toBe(false);
  fireEvent.click(screen.getByRole("button", { name: "Verify data" }));
  expect(await screen.findAllByText(/Waiting for the first record/)).toHaveLength(3);
  expect(screen.getByText("Where does your Collector run?")).toBeTruthy();
  // Setting it up again names the sink.
  fireEvent.change(screen.getByLabelText("Service account unique ID"), { target: { value: "1234" } });
  fireEvent.click(screen.getByRole("button", { name: "Set up in Spiral" }));
  await waitFor(() =>
    expect(f.request.mock.calls.some(([input]) => path(input).startsWith("/api/project-sink-setups/"))).toBe(true),
  );
  const setup = f.request.mock.calls.find(([input]) => path(input).startsWith("/api/project-sink-setups/"))!;
  expect(JSON.parse(String(setup[1]?.body))).toEqual({
    ...suggested,
    sink: { projectId: project, tag },
  });
});

it("adds a resource column to a Project sink's logs Table", async () => {
  window.history.replaceState(null, "", `/project-sinks/${project}/${tag}/manage`);
  const column = { columnName: "resource.k8s.namespace.name", attributeKey: "k8s.namespace.name" };
  const f = fixture(signedIn, async (input, init) => {
    if (path(input) === "/api/project-sinks/list") return Response.json({ sinks: [projectSink] });
    if (path(input) === `/api/projects/${project}/sinks/${tag}/resource-columns`) {
      expect(JSON.parse(String(init?.body))).toEqual({ attributeKey: column.attributeKey });
      return Response.json({ ...projectSink, logResourceColumns: [column] });
    }
    return projectReads(input, () => false) ?? platformResponse(input);
  }, environment);
  show(f.runtime);
  await screen.findByText("No resource columns.");
  const key = screen.getByLabelText(/Resource attribute key/);
  // What the intake would refuse is never sent.
  // C0, DEL and C1, as the intake refuses them.
  for (const control of ["\u0007", "\u007f", "\u0085"]) {
    fireEvent.change(key, { target: { value: `bad${control}key` } });
    fireEvent.click(screen.getByRole("button", { name: "Add column" }));
    await screen.findByText("The key contains a control character.");
  }
  const adds = () =>
    f.request.mock.calls.filter(([input]) => path(input).endsWith("/resource-columns"));
  expect(adds()).toHaveLength(0);
  fireEvent.change(key, { target: { value: column.attributeKey } });
  fireEvent.click(screen.getByRole("button", { name: "Add column" }));
  await screen.findByText(`Added ${column.columnName}.`);
  expect(adds()).toHaveLength(1);
  expect(
    within(screen.getByRole("list", { name: "Resource columns" })).getByText(column.columnName),
  ).toBeTruthy();
});

it("filters a Project sink's logs on a resource column named after its key", async () => {
  window.history.replaceState(null, "", `/project-sinks/${project}/${tag}/logs`);
  const column = "resource.k8s.namespace.name";
  const mapped = { ...projectSink, logResourceColumns: [{ columnName: column, attributeKey: "k8s.namespace.name" }] };
  const record = { ...row("in checkout"), resourceValues: { [column]: "checkout" } };
  const f = fixture(signedIn, async (input) => {
    if (path(input) === "/api/project-sinks/list") return Response.json({ sinks: [mapped] });
    if (path(input) === `/api/projects/${project}/sinks/${tag}`) return Response.json(mapped);
    if (path(input) === `/api/projects/${project}/sinks/${tag}/logs/search`)
      return Response.json({
        ...logResponse([record]),
        resourceColumns: mapped.logResourceColumns,
      });
    return projectReads(input, () => false) ?? platformResponse(input);
  }, environment);
  show(f.runtime);
  await screen.findByText("in checkout");
  fireEvent.click(screen.getByText("Filter"));
  const add = await screen.findByRole("button", { name: "Add resource filter" });
  await waitFor(() => expect((add as HTMLButtonElement).disabled).toBe(false));
  fireEvent.click(add);
  fireEvent.change(screen.getByLabelText("Resource column 1"), { target: { value: column } });
  fireEvent.change(screen.getByLabelText("Exact resource value 1"), { target: { value: "checkout" } });
  const searches = () =>
    f.request.mock.calls.filter(([input]) => path(input) === `/api/projects/${project}/sinks/${tag}/logs/search`);
  const before = searches().length;
  fireEvent.click(screen.getByRole("button", { name: "Search logs" }));
  await waitFor(() => expect(searches().length).toBe(before + 1));
  expect(JSON.parse(String(searches().at(-1)![1]?.body)).resourceFilters).toEqual([
    { columnName: column, value: "checkout" },
  ]);
});

it("names the resource column that keeps the intake from writing, in Manage and Logs", async () => {
  const broken = {
    ...projectSink,
    misconfiguredResourceColumn: { columnName: "resource.required", fault: "not_nullable_string" },
  };
  const respond = async (input: RequestInfo | URL) => {
    if (path(input) === "/api/project-sinks/list") return Response.json({ sinks: [broken] });
    if (path(input) === `/api/projects/${project}/sinks/${tag}`) return Response.json(broken);
    return projectReads(input, () => false) ?? platformResponse(input);
  };
  window.history.replaceState(null, "", `/project-sinks/${project}/${tag}/manage`);
  const manage = fixture(signedIn, respond, environment);
  show(manage.runtime);
  const notice = await screen.findByText(/it is not a nullable string column/);
  expect(notice.textContent).toContain("resource.required");
  // Nothing can be added until the column is fixed.
  expect(screen.queryByRole("button", { name: "Add column" })).toBeNull();
  cleanup();

  window.history.replaceState(null, "", `/project-sinks/${project}/${tag}/logs`);
  const logs = fixture(signedIn, respond, environment);
  show(logs.runtime);
  expect((await screen.findByText(/it is not a nullable string column/)).textContent).toContain(
    "resource.required",
  );
  fireEvent.click(screen.getByRole("button", { name: "Manage sink" }));
  await waitFor(() => expect(window.location.pathname).toBe(`/project-sinks/${project}/${tag}/manage`));
});

it("renames a Project sink with o11y's own name for it", async () => {
  window.history.replaceState(null, "", `/project-sinks/${project}/${tag}/manage`);
  const f = fixture(signedIn, async (input, init) => {
    if (path(input) === "/api/project-sinks/list") return Response.json({ sinks: [projectSink] });
    if (path(input) === `/api/projects/${project}/sinks/${tag}` && init?.method === "PATCH") {
      expect(JSON.parse(String(init.body))).toEqual({ name: "Production collectors" });
      return Response.json({ ...projectSink, name: "Production collectors" });
    }
    return projectReads(input, () => false) ?? platformResponse(input);
  }, environment);
  show(f.runtime);
  const name = await screen.findByLabelText("Sink name");
  expect((name as HTMLInputElement).value).toBe("brisk-heron");
  fireEvent.change(name, { target: { value: "  Production collectors " } });
  fireEvent.click(screen.getByRole("button", { name: "Rename" }));
  await screen.findByText("Sink renamed.");
  expect(screen.getByRole("heading", { name: "Production collectors" })).toBeTruthy();
});
