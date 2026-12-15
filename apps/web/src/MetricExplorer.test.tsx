// @vitest-environment jsdom
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Objects } from "@o11y/api";
import { sinkPath } from "./routes.ts";
import {
  deferred,
  fixture,
  logResponse,
  platformResponse,
  resetRuntimeFixtures,
  show,
  openSettingsSection,
  openSinkView,
  signedIn,
  sink,
} from "./test-support.tsx";

// Real public components and generated clients; JSDOM has no layout, so canvas pixels are not drawn.
beforeEach(() => {
  vi.stubGlobal("matchMedia", () => ({
    matches: false,
    addEventListener() {},
    removeEventListener() {},
  }));
});
afterEach(() => {
  resetRuntimeFixtures();
  vi.unstubAllGlobals();
});

const metricsSink: Objects.O11ySink = {
  ...sink,
  metrics: {
    tableId: "00000000-0000-4000-8000-000000000004",
    binding: { ...sink.logsBinding, path: "metrics" },
  },
};
const START = 1_700_000_000_000;
const END = START + 4 * 60_000;
const definition: Objects.O11yMetricNameDescriptor = {
  metricName: "http.server.request.duration",
  unit: "ms",
  family: "histogram",
  aggregationTemporality: 2,
};
const seriesResponse: Objects.O11ySearchMetricSeriesResponse = {
  tableId: metricsSink.metrics!.tableId,
  versionId: "00000000-0000-4000-8000-000000000005",
  definitions: [definition],
  totalSeries: 3,
  matchedSeries: 2,
  tags: [
    {
      tag: { source: "resource", key: "service.name" },
      values: ["cart", "checkout"],
      valuesTruncated: false,
    },
    { tag: { source: "point", key: "http.route" }, values: ["/a", "/b"], valuesTruncated: false },
  ],
};
const timeseriesResponse: Objects.O11yQueryMetricTimeseriesResponse = {
  tableId: metricsSink.metrics!.tableId,
  versionId: "00000000-0000-4000-8000-000000000005",
  startTimeUnixNano: (BigInt(START) * 1_000_000n).toString(),
  intervalNanos: "60000000000",
  bucketCount: 4,
  definition,
  timeAggregation: "avg",
  spaceAggregation: "max",
  matchedSeries: 2,
  series: [
    {
      group: [{ source: "point", key: "http.route", value: "/a" }],
      seriesCount: 1,
      points: [
        { bucket: 0, value: 250 },
        { bucket: 2, value: 1500 },
      ],
    },
    {
      group: [{ source: "point", key: "http.route", value: "/b" }],
      seriesCount: 1,
      points: [{ bucket: 1, value: 12 }],
    },
  ],
};

const namesResponse: Objects.O11yDiscoverMetricNamesResponse = {
  tableId: metricsSink.metrics!.tableId,
  versionId: "00000000-0000-4000-8000-000000000005",
  names: [definition.metricName, "process.cpu.time"],
};
const isNames = (input: RequestInfo | URL) => String(input).endsWith("/metrics/names/search");
const isTimeseries = (input: RequestInfo | URL) =>
  String(input).endsWith("/metrics/timeseries");
const isSeries = (input: RequestInfo | URL) => String(input).endsWith("/metrics/series/search");

function base(input: RequestInfo | URL) {
  const path = new URL(String(input)).pathname;
  if (path === "/api/sinks/list") return Response.json({ sinks: [metricsSink] });
  if (path === `/api/sinks/${sink.id}`) return Response.json(metricsSink);
  if (path.endsWith("/logs/search")) return Response.json(logResponse());
  if (isNames(input)) return Response.json(namesResponse);
  if (isSeries(input)) return Response.json(seriesResponse);
  if (isTimeseries(input)) return Response.json(timeseriesResponse);
  return platformResponse(input);
}

function failure(name: string) {
  return Response.json(
    {
      errorCode: "FAILED_PRECONDITION",
      errorName: `O11Y:${name}`,
      errorInstanceId: "00000000-0000-4000-8000-000000000009",
      parameters: {},
    },
    { status: 412 },
  );
}

const sharedSearch =
  `metric=http.server.request.duration&filter=r:service.name:checkout,cart` +
  `&filter=!p:http.route:%252Fhealth&by=p:http.route&space=max&time=avg&interval=60` +
  `&from=${START}&to=${END}`;

function openShared(search = sharedSearch) {
  window.history.replaceState(null, "", `${sinkPath(sink.id, "Metrics")}?${search}`);
}

function bodies(calls: unknown[][], match: (input: RequestInfo | URL) => boolean) {
  return calls
    .filter(([input]) => match(input as RequestInfo))
    .map(([, init]) => JSON.parse(String((init as RequestInit).body)));
}

it("enables metrics at the current revision and opens the explorer", async () => {
  let enabled = false;
  const f = fixture(signedIn, async (input, init) => {
    if (String(input).endsWith(`/sinks/${sink.id}/metrics`)) {
      expect(init?.method).toBe("PUT");
      expect(JSON.parse(String(init?.body))).toEqual({ expectedRevision: "1" });
      enabled = true;
      return Response.json({ ...metricsSink, revision: "2" });
    }
    const path = new URL(String(input)).pathname;
    if (!enabled && path === "/api/sinks/list") return Response.json({ sinks: [sink] });
    if (!enabled && path === `/api/sinks/${sink.id}`) return Response.json(sink);
    return base(input);
  });
  show(f.runtime);
  await openSinkView("Metrics");
  await screen.findByRole("heading", { name: "Metrics are not enabled" });
  fireEvent.click(screen.getByRole("button", { name: "Manage sink" }));
  fireEvent.click(await screen.findByRole("button", { name: "Enable metrics" }));
  await waitFor(() =>
    expect(screen.queryByRole("button", { name: "Enable metrics" })).toBeNull(),
  );
  await openSettingsSection("Collector");
  await screen.findByRole("heading", { name: "Collector setup" });
  expect(document.querySelector(".collector-setup pre.collector-config")?.textContent).toContain(
    "    metrics:",
  );
  await openSinkView("Metrics");
  await screen.findByText("Choose a metric to graph", undefined, { timeout: 10_000 });
});

it("opens as the default view and waits for a metric before querying", async () => {
  const f = fixture(signedIn, async (input) => base(input));
  show(f.runtime);
  await openSinkView("Metrics");
  // The first test in a file also waits for the lazily loaded metrics module.
  await screen.findByText("Choose a metric to graph", undefined, { timeout: 10_000 });
  expect(screen.queryByLabelText("Metric view")).toBeNull();
  expect(f.request.mock.calls.some(([input]) => isTimeseries(input) || isSeries(input))).toBe(
    false,
  );
});

it("preloads names on navigation intent and shares the in-flight request", async () => {
  const pending = deferred<Response>();
  const f = fixture(signedIn, async (input) => isNames(input) ? pending.promise : base(input));
  show(f.runtime);
  const link = await screen.findByRole("link", { name: "Metrics" });
  expect(bodies(f.request.mock.calls, isNames)).toHaveLength(0);
  fireEvent.focus(link);
  fireEvent.pointerEnter(link);
  await waitFor(() => expect(bodies(f.request.mock.calls, isNames)).toHaveLength(1));
  fireEvent.click(link);
  await screen.findByText("Choose a metric to graph");
  await act(async () => pending.resolve(Response.json(namesResponse)));
  fireEvent.click(screen.getByRole("button", { name: "Show metrics" }));
  await screen.findByRole("option", { name: /process\.cpu\.time/ });
  expect(bodies(f.request.mock.calls, isNames)).toHaveLength(1);
  expect(bodies(f.request.mock.calls, isSeries)).toHaveLength(0);
});

it("loads metric names and tags in the background so pickers open populated", async () => {
  openShared("metric=http.server.request.duration");
  const f = fixture(signedIn, async (input) => base(input));
  show(f.runtime);
  await screen.findByText("2 lines from 2 series");
  expect(f.request.mock.calls.filter(([input]) => isNames(input))).toHaveLength(1);
  expect(f.request.mock.calls.filter(([input]) => isSeries(input))).toHaveLength(1);
  fireEvent.click(screen.getByRole("button", { name: "Show metrics" }));
  expect(await screen.findByRole("option", { name: /process\.cpu\.time/ })).toBeTruthy();
  expect(f.request.mock.calls.filter(([input]) => isNames(input))).toHaveLength(1);
  fireEvent.click(screen.getByRole("button", { name: "Group by tag" }));
  expect(await screen.findByRole("menuitemcheckbox", { name: /http\.route/ })).toBeTruthy();
  expect(f.request.mock.calls.filter(([input]) => isSeries(input))).toHaveLength(1);
});

it("restores a shared view from the URL and sends its query", async () => {
  openShared();
  const f = fixture(signedIn, async (input) => base(input));
  show(f.runtime);
  await screen.findByText("2 lines from 2 series");
  const expected = {
    metricName: "http.server.request.duration",
    startTimeUnixNano: `${START}000000`,
    endTimeUnixNano: `${END}000000`,
    filters: [
      { tag: { source: "resource", key: "service.name" }, values: ["checkout", "cart"] },
      { tag: { source: "point", key: "http.route" }, values: ["/health"], negate: true },
    ],
  };
  expect(bodies(f.request.mock.calls, isTimeseries)).toEqual([
    {
      ...expected,
      groupBy: [{ source: "point", key: "http.route" }],
      intervalNanos: "60000000000",
      timeAggregation: "avg",
      spaceAggregation: "max",
    },
  ]);
  // Only the combined tag search runs until a user opens a filter.
  expect(bodies(f.request.mock.calls, isSeries)).toEqual([expected]);
  const call = f.request.mock.calls.find(([input]) => isTimeseries(input))!;
  expect(new Headers(call[1]?.headers).get("x-o11y-session")).toBe("test-binding");

  expect(screen.getByRole("button", { name: "Edit filter service.name:checkout, cart" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Edit filter !http.route:/health" })).toBeTruthy();
  expect(screen.getByRole("img", { name: "http.server.request.duration over time" })).toBeTruthy();
  const legend = screen.getByRole("table");
  const rows = within(legend).getAllByRole("row").slice(1);
  expect(rows.map((row) => within(row).getAllByRole("cell")[1].textContent)).toEqual([
    "875 ms",
    "12 ms",
  ]);
  expect(within(rows[0]).getAllByRole("cell")[3].textContent).toBe("1.5 s");
  expect(window.location.search).toBe(`?${sharedSearch}`);
  fireEvent.click(screen.getByRole("button", { name: "Edit filter service.name:checkout, cart" }));
  await waitFor(() => expect(bodies(f.request.mock.calls, isSeries)).toEqual([
    expected, { ...expected, filters: [expected.filters[1]] },
  ]));
});

it("re-queries when a filter is removed, cancels the superseded request and updates the URL", async () => {
  openShared();
  const pending = deferred<Response>();
  let first: AbortSignal | null | undefined;
  const f = fixture(signedIn, async (input, init) => {
    if (isTimeseries(input) && !first) {
      first = init?.signal;
      return pending.promise;
    }
    return base(input);
  });
  show(f.runtime);
  await waitFor(() => expect(first).toBeDefined());
  fireEvent.click(screen.getByRole("button", { name: "Remove filter !http.route:/health" }));
  await screen.findByText("2 lines from 2 series");
  expect(first!.aborted).toBe(true);
  const last = bodies(f.request.mock.calls, isTimeseries).at(-1);
  expect(last.filters).toEqual([
    { tag: { source: "resource", key: "service.name" }, values: ["checkout", "cart"] },
  ]);
  expect(window.location.search).not.toContain("health");
  await act(async () => {
    pending.resolve(Response.json({ ...timeseriesResponse, series: [] }));
    await pending.promise;
  });
  expect(screen.getByText("2 lines from 2 series")).toBeTruthy();
});

it("sends a relative range ending now and keeps it in the URL", async () => {
  vi.spyOn(Date, "now").mockReturnValue(END);
  openShared("metric=cpu");
  const f = fixture(signedIn, async (input) => base(input));
  show(f.runtime);
  await screen.findByText("2 lines from 2 series");
  fireEvent.change(screen.getByLabelText("Time range"), { target: { value: "15m" } });
  await waitFor(() =>
    expect(bodies(f.request.mock.calls, isTimeseries).at(-1)).toMatchObject({
      startTimeUnixNano: `${END - 15 * 60_000}000000`,
      endTimeUnixNano: `${END}000000`,
    }),
  );
  expect(window.location.search).toBe("?metric=cpu&range=15m");
});

it.each([
  ["QueryBudgetExceeded", "Too many series or buckets to graph", /group by fewer tags/],
  ["UnsupportedQuery", "This aggregation does not apply to this metric", /monotonic counters/],
])("explains %s and what to change", async (name, title, guidance) => {
  openShared();
  const f = fixture(signedIn, async (input) => (isTimeseries(input) ? failure(name) : base(input)));
  show(f.runtime);
  await screen.findByText(title);
  expect(screen.getByText(guidance)).toBeTruthy();
  expect(screen.getByRole("button", { name: "Retry" })).toBeTruthy();
});

it("shows an empty window as no data and keeps the query usable", async () => {
  openShared("metric=http.server.request.duration");
  const { definition: _, timeAggregation: __, spaceAggregation: ___, ...empty } =
    timeseriesResponse;
  const f = fixture(signedIn, async (input) =>
    isTimeseries(input)
      ? Response.json({ ...empty, matchedSeries: 0, series: [] })
      : base(input),
  );
  show(f.runtime);
  expect(await screen.findByText("No data in this range")).toBeTruthy();
  expect(screen.getByText("No series in this range")).toBeTruthy();
  expect(screen.queryByRole("alert")).toBeNull();
  const query = screen.getByRole("group", { name: "Query a" });
  // The series search's definition still decides the time aggregation's default.
  await waitFor(() =>
    expect(
      within(query).getByRole("combobox", { name: "Time aggregation" }).textContent,
    ).toContain("observations per second"),
  );
  expect(
    within(query).getByRole("button", { name: "Add tag filter" }).hasAttribute("disabled"),
  ).toBe(false);
});

const countDefinition: Objects.O11yMetricNameDescriptor = {
  metricName: "http.server.request.count",
  unit: "{request}",
  family: "sum",
  isMonotonic: true,
  aggregationTemporality: 2,
};
const countResponse: Objects.O11yQueryMetricTimeseriesResponse = {
  ...timeseriesResponse,
  definition: countDefinition,
  timeAggregation: "increase",
  spaceAggregation: "sum",
  series: [
    {
      group: [{ source: "point", key: "http.route", value: "/a" }],
      seriesCount: 1,
      points: [
        { bucket: 0, value: 10 },
        { bucket: 2, value: 20 },
      ],
    },
    {
      group: [{ source: "point", key: "http.route", value: "/b" }],
      seriesCount: 1,
      points: [{ bucket: 1, value: 4 }],
    },
  ],
};

it("graphs several queries on shared buckets with a formula joined by group", async () => {
  openShared(
    `metric=http.server.request.duration&by=p:http.route` +
      `&b.metric=http.server.request.count&b.by=p:http.route&f1=a/b&hide=b` +
      `&from=${START}&to=${END}`,
  );
  const f = fixture(signedIn, async (input, init) => {
    if (isTimeseries(input) && JSON.parse(String(init?.body)).metricName === countDefinition.metricName)
      return Response.json(countResponse);
    return base(input);
  });
  show(f.runtime);
  await screen.findByText("4 lines from 4 series");
  const requests = bodies(f.request.mock.calls, isTimeseries);
  expect(requests.map((body) => body.metricName).sort()).toEqual([
    "http.server.request.count",
    "http.server.request.duration",
  ]);
  for (const body of requests)
    expect(body).toMatchObject({
      startTimeUnixNano: `${START}000000`,
      endTimeUnixNano: `${END}000000`,
      intervalNanos: "60000000000",
    });
  const legend = screen.getByRole("table");
  const cells = (name: string) =>
    within(screen.getByRole("button", { name }).closest("tr")!)
      .getAllByRole("cell")
      .map((cell) => cell.textContent);
  expect(cells("a/b http.route:/a")).toEqual(["—", "50", "25", "75", "75"]);
  expect(cells("a/b http.route:/b")).toEqual(["—", "3", "3", "3", "3"]);
  expect(within(legend).queryByRole("button", { name: /^b / })).toBeNull();

  fireEvent.click(screen.getByRole("button", { name: "Show query b" }));
  await screen.findByText("6 lines from 4 series");
  expect(screen.getByRole("button", { name: "b http.route:/a" })).toBeTruthy();
  expect(window.location.search).not.toContain("hide=");

  fireEvent.click(screen.getByRole("button", { name: "Add query" }));
  expect(await screen.findByRole("group", { name: "Query c" })).toBeTruthy();
  // A new query copies the last one.
  await waitFor(() =>
    expect(window.location.search).toContain("c.metric=http.server.request.count"),
  );
  // A new formula sums the queries and hides them.
  fireEvent.click(screen.getByRole("button", { name: "Add formula" }));
  expect(await screen.findByRole("textbox", { name: "Formula 2 expression" })).toHaveProperty(
    "value",
    "a + b + c",
  );
  await waitFor(() =>
    expect(new URLSearchParams(window.location.search).get("hide")?.split(",").sort()).toEqual([
      "a",
      "b",
      "c",
    ]),
  );
});

it("explains a formula over queries grouped by different tags", async () => {
  openShared(
    `metric=http.server.request.duration&by=p:http.route` +
      `&b.metric=http.server.request.duration&b.by=r:service.name&f1=a%2Bb` +
      `&from=${START}&to=${END}`,
  );
  const f = fixture(signedIn, async (input) => base(input));
  show(f.runtime);
  expect(
    await screen.findByText(
      "Queries a, b group by different tags; group them by the same tags to combine them.",
    ),
  ).toBeTruthy();
  expect(screen.getByRole("textbox", { name: "Formula 1 expression" })).toHaveProperty("value", "a+b");
});

it("shares one tag search between queries of the same metric", async () => {
  openShared(
    `metric=http.server.request.duration&b.metric=http.server.request.duration&b.time=sum` +
      `&from=${START}&to=${END}`,
  );
  const f = fixture(signedIn, async (input) => base(input));
  show(f.runtime);
  await screen.findByText("4 lines from 4 series");
  const b = screen.getByRole("group", { name: "Query b" });
  fireEvent.click(within(b).getByRole("button", { name: "Group by tag" }));
  expect(await screen.findByRole("menuitemcheckbox", { name: /http\.route/ })).toBeTruthy();
  expect(bodies(f.request.mock.calls, isSeries)).toHaveLength(1);
});

it("isolates a line from its legend row and restores the rest", async () => {
  openShared();
  const f = fixture(signedIn, async (input) => base(input));
  show(f.runtime);
  await screen.findByText("2 lines from 2 series");
  const row = screen.getByRole("button", { name: "a http.route:/b" });
  fireEvent.click(row);
  expect(row.getAttribute("aria-pressed")).toBe("true");
  fireEvent.click(row);
  expect(row.getAttribute("aria-pressed")).toBe("false");
});

function plotArea() {
  const plot = screen.getByLabelText(/^Chart cursor/);
  plot.getBoundingClientRect = () =>
    ({ left: 0, top: 0, width: 300, height: 100, right: 300, bottom: 100, x: 0, y: 0 }) as DOMRect;
  return plot;
}

it("shows one tooltip with the bucket time and each line's value", async () => {
  openShared();
  const f = fixture(signedIn, async (input) => base(input));
  show(f.runtime);
  await screen.findByText("2 lines from 2 series");
  fireEvent.pointerMove(plotArea(), { clientX: 0, clientY: 50 });
  const tooltips = document.querySelectorAll(".mx-tooltip");
  expect(tooltips).toHaveLength(1);
  expect(tooltips[0].textContent).toContain("2023-11-14 22:13:20 UTC");
  expect(tooltips[0].textContent).toContain("250 ms");
  expect(tooltips[0].textContent).not.toContain("12 ms");
});

it("zooms to a dragged range, turns Live off and goes back with history", async () => {
  openShared();
  const f = fixture(signedIn, async (input) => base(input));
  show(f.runtime);
  await screen.findByText("2 lines from 2 series");
  const plot = plotArea();
  fireEvent.click(plot);
  expect(window.location.search).toBe(`?${sharedSearch}`);
  fireEvent.pointerDown(plot, { clientX: 100, clientY: 50, button: 0, pointerId: 1 });
  fireEvent.pointerMove(plot, { clientX: 150, clientY: 50, pointerId: 1 });
  expect(document.querySelector(".mx-brush")).not.toBeNull();
  fireEvent.pointerUp(plot, { clientX: 200, clientY: 50, pointerId: 1 });
  await waitFor(() =>
    expect(window.location.search).toContain(`&from=${START + 60_000}&to=${START + 180_000}`),
  );
  expect(document.querySelector(".mx-brush")).toBeNull();
  act(() => window.history.back());
  await waitFor(() => expect(window.location.search).toBe(`?${sharedSearch}`));
});

it("keeps the explorer query when leaving Metrics and coming back", async () => {
  openShared();
  const f = fixture(signedIn, async (input) => base(input));
  show(f.runtime);
  await screen.findByText("2 lines from 2 series");
  await openSinkView("Logs");
  await waitFor(() => expect(window.location.search).toBe(""));
  await openSinkView("Metrics");
  await waitFor(() => expect(window.location.search).toBe(`?${sharedSearch}`));
});
