// @vitest-environment jsdom
import { expect, it } from "vitest";
import { doubleFromBits, doubleText, plotValue } from "./metrics.tsx";

it("preserves binary64 exceptional values and signed zero without a JSON number conversion", () => {
  expect(Object.is(doubleFromBits("9223372036854775808"), -0)).toBe(true);
  expect(doubleText("9223372036854775808")).toBe("-0");
  expect(doubleText("9218868437227405312")).toBe("+Infinity");
  expect(doubleText("18442240474082181120")).toBe("-Infinity");
  expect(doubleText("9221120237041090561")).toBe("NaN");
  expect(doubleText("4609434218613702656")).toBe("1.5");
  expect(() => doubleFromBits("18446744073709551616")).toThrow();
});

it("omits unsafe integers and nonfinite/out-of-range floats from chart coordinates", () => {
  expect(plotValue("9007199254740993")).toBeNull();
  expect(plotValue("-9223372036854775808")).toBeNull();
  expect(plotValue("9007199254740991")).toBe(9007199254740991);
  expect(plotValue("0")).toBe(0);
  expect(plotValue(null, "9218868437227405312")).toBeNull();
  expect(plotValue(null, "9221120237041090561")).toBeNull();
  expect(Object.is(plotValue(null, "9223372036854775808"), -0)).toBe(true);
  expect(plotValue(null, "4609434218613702656")).toBe(1.5);
});

import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, vi } from "vitest";
import type { Objects } from "@o11y/api";
import { metricRequest, preparePlot } from "./metrics.tsx";
import {
  deferred,
  fixture,
  logResponse,
  platformResponse,
  resetRuntimeFixtures,
  show,
  signedIn,
  sink,
} from "./test-support.tsx";

// Explicit DOM-only fixture: JSDOM has zero layout, so the real public chart mounts
// its accessible surface without initializing ECharts/canvas. Pixel QA is separate.
beforeEach(() => {
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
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
});

const metricsSink: Objects.O11ySink = {
  ...sink,
  metrics: {
    tableId: "00000000-0000-4000-8000-000000000004",
    binding: { ...sink.logsBinding, path: "metrics" },
  },
};
const keyA = "a".repeat(64),
  keyB = "b".repeat(64);
function point(
  overrides: Partial<Objects.O11yMetricPoint> = {},
): Objects.O11yMetricPoint {
  return {
    metricName: "requests",
    unit: "1",
    description: "Raw requests",
    family: "sum",
    aggregationTemporality: 2,
    isMonotonic: true,
    startTimeUnixNano: "1700000000000000000",
    timeUnixNano: "1700000000000000001",
    ingestedAtUnixNano: "1700000000000000002",
    serviceName: "checkout",
    flags: 0,
    valueInt: "42",
    seriesKey: keyA,
    ...overrides,
  };
}
function response(
  points = [point()],
  truncation?: Objects.O11yMetricTruncation,
): Objects.O11ySearchMetricPointsResponse {
  return {
    tableId: metricsSink.metrics!.tableId,
    versionId: "00000000-0000-4000-8000-000000000005",
    order: "stored",
    points,
    truncation,
  };
}
async function withSink(input: RequestInfo | URL, current = metricsSink) {
  const path = new URL(String(input)).pathname;
  if (path === "/api/sinks/list") return Response.json({ sinks: [current] });
  if (path === `/api/sinks/${sink.id}`) return Response.json(current);
  if (path.endsWith("/logs/search")) return Response.json(logResponse());
  return platformResponse(input);
}
async function search(name = "requests") {
  await screen.findByLabelText("Exact metric name");
  fireEvent.change(screen.getByLabelText("Exact metric name"), {
    target: { value: name },
  });
  fireEvent.click(screen.getByRole("button", { name: "Search points" }));
}

it("enables metrics at the current revision and adds its standard Collector pipeline", async () => {
  let enabled = false;
  const f = fixture(signedIn, async (input, init) => {
    if (String(input).endsWith(`/sinks/${sink.id}/metrics`)) {
      expect(init?.method).toBe("PUT");
      expect(JSON.parse(String(init?.body))).toEqual({ expectedRevision: "1" });
      enabled = true;
      return Response.json({ ...metricsSink, revision: "2" });
    }
    return withSink(input, enabled ? metricsSink : sink);
  });
  show(f.runtime);
  fireEvent.click(
    await screen.findByRole("button", { name: "Enable metrics" }),
  );
  await screen.findByRole("heading", { name: "Explore metric points" });
  expect(screen.queryByRole("button", { name: "Enable metrics" })).toBeNull();
  expect(document.querySelector(".collector-setup pre")?.textContent).toContain(
    "    metrics:",
  );
  expect(
    f.request.mock.calls.some(([input]) =>
      String(input).includes("/metrics/points/search"),
    ),
  ).toBe(false);
});

it("uses generated delegated requests and retains duplicates, exact raw values and snapshot limits", async () => {
  const points = [
    point({ valueInt: "9007199254740993" }),
    point({ valueInt: "9007199254740993" }),
    point({ valueInt: null, valueDoubleBits: "9223372036854775808" }),
    point({ valueInt: null, valueDoubleBits: "9221120237041090561" }),
    point({ flags: 1, valueInt: "77" }),
  ];
  const f = fixture(signedIn, async (input) =>
    String(input).endsWith("/metrics/points/search")
      ? Response.json(response(points, "points"))
      : withSink(input),
  );
  show(f.runtime);
  await search();
  await screen.findByText("5 points");
  expect(screen.getAllByText("9007199254740993").length).toBeGreaterThanOrEqual(
    2,
  );
  expect(screen.getByText("Missing/stale observation")).toBeTruthy();
  expect(screen.getByText(/1 plotted, 4 omitted/)).toBeTruthy();
  expect(
    screen.getByRole("img", {
      name: "Raw metric observations for selected series",
    }),
  ).toBeTruthy();
  expect(screen.getByText(/The point limit was reached/)).toBeTruthy();
  expect(screen.getAllByText("Cumulative")).toHaveLength(5);
  const call = f.request.mock.calls.find(([input]) =>
    String(input).endsWith("/metrics/points/search"),
  )!;
  const body = JSON.parse(String(call[1]?.body));
  expect(body.metricName).toBe("requests");
  expect(body.seriesKey).toBeUndefined();
  expect(body.limit).toBe(200);
  expect(new Headers(call[1]?.headers).get("authorization")).toBe(
    "Bearer delegated-user-token",
  );
});

it("never plots NO_RECORDED_VALUE even when its ignored numeric payload is present", () => {
  const result = preparePlot(
    [
      point({ valueInt: "10" }),
      point({ valueInt: "999", flags: 1 }),
      point({ seriesKey: keyB, valueInt: "2" }),
    ],
    keyA,
  );
  expect(result.plotted).toBe(1);
  expect(result.omitted).toBe(1);
  expect(result.series[0].y.get(0)).toBe(10);
  expect(result.series[0].y.get(1)).toBeNull();
  expect(
    preparePlot(
      [point({ seriesKey: keyB, valueInt: "2" })],
      keyB,
    ).series[0].y.get(0),
  ).toBe(2);
});

it("rejects missing metric selectors and invalid point limits before calling an API", () => {
  expect(() => metricRequest(" ", "60", "", "100")).toThrow(
    "exact metric name",
  );
  expect(() => metricRequest("requests", "60", "", "1001")).toThrow(
    "point limit",
  );
  const request = metricRequest(
    "requests",
    "60",
    " checkout ",
    "5",
    1700000000000,
  );
  expect(request.serviceName).toBe("checkout");
  expect(request.seriesKey).toBeUndefined();
  expect(
    BigInt(request.endTimeUnixNano) - BigInt(request.startTimeUnixNano),
  ).toBe(3600000000000n);
});

it("aborts a superseded metric query and does not display its late response", async () => {
  const pending = deferred<Response>();
  let signal: AbortSignal | null | undefined;
  const f = fixture(signedIn, async (input, init) => {
    if (String(input).endsWith("/metrics/points/search")) {
      if (JSON.parse(String(init?.body)).metricName === "old") {
        signal = init?.signal;
        return pending.promise;
      }
      return Response.json(
        response([point({ metricName: "current", valueInt: "314" })]),
      );
    }
    return withSink(input);
  });
  show(f.runtime);
  await search("old");
  await waitFor(() => expect(signal).toBeDefined());
  await search("current");
  await screen.findAllByText("314");
  expect(signal!.aborted).toBe(true);
  await act(async () => {
    pending.resolve(
      Response.json(
        response([point({ metricName: "retired", valueInt: "2718" })]),
      ),
    );
    await pending.promise;
  });
  expect(screen.queryByText("retired")).toBeNull();
});

it("clears metric results on session changes and reports errors without stale data", async () => {
  let fails = false;
  const f = fixture(signedIn, async (input) =>
    String(input).endsWith("/metrics/points/search")
      ? fails
        ? Response.json(
            {
              errorCode: "UNAVAILABLE",
              errorName: "O11y:Unavailable",
              errorInstanceId: "00000000-0000-4000-8000-000000000010",
              parameters: {},
            },
            { status: 503 },
          )
        : Response.json(response([point({ valueInt: "12345" })]))
      : withSink(input),
  );
  show(f.runtime);
  await search();
  await screen.findAllByText("12345");
  fails = true;
  await search("unavailable");
  await screen.findByText("Could not search metric points");
  expect(screen.queryAllByText("12345")).toHaveLength(0);
  act(() => f.emit({ status: "signed-out" }));
  expect(
    screen.queryByRole("heading", { name: "Explore metric points" }),
  ).toBeNull();
});

it("aborts an in-flight metric read when the delegated session retires", async () => {
  const pending = deferred<Response>();
  let signal: AbortSignal | null | undefined;
  const f = fixture(signedIn, async (input, init) => {
    if (String(input).endsWith("/metrics/points/search")) {
      signal = init?.signal;
      return pending.promise;
    }
    return withSink(input);
  });
  show(f.runtime);
  await search();
  await waitFor(() => expect(signal).toBeDefined());
  act(() => f.emit({ status: "signed-out" }));
  expect(signal!.aborted).toBe(true);
  await act(async () => {
    pending.resolve(
      Response.json(response([point({ metricName: "retired account" })])),
    );
    await pending.promise;
  });
  expect(
    screen.queryByRole("heading", { name: "Explore metric points" }),
  ).toBeNull();
  expect(screen.queryByText("retired account")).toBeNull();
});

it("selects exactly one canonical series key through the generated API", async () => {
  const f = fixture(signedIn, async (input, init) => {
    if (String(input).endsWith("/metrics/points/search")) {
      const body = JSON.parse(String(init?.body));
      expect(body.seriesKey).toBe(keyB);
      expect(body.metricName).toBeUndefined();
      return Response.json(response([point({ seriesKey: keyB })]));
    }
    return withSink(input);
  });
  show(f.runtime);
  await screen.findByLabelText("Metric selector");
  fireEvent.change(screen.getByLabelText("Metric selector"), {
    target: { value: "series" },
  });
  fireEvent.change(screen.getByLabelText("Exact series key"), {
    target: { value: keyB.toUpperCase() },
  });
  fireEvent.click(screen.getByRole("button", { name: "Search points" }));
  await screen.findByText("1 point");
});

it("keeps plot selection within one exact series and retains omitted raw rows", async () => {
  const f = fixture(signedIn, async (input) =>
    String(input).endsWith("/metrics/points/search")
      ? Response.json(
          response([
            point({ seriesKey: keyA }),
            point({ seriesKey: keyB, valueInt: "9007199254740993" }),
          ]),
        )
      : withSink(input),
  );
  show(f.runtime);
  await search();
  await screen.findByRole("img", {
    name: "Raw metric observations for selected series",
  });
  fireEvent.change(screen.getByLabelText("Plot series"), {
    target: { value: keyB },
  });
  await screen.findByText("No plottable numeric observations in this series.");
  expect(screen.getByText(/0 plotted, 1 omitted/)).toBeTruthy();
  expect(
    screen.queryByRole("img", {
      name: "Raw metric observations for selected series",
    }),
  ).toBeNull();
  expect(screen.getAllByText("9007199254740993").length).toBeGreaterThanOrEqual(
    1,
  );
});
