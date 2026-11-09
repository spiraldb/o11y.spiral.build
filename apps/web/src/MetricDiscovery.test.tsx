// @vitest-environment jsdom
import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { focusManager, onlineManager } from "@tanstack/react-query";
import type { Objects } from "@o11y/api";
import { discoveryRequest } from "./metrics-discovery.tsx";
import { metricRequest } from "./metrics.tsx";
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

afterEach(() => {
  resetRuntimeFixtures();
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
const discovery: Objects.O11yDiscoverMetricNamesResponse = {
  tableId: metricsSink.metrics!.tableId,
  versionId: "00000000-0000-4000-8000-000000000005",
  definitions: [
    {
      metricName: "r_%\\界",
      unit: "1",
      family: "sum",
      aggregationTemporality: 2,
      isMonotonic: true,
    },
  ],
  inspectedRows: 3,
};
function isDiscovery(input: RequestInfo | URL) {
  return String(input).endsWith("/metrics/names/search");
}
async function base(input: RequestInfo | URL) {
  const path = new URL(String(input)).pathname;
  if (path === "/api/sinks/list")
    return Response.json({ sinks: [metricsSink] });
  if (path === `/api/sinks/${sink.id}`) return Response.json(metricsSink);
  if (path.endsWith("/logs/search")) return Response.json(logResponse());
  return platformResponse(input);
}
async function open() {
  await screen.findByLabelText("Metric view");
  fireEvent.click(screen.getByText("Find metrics", { selector: "summary" }));
}
function find() {
  fireEvent.click(screen.getByRole("button", { name: "Find metric names" }));
}

it("keeps literal prefixes and exact resource services, including whitespace, in generated requests", () => {
  const request = discoveryRequest(
    "r_%\\界",
    " checkout_%\\ ",
    "60",
    1700000000001,
  );
  expect(request.namePrefix).toBe("r_%\\界");
  expect(request.serviceName).toBe(" checkout_%\\ ");
  expect(request.endTimeUnixNano).toBe("1700000000001000000");
  expect(
    BigInt(request.endTimeUnixNano) - BigInt(request.startTimeUnixNano),
  ).toBe(3600000000000n);
  expect(discoveryRequest("", " ", "15", 1700000000000).serviceName).toBe(" ");
  expect(metricRequest(" r ", "60", " ", "10", 1700000000000).serviceName).toBe(
    " ",
  );
  expect(metricRequest(" r ", "60", "", "10", 1700000000000).metricName).toBe(
    " r ",
  );
  expect(() => discoveryRequest("界".repeat(342), "", "60")).toThrow(/UTF-8/);
  expect(() => discoveryRequest("", "", "10081")).toThrow(/seven days/);
});

it("discovers only on request and prepares raw/range forms without executing them", async () => {
  const f = fixture(signedIn, async (input) =>
    isDiscovery(input) ? Response.json(discovery) : base(input),
  );
  show(f.runtime);
  await openSinkView("Metrics");
  await open();
  expect(
    f.request.mock.calls.filter(([input]) => isDiscovery(input)),
  ).toHaveLength(0);
  fireEvent.change(screen.getByLabelText("Metric name prefix"), {
    target: { value: "r_%\\" },
  });
  fireEvent.change(screen.getByLabelText("Discovery resource service"), {
    target: { value: " checkout_%\\ " },
  });
  find();
  await screen.findByText("1 observed definitions · 3 matching rows inspected");
  const call = f.request.mock.calls.find(([input]) => isDiscovery(input))!;
  expect(JSON.parse(String(call[1]?.body))).toMatchObject({
    namePrefix: "r_%\\",
    serviceName: " checkout_%\\ ",
    limit: 100,
  });
  expect(new Headers(call[1]?.headers).get("Authorization")).toBe(
    "Bearer delegated-user-token",
  );
  fireEvent.click(
    screen.getByRole("button", {
      name: `Use metric ${discovery.definitions[0].metricName}`,
    }),
  );
  expect(
    (screen.getByLabelText("Exact metric name") as HTMLInputElement).value,
  ).toBe(discovery.definitions[0].metricName);
  expect(
    (screen.getByLabelText("Metric service name") as HTMLInputElement).value,
  ).toBe(" checkout_%\\ ");
  fireEvent.change(screen.getByLabelText("Metric view"), {
    target: { value: "range" },
  });
  expect(
    (screen.getByLabelText("Raw metric name") as HTMLInputElement).value,
  ).toBe(discovery.definitions[0].metricName);
  expect(
    (screen.getByLabelText("Evaluation resource service") as HTMLInputElement)
      .value,
  ).toBe(" checkout_%\\ ");
  expect(
    f.request.mock.calls.some(([input]) =>
      /metrics\/(points\/search|definition|query\/range)$/.test(String(input)),
    ),
  ).toBe(false);
});

it("shows incomplete discovery and fetches every explicit rerun without focus/reconnect work", async () => {
  const f = fixture(signedIn, async (input) =>
    isDiscovery(input)
      ? Response.json({ ...discovery, truncation: "rows" })
      : base(input),
  );
  show(f.runtime);
  await openSinkView("Metrics");
  await open();
  find();
  await screen.findByText("Incomplete metric discovery");
  await act(async () => {
    focusManager.setFocused(false);
    focusManager.setFocused(true);
    onlineManager.setOnline(false);
    onlineManager.setOnline(true);
  });
  expect(
    f.request.mock.calls.filter(([input]) => isDiscovery(input)),
  ).toHaveLength(1);
  find();
  await waitFor(() =>
    expect(
      f.request.mock.calls.filter(([input]) => isDiscovery(input)),
    ).toHaveLength(2),
  );
  fireEvent.change(screen.getByLabelText("Metric name prefix"), {
    target: { value: "changed" },
  });
  expect(screen.queryByText("Incomplete metric discovery")).toBeNull();
});

it("cancels old discovery on edits and session changes, and hides late responses", async () => {
  const pending = deferred<Response>();
  const signals: (AbortSignal | null | undefined)[] = [];
  const f = fixture(signedIn, async (input, init) => {
    if (isDiscovery(input)) {
      signals.push(init?.signal);
      return pending.promise;
    }
    return base(input);
  });
  show(f.runtime);
  await openSinkView("Metrics");
  await open();
  find();
  await waitFor(() => expect(signals).toHaveLength(1));
  fireEvent.change(screen.getByLabelText("Discovery resource service"), {
    target: { value: "new" },
  });
  expect(signals[0]!.aborted).toBe(true);
  find();
  await waitFor(() => expect(signals).toHaveLength(2));
  act(() => f.emit({ status: "signed-out" }));
  expect(signals[1]!.aborted).toBe(true);
  await act(async () => {
    pending.resolve(Response.json(discovery));
    await pending.promise;
  });
  expect(
    screen.queryByRole("button", {
      name: `Use metric ${discovery.definitions[0].metricName}`,
    }),
  ).toBeNull();
});

it("keeps selected service and seven-day time context separate from PromQL labels", async () => {
  const f = fixture(signedIn, async (input) => {
    if (isDiscovery(input)) return Response.json(discovery);
    if (String(input).endsWith("/metrics/definition"))
      return Response.json({
        tableId: discovery.tableId,
        versionId: discovery.versionId,
        protocolVersion: 1,
        engine: "prometheus-v0.316.0",
        mapping: "otlp-underscore-suffix-v1",
        metricName: discovery.definitions[0].metricName,
        unit: "1",
        family: "sum",
        aggregationTemporality: "cumulative",
        isMonotonic: true,
        aliases: ["official_alias_total"],
      });
    if (String(input).endsWith("/metrics/query/range"))
      return Response.json({
        tableId: discovery.tableId,
        versionId: discovery.versionId,
        protocolVersion: 1,
        engine: "prometheus-v0.316.0",
        mapping: "otlp-underscore-suffix-v1",
        series: [],
        warnings: [],
        infos: [],
      });
    return base(input);
  });
  show(f.runtime);
  await openSinkView("Metrics");
  await open();
  fireEvent.change(screen.getByLabelText("Discovery resource service"), {
    target: { value: " checkout " },
  });
  fireEvent.change(screen.getByLabelText("Discovery time window"), {
    target: { value: "10080" },
  });
  find();
  await screen.findByText("1 observed definitions · 3 matching rows inspected");
  const discovered = JSON.parse(
    String(
      f.request.mock.calls.find(([input]) => isDiscovery(input))![1]?.body,
    ),
  );
  fireEvent.click(
    screen.getByRole("button", {
      name: `Use metric ${discovery.definitions[0].metricName}`,
    }),
  );
  expect(
    (screen.getByLabelText("Metric time window") as HTMLSelectElement).value,
  ).toBe("10080");
  fireEvent.change(screen.getByLabelText("Metric view"), {
    target: { value: "range" },
  });
  fireEvent.click(
    screen.getByRole("button", { name: "Load metric definition" }),
  );
  await screen.findByLabelText("Official metric alias");
  const described = f.request.mock.calls.find(([input]) =>
    String(input).endsWith("/metrics/definition"),
  )!;
  expect(JSON.parse(String(described[1]?.body)).serviceName).toBe(" checkout ");
  expect(
    (
      screen.getByLabelText(
        "Start milliseconds (inclusive)",
      ) as HTMLInputElement
    ).value,
  ).toBe((BigInt(discovered.startTimeUnixNano) / 1000000n).toString());
  expect(
    (screen.getByLabelText("End milliseconds (inclusive)") as HTMLInputElement)
      .value,
  ).toBe((BigInt(discovered.endTimeUnixNano) / 1000000n).toString());
  fireEvent.click(screen.getByRole("button", { name: "Run evaluated range" }));
  await screen.findByText(/Successful empty evaluation/);
  const evaluated = JSON.parse(
    String(
      f.request.mock.calls.find(([input]) =>
        String(input).endsWith("/metrics/query/range"),
      )![1]?.body,
    ),
  );
  expect(evaluated.serviceName).toBe(" checkout ");
  expect(evaluated.query).toBe('{__name__="official_alias_total"}');
  expect(
    (BigInt(evaluated.endTimeUnixMillis) -
      BigInt(evaluated.startTimeUnixMillis)) /
      BigInt(evaluated.stepMillis),
  ).toBeLessThan(10000n);
  fireEvent.change(screen.getByLabelText("Evaluation resource service"), {
    target: { value: "different" },
  });
  expect(screen.queryByLabelText("Official metric alias")).toBeNull();
  expect(screen.queryByText(/Successful empty evaluation/)).toBeNull();
});

it("retires raw-point reads and results on edits and never reruns them on focus or reconnect", async () => {
  let pending: ReturnType<typeof deferred<Response>> | undefined;
  let signal: AbortSignal | null | undefined;
  const f = fixture(signedIn, async (input, init) => {
    if (String(input).endsWith("/metrics/points/search")) {
      signal = init?.signal;
      if (pending) return pending.promise;
      return Response.json({
        tableId: discovery.tableId,
        versionId: discovery.versionId,
        order: "stored",
        points: [],
      });
    }
    return base(input);
  });
  show(f.runtime);
  await openSinkView("Metrics");
  await screen.findByLabelText("Exact metric name");
  fireEvent.change(screen.getByLabelText("Exact metric name"), {
    target: { value: "requests" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Search points" }));
  await screen.findByText(/No committed points matched/);
  await act(async () => {
    focusManager.setFocused(false);
    focusManager.setFocused(true);
    onlineManager.setOnline(false);
    onlineManager.setOnline(true);
  });
  const calls = () =>
    f.request.mock.calls.filter(([input]) =>
      String(input).endsWith("/metrics/points/search"),
    );
  expect(calls()).toHaveLength(1);
  fireEvent.change(screen.getByLabelText("Metric service name"), {
    target: { value: "new" },
  });
  expect(screen.queryByText(/No committed points matched/)).toBeNull();
  pending = deferred<Response>();
  fireEvent.click(screen.getByRole("button", { name: "Search points" }));
  await waitFor(() => expect(calls()).toHaveLength(2));
  fireEvent.change(screen.getByLabelText("Point limit"), {
    target: { value: "50" },
  });
  expect(signal!.aborted).toBe(true);
  await act(async () => {
    pending!.resolve(
      Response.json({
        tableId: discovery.tableId,
        versionId: discovery.versionId,
        order: "stored",
        points: [],
      }),
    );
    await pending!.promise;
  });
  expect(screen.queryByText(/No committed points matched/)).toBeNull();
});
