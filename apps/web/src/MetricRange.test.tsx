// @vitest-environment jsdom
import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { focusManager, onlineManager } from "@tanstack/react-query";
import type { Objects } from "@o11y/api";
import { aliasQuery, rangePlot, rangeRequest } from "./metrics-range.tsx";
import {
  deferred,
  fixture,
  logResponse,
  platformResponse,
  resetRuntimeFixtures,
  show,
  openSinkView,
  signedIn,
  sink,
} from "./test-support.tsx";

// Real public components; explicit JSDOM-only layout shims. Canvas pixels are not rendered.
beforeEach(() => {
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
  vi.stubGlobal("matchMedia", () => ({
    matches: false,
    addEventListener() {},
    removeEventListener() {},
  }));
});
afterEach(() => {
  resetRuntimeFixtures();
  vi.unstubAllGlobals();
  focusManager.setFocused(undefined);
  onlineManager.setOnline(true);
});
const metricsSink: Objects.O11ySink = {
  ...sink,
  metrics: {
    tableId: "00000000-0000-4000-8000-000000000004",
    binding: { ...sink.logsBinding, path: "metrics" },
  },
};
const definition: Objects.O11yMetricDefinitionResponse = {
  metricName: "requests",
  family: "sum",
  unit: "1",
  aggregationTemporality: "cumulative",
  isMonotonic: true,
  aliases: ["requests_total", "requests_official_extra"],
  engine: "prometheus-v0.316.0",
  mapping: "otlp-underscore-suffix-v1",
  protocolVersion: 1,
  tableId: metricsSink.metrics!.tableId,
  versionId: "00000000-0000-4000-8000-000000000005",
};
const response: Objects.O11yQueryMetricRangeResponse = {
  tableId: definition.tableId,
  versionId: definition.versionId,
  engine: definition.engine,
  mapping: definition.mapping,
  protocolVersion: 1,
  warnings: ["explicit fixture warning"],
  infos: ["explicit fixture information"],
  series: [
    {
      labels: [{ name: "service_name", value: "checkout" }],
      samples: [
        { timeUnixMillis: "1700000000000", valueBits: "4609434218613702656" },
        { timeUnixMillis: "1700000030000", valueBits: "9223372036854775808" },
        { timeUnixMillis: "1700000060000", valueBits: "9221120237041090561" },
      ],
    },
  ],
};
async function withSink(input: RequestInfo | URL) {
  const path = new URL(String(input)).pathname;
  if (path === "/api/sinks/list")
    return Response.json({ sinks: [metricsSink] });
  if (path === `/api/sinks/${sink.id}`) return Response.json(metricsSink);
  if (path.endsWith("/logs/search")) return Response.json(logResponse());
  if (path.endsWith("/metrics/definition")) return Response.json(definition);
  if (path.endsWith("/metrics/query/range")) return Response.json(response);
  return platformResponse(input);
}
async function evaluatedMode() {
  await screen.findByLabelText("Metric view");
  fireEvent.change(screen.getByLabelText("Metric view"), {
    target: { value: "range" },
  });
  await screen.findByLabelText("Raw metric name");
}
async function load(name = "requests") {
  fireEvent.change(screen.getByLabelText("Raw metric name"), {
    target: { value: name },
  });
  fireEvent.click(
    screen.getByRole("button", { name: "Load metric definition" }),
  );
  await screen.findByLabelText("Official metric alias");
}
function run() {
  for (const [label, value] of [
    ["Start milliseconds (inclusive)", "1700000000000"],
    ["End milliseconds (inclusive)", "1700000060000"],
    ["Step milliseconds", "30000"],
  ])
    fireEvent.change(screen.getByLabelText(label), { target: { value } });
  fireEvent.click(screen.getByRole("button", { name: "Run evaluated range" }));
}
function isRange(input: RequestInfo | URL) {
  return String(input).endsWith("/metrics/query/range");
}

it("loads official aliases and executes only an explicit generated delegated range request", async () => {
  const f = fixture(signedIn, withSink);
  show(f.runtime);
  await openSinkView("Metrics");
  await evaluatedMode();
  expect(f.request.mock.calls.some(([input]) => isRange(input))).toBe(false);
  await load();
  expect(
    (screen.getByLabelText("PromQL query (advanced)") as HTMLInputElement)
      .value,
  ).toBe(aliasQuery("requests_total"));
  fireEvent.change(screen.getByLabelText("Official metric alias"), {
    target: { value: "requests_official_extra" },
  });
  expect(
    (screen.getByLabelText("PromQL query (advanced)") as HTMLInputElement)
      .value,
  ).toBe(aliasQuery("requests_official_extra"));
  run();
  await screen.findByText("1 evaluated series · 3 samples");
  expect(
    screen.getByRole("img", { name: "Evaluated metric range" }),
  ).toBeTruthy();
  expect(screen.getByText("explicit fixture warning")).toBeTruthy();
  expect(screen.getByText("explicit fixture information")).toBeTruthy();
  expect(screen.getByText(/2 plotted, 1 omitted/)).toBeTruthy();
  expect(screen.getByText("NaN")).toBeTruthy();
  expect(screen.getAllByText("-0").length).toBeGreaterThan(0);
  expect(screen.getByText("9223372036854775808")).toBeTruthy();
  expect(screen.getByText(/service_name="checkout"/)).toBeTruthy();
  const call = f.request.mock.calls.find(([input]) => isRange(input))!;
  expect(JSON.parse(String(call[1]?.body))).toEqual({
    metricName: "requests",
    query: aliasQuery("requests_official_extra"),
    startTimeUnixMillis: "1700000000000",
    endTimeUnixMillis: "1700000060000",
    stepMillis: "30000",
  });
  expect(new Headers(call[1]?.headers).get("authorization")).toBe(
    "Bearer delegated-user-token",
  );
});

it("bounds inclusive decimal millisecond ranges without rounding large timestamps", () => {
  expect(
    rangeRequest(
      "requests",
      "x",
      "9223372036854775806",
      "9223372036854775807",
      "1",
    ).endTimeUnixMillis,
  ).toBe("9223372036854775807");
  expect(rangeRequest("requests", "x", "0", "9999", "1").stepMillis).toBe("1");
  for (const [start, end, step] of [
    ["-1", "1", "1"],
    ["0", "1", "0"],
    ["2", "1", "1"],
    ["0", "10000", "1"],
    ["0", "604800001", "100000"],
    ["0", "9223372036854775808", "1"],
    ["0", "1", "1.5"],
    ["0", "1", "1e3"],
  ])
    expect(() => rangeRequest("requests", "x", start, end, step)).toThrow();
});

it("preserves nonfinite gaps and inserts breaks for absent evaluation steps", () => {
  const data = [
    {
      labels: [],
      samples: [
        { timeUnixMillis: "1000", valueBits: "4609434218613702656" },
        { timeUnixMillis: "3000", valueBits: "9223372036854775808" },
        { timeUnixMillis: "4000", valueBits: "9218868437227405312" },
      ],
    },
  ];
  const plot = rangePlot(data, "1000", "1000");
  expect(plot.plotted).toBe(2);
  expect(plot.omitted).toBe(1);
  expect(plot.gapBreaks).toBe(1);
  expect(plot.lines[0].x.get(0)).toBe(0);
  expect(plot.lines[0].x.get(1)).toBeNull();
  expect(plot.lines[0].y.get(1)).toBeNull();
  expect(Object.is(plot.lines[0].y.get(2), -0)).toBe(true);
  expect(plot.lines[0].y.get(3)).toBeNull();
});

it("distinguishes budget and unsupported contract errors sharing HTTP412", async () => {
  let errorName = "UnsupportedQuery";
  const f = fixture(signedIn, async (input) =>
    isRange(input)
      ? Response.json(
          {
            errorCode: "FAILED_PRECONDITION",
            errorName: `O11Y:${errorName}`,
            errorInstanceId: "00000000-0000-4000-8000-000000000009",
            parameters: {},
          },
          { status: 412 },
        )
      : withSink(input),
  );
  show(f.runtime);
  await openSinkView("Metrics");
  await evaluatedMode();
  await load();
  run();
  await screen.findByText(/definition or query is unsupported or ambiguous/);
  errorName = "QueryBudgetExceeded";
  fireEvent.click(
    screen.getByRole("button", { name: "Retry evaluated range" }),
  );
  await screen.findByText(/complete evaluation exceeded a query budget/);
  expect(screen.queryByText(/unsupported or ambiguous/)).toBeNull();
  expect(
    screen.queryByRole("img", { name: "Evaluated metric range" }),
  ).toBeNull();
});

it("does not retry or automatically rerun completed evaluations on focus/reconnect", async () => {
  const f = fixture(signedIn, withSink);
  show(f.runtime);
  await openSinkView("Metrics");
  await evaluatedMode();
  await load();
  run();
  await screen.findByText("1 evaluated series · 3 samples");
  const count = () =>
    f.request.mock.calls.filter(([input]) => isRange(input)).length;
  expect(count()).toBe(1);
  await act(async () => {
    focusManager.setFocused(false);
    focusManager.setFocused(true);
    onlineManager.setOnline(false);
    onlineManager.setOnline(true);
    await new Promise((resolve) => setTimeout(resolve, 50));
  });
  expect(count()).toBe(1);
});

it("clears and cancels an in-flight range on mode change without accepting a late result", async () => {
  const pending = deferred<Response>();
  let signal: AbortSignal | null | undefined;
  const f = fixture(signedIn, async (input, init) => {
    if (isRange(input)) {
      signal = init?.signal;
      return pending.promise;
    }
    return withSink(input);
  });
  show(f.runtime);
  await openSinkView("Metrics");
  await evaluatedMode();
  await load();
  run();
  await waitFor(() => expect(signal).toBeDefined());
  fireEvent.change(screen.getByLabelText("Metric view"), {
    target: { value: "raw" },
  });
  expect(signal!.aborted).toBe(true);
  await screen.findByRole("heading", { name: "Explore metric points" });
  await act(async () => {
    pending.resolve(Response.json(response));
    await pending.promise;
  });
  expect(screen.queryByText("explicit fixture warning")).toBeNull();
});

it("does not cross aliases when a previous raw-name definition resolves late", async () => {
  const pending = deferred<Response>();
  let signal: AbortSignal | null | undefined;
  const f = fixture(signedIn, async (input, init) => {
    if (String(input).endsWith("/metrics/definition")) {
      const name = JSON.parse(String(init?.body)).metricName;
      if (name === "old") {
        signal = init?.signal;
        return pending.promise;
      }
      return Response.json({
        ...definition,
        metricName: name,
        aliases: ["current_official"],
      });
    }
    return withSink(input);
  });
  show(f.runtime);
  await openSinkView("Metrics");
  await evaluatedMode();
  fireEvent.change(screen.getByLabelText("Raw metric name"), {
    target: { value: "old" },
  });
  fireEvent.click(
    screen.getByRole("button", { name: "Load metric definition" }),
  );
  await waitFor(() => expect(signal).toBeDefined());
  await load("current");
  expect(signal!.aborted).toBe(true);
  await act(async () => {
    pending.resolve(
      Response.json({
        ...definition,
        metricName: "old",
        aliases: ["old_official"],
      }),
    );
    await pending.promise;
  });
  expect(screen.queryByRole("option", { name: "old_official" })).toBeNull();
  expect(
    (screen.getByLabelText("PromQL query (advanced)") as HTMLInputElement)
      .value,
  ).toBe(aliasQuery("current_official"));
});

it("clears range results when the raw metric changes and retires in-flight reads on session change", async () => {
  const pending = deferred<Response>();
  let signal: AbortSignal | null | undefined;
  const f = fixture(signedIn, async (input, init) => {
    if (isRange(input)) {
      signal = init?.signal;
      return pending.promise;
    }
    return withSink(input);
  });
  show(f.runtime);
  await openSinkView("Metrics");
  await evaluatedMode();
  await load();
  run();
  await waitFor(() => expect(signal).toBeDefined());
  act(() => f.emit({ status: "signed-out" }));
  expect(signal!.aborted).toBe(true);
  await act(async () => {
    pending.resolve(Response.json(response));
    await pending.promise;
  });
  expect(
    screen.queryByRole("heading", { name: "Evaluate a metric range" }),
  ).toBeNull();
});

it("shows successful empty evaluation separately from missing host configuration", async () => {
  let unavailable = false;
  const f = fixture(signedIn, async (input) =>
    isRange(input)
      ? unavailable
        ? Response.json(
            {
              errorCode: "UNAVAILABLE",
              errorName: "O11Y:Unavailable",
              errorInstanceId: "00000000-0000-4000-8000-000000000009",
              parameters: {},
            },
            { status: 503 },
          )
        : Response.json({ ...response, series: [], warnings: [], infos: [] })
      : withSink(input),
  );
  show(f.runtime);
  await openSinkView("Metrics");
  await evaluatedMode();
  await load();
  run();
  await screen.findByText(/Successful empty evaluation/);
  unavailable = true;
  fireEvent.click(screen.getByRole("button", { name: "Run evaluated range" }));
  await screen.findByText(
    "Metric evaluation is unavailable on this host. Try again later.",
  );
  expect(screen.queryByText(/Successful empty evaluation/)).toBeNull();
});

it("does not retry a failed range in the background", async () => {
  const f = fixture(signedIn, async (input) =>
    isRange(input)
      ? Response.json(
          {
            errorCode: "UNAVAILABLE",
            errorName: "O11Y:Unavailable",
            errorInstanceId: "00000000-0000-4000-8000-000000000009",
            parameters: {},
          },
          { status: 503 },
        )
      : withSink(input),
  );
  show(f.runtime);
  await openSinkView("Metrics");
  await evaluatedMode();
  await load();
  run();
  await screen.findByText(/evaluation is unavailable on this host/);
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 1100));
  });
  expect(f.request.mock.calls.filter(([input]) => isRange(input))).toHaveLength(
    1,
  );
});

it("clears completed output and aliases immediately when the raw name is edited", async () => {
  const f = fixture(signedIn, withSink);
  show(f.runtime);
  await openSinkView("Metrics");
  await evaluatedMode();
  await load();
  run();
  await screen.findByText("1 evaluated series · 3 samples");
  fireEvent.change(screen.getByLabelText("Raw metric name"), {
    target: { value: "another" },
  });
  expect(
    screen.queryByRole("img", { name: "Evaluated metric range" }),
  ).toBeNull();
  expect(screen.queryByLabelText("Official metric alias")).toBeNull();
  expect(screen.queryByText("explicit fixture warning")).toBeNull();
});

it("paginates accessible samples without truncating the plotted or returned result", async () => {
  const samples = Array.from({ length: 101 }, (_, index) => ({
    timeUnixMillis: String(1700000000000 + index * 1000),
    valueBits: "4609434218613702656",
  }));
  const f = fixture(signedIn, async (input) =>
    isRange(input)
      ? Response.json({ ...response, series: [{ labels: [], samples }] })
      : withSink(input),
  );
  show(f.runtime);
  await openSinkView("Metrics");
  await evaluatedMode();
  await load();
  run();
  await screen.findByText("Samples 1–100 of 101");
  fireEvent.click(screen.getByRole("button", { name: "Next samples" }));
  await screen.findByText("Samples 101–101 of 101");
  expect(screen.getByText("1700000100000")).toBeTruthy();
});

it("executes identical explicit inputs again after editing away and back", async () => {
  let runs = 0;
  const f = fixture(signedIn, async (input) => {
    if (isRange(input)) {
      runs++;
      return Response.json({
        ...response,
        versionId: `00000000-0000-4000-8000-${String(runs + 5).padStart(12, "0")}`,
      });
    }
    return withSink(input);
  });
  show(f.runtime);
  await openSinkView("Metrics");
  await evaluatedMode();
  await load();
  run();
  await screen.findByText("00000000-0000-4000-8000-000000000006");
  const query = aliasQuery("requests_total");
  fireEvent.change(screen.getByLabelText("PromQL query (advanced)"), {
    target: { value: `sum(${query})` },
  });
  fireEvent.change(screen.getByLabelText("PromQL query (advanced)"), {
    target: { value: query },
  });
  run();
  await screen.findByText("00000000-0000-4000-8000-000000000007");
  expect(runs).toBe(2);
});

it("loads and evaluates the same metric freshly after leaving and returning to evaluated mode", async () => {
  let descriptions = 0,
    runs = 0;
  const f = fixture(signedIn, async (input) => {
    if (String(input).endsWith("/metrics/definition")) {
      descriptions++;
      return Response.json(definition);
    }
    if (isRange(input)) {
      runs++;
      return Response.json(response);
    }
    return withSink(input);
  });
  show(f.runtime);
  await openSinkView("Metrics");
  await evaluatedMode();
  await load();
  run();
  await screen.findByText("1 evaluated series · 3 samples");
  fireEvent.change(screen.getByLabelText("Metric view"), {
    target: { value: "raw" },
  });
  await evaluatedMode();
  await load();
  run();
  await screen.findByText("1 evaluated series · 3 samples");
  expect(descriptions).toBe(2);
  expect(runs).toBe(2);
});

it("reloads a definition freshly for the same raw name after an intervening edit", async () => {
  let descriptions = 0;
  const f = fixture(signedIn, async (input) => {
    if (String(input).endsWith("/metrics/definition")) {
      descriptions++;
      return Response.json({
        ...definition,
        aliases: [descriptions === 1 ? "first_official" : "new_official"],
      });
    }
    return withSink(input);
  });
  show(f.runtime);
  await openSinkView("Metrics");
  await evaluatedMode();
  await load();
  expect(screen.getByRole("option", { name: "first_official" })).toBeTruthy();
  fireEvent.change(screen.getByLabelText("Raw metric name"), {
    target: { value: "intervening" },
  });
  await load();
  expect(descriptions).toBe(2);
  expect(screen.queryByRole("option", { name: "first_official" })).toBeNull();
  expect(screen.getByRole("option", { name: "new_official" })).toBeTruthy();
});
