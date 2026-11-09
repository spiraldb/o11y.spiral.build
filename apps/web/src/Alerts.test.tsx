// @vitest-environment jsdom
import {
  act,
  fireEvent,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { focusManager, onlineManager } from "@tanstack/react-query";
import type { Objects } from "@o11y/api";
import { alertSpec, instantTime } from "./alert-editor.tsx";
import {
  deferred,
  fixture,
  logResponse,
  openAccountMenu,
  platformResponse,
  resetRuntimeFixtures,
  selectSink,
  show,
  openSinkView,
  signedIn,
  sink,
} from "./test-support.tsx";

const metricsSink: Objects.O11ySink = {
  ...sink,
  metrics: {
    tableId: "00000000-0000-4000-8000-000000000010",
    binding: { ...sink.logsBinding, path: "points" },
  },
};
const otherSink: Objects.O11ySink = {
  ...metricsSink,
  id: "00000000-0000-4000-8000-000000000099",
  name: "Other alert sink",
};
const rule: Objects.O11yAlertRule = {
  id: "00000000-0000-4000-8000-000000000011",
  sinkId: sink.id,
  revision: "1",
  spec: {
    name: "Temperature alert",
    metricName: "temperature",
    query: "temperature > 10",
    serviceName: " checkout ",
    intervalSeconds: 60,
    forSeconds: 30,
    isEnabled: true,
  },
};
const instant: Objects.O11yQueryMetricInstantResponse = {
  tableId: metricsSink.metrics!.tableId,
  versionId: "00000000-0000-4000-8000-000000000012",
  engine: "prometheus-v0.316.0",
  mapping: "otlp-underscore-suffix-v1",
  protocolVersion: 1,
  warnings: ["preview warning"],
  infos: ["preview info"],
  vector: [
    {
      labels: [{ name: "instance", value: "zero instance" }],
      timeUnixMillis: "1700000000001",
      value: "0",
    },
    {
      labels: [{ name: "instance", value: "negative zero instance" }],
      timeUnixMillis: "1700000000001",
      value: "-0",
    },
  ],
};
const evaluation: Objects.O11yAlertRuleEvaluationResponse = {
  ruleRevision: "1",
  isEvaluating: false,
  nextEvaluationTimeUnixMillis: "9223372036854775807",
  evaluation: {
    health: "error",
    error: "deadline_exceeded",
    evaluationTimeUnixMillis: "1700000060000",
    completedAtUnixMillis: "1700000061000",
    lastSuccessTimeUnixMillis: "1700000000001",
    missedEvaluations: "9007199254740993",
    source: { ...instant, sinkRevision: "7" },
    warnings: ["last successful warning"],
    infos: ["last successful info"],
    instances: [
      {
        labels: { instance: "a" },
        condition: "firing",
        activeSinceUnixMillis: "1699999900000",
        firingSinceUnixMillis: "1699999930000",
        lastSeenUnixMillis: "1700000000001",
        value: "0",
      },
      {
        labels: { instance: "b" },
        condition: "pending",
        activeSinceUnixMillis: "1700000000001",
        lastSeenUnixMillis: "1700000000001",
        value: "NaN",
      },
      {
        labels: { instance: "c" },
        condition: "resolved",
        activeSinceUnixMillis: "1699999900000",
        resolvedAtUnixMillis: "1700000000001",
        lastSeenUnixMillis: "1699999990000",
        value: "-0",
      },
    ],
  },
};
function failure(status: number) {
  const known: Record<number, [string, string]> = {
    409: ["CONFLICT", "Conflict"],
    503: ["UNAVAILABLE", "Unavailable"],
    404: ["NOT_FOUND", "NotFound"],
    400: ["INVALID_ARGUMENT", "InvalidArgument"],
  };
  const [errorCode, name] = known[status];
  return Response.json(
    {
      errorCode,
      errorName: `O11Y:${name}`,
      errorInstanceId: rule.id,
      parameters: {},
    },
    { status },
  );
}
async function base(input: RequestInfo | URL) {
  const path = new URL(String(input)).pathname;
  if (path === "/api/sinks/list")
    return Response.json({ sinks: [metricsSink, otherSink] });
  if (path === `/api/sinks/${sink.id}`) return Response.json(metricsSink);
  if (path === `/api/sinks/${otherSink.id}`) return Response.json(otherSink);
  if (path.endsWith("/logs/search")) return Response.json(logResponse());
  if (path.endsWith("/alert-rules")) return Response.json({ rules: [rule] });
  if (path === `/api/alert-rules/${rule.id}`) return Response.json(rule);
  if (path.endsWith("/evaluation")) return Response.json(evaluation);
  if (path.endsWith("/preview"))
    return Response.json({ ruleRevision: rule.revision, result: instant });
  if (path.endsWith("/metrics/query/instant")) return Response.json(instant);
  return platformResponse(input);
}
async function open() {
  await screen.findByText("Metric alerts");
  fireEvent.click(screen.getByText("Metric alerts"));
  await screen.findByRole("button", { name: "New alert rule" });
}
async function select() {
  fireEvent.click(
    await screen.findByRole("button", { name: /Temperature alertEnabled/ }),
  );
  await screen.findByRole("heading", { name: "Edit Temperature alert" });
}
function fill() {
  for (const [label, value] of [
    ["Alert rule name", "New temperature"],
    ["Alert raw metric name", "temperature"],
    ["Alert resource service name (optional)", " checkout "],
    ["Alert PromQL condition", "temperature == 0"],
    ["Evaluation interval (seconds)", "60"],
    ["Pending duration (seconds)", "30"],
    ["Preview epoch milliseconds", "1700000000001"],
  ])
    fireEvent.change(screen.getByLabelText(label), { target: { value } });
}
function calls(f: ReturnType<typeof fixture>, suffix: string) {
  return f.request.mock.calls.filter(([input]) =>
    String(input).endsWith(suffix),
  );
}
afterEach(() => {
  resetRuntimeFixtures();
  focusManager.setFocused(undefined);
  onlineManager.setOnline(true);
});

it("uses explicit fresh rule/status/preview actions without closed-panel or focus/reconnect work", async () => {
  const f = fixture(signedIn, base);
  show(f.runtime);
  await openSinkView("Manage");
  await screen.findByText("Metric alerts");
  expect(calls(f, "/alert-rules")).toHaveLength(0);
  await open();
  await select();
  expect(calls(f, "/evaluation")).toHaveLength(0);
  expect(calls(f, "/preview")).toHaveLength(0);
  expect(calls(f, "/metrics/query/instant")).toHaveLength(0);
  await act(async () => {
    focusManager.setFocused(false);
    focusManager.setFocused(true);
    onlineManager.setOnline(false);
    onlineManager.setOnline(true);
    await new Promise((resolve) => setTimeout(resolve, 20));
  });
  expect(calls(f, "/alert-rules")).toHaveLength(1);
  expect(calls(f, `/api/alert-rules/${rule.id}`)).toHaveLength(1);
  fireEvent.click(
    screen.getByRole("button", { name: "Load evaluation status" }),
  );
  await screen.findByText("Evaluation health: Error");
  expect(screen.getByText(/Failure: deadline_exceeded/)).toBeTruthy();
  const table = screen.getByRole("table", { name: "Saved alert instances" });
  for (const text of ["firing", "pending", "resolved", "0", "-0", "NaN"])
    expect(within(table).getByText(text)).toBeTruthy();
  expect(screen.getByText("9007199254740993")).toBeTruthy();
  expect(screen.getByText(/9223372036854775807 ms since epoch/)).toBeTruthy();
  expect(screen.getByText("Last successful sink revision 7")).toBeTruthy();
  expect(
    screen.getByText(
      /Notifications and notification delivery status are not available/,
    ),
  ).toBeTruthy();
  fireEvent.click(
    screen.getByRole("button", { name: "Load evaluation status" }),
  );
  await waitFor(() => expect(calls(f, "/evaluation")).toHaveLength(2));
});

it("previews an unsaved draft then retries creation with one ID and frozen exact definition", async () => {
  let puts = 0;
  const f = fixture(signedIn, async (input, init) => {
    const path = new URL(String(input)).pathname;
    if (path.endsWith("/alert-rules")) return Response.json({ rules: [] });
    if (path.startsWith("/api/alert-rules/") && init?.method === "PUT") {
      puts++;
      if (puts === 1) return failure(503);
      const body = JSON.parse(String(init.body));
      return Response.json({
        id: path.split("/").at(-1),
        sinkId: body.sinkId,
        revision: "1",
        spec: body.spec,
      });
    }
    return base(input);
  });
  show(f.runtime);
  await openSinkView("Manage");
  await open();
  await screen.findByText("No alert rules saved.");
  fireEvent.click(screen.getByRole("button", { name: "New alert rule" }));
  fill();
  fireEvent.click(screen.getByRole("button", { name: "Preview draft query" }));
  await screen.findByRole("heading", { name: "Draft query preview" });
  const preview = calls(f, "/metrics/query/instant")[0]!;
  expect(JSON.parse(String(preview[1]?.body))).toEqual({
    metricName: "temperature",
    serviceName: " checkout ",
    query: "temperature == 0",
    timeUnixMillis: "1700000000001",
  });
  expect(new Headers(preview[1]?.headers).get("authorization")).toBe(
    "Bearer delegated-user-token",
  );
  expect(puts).toBe(0);
  expect(
    within(
      screen.getByRole("table", { name: "Instant preview samples" }),
    ).getByText("-0"),
  ).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Create alert rule" }));
  await screen.findByRole("button", { name: "Retry create rule" });
  await screen.findByText("The service is unavailable. Try again shortly.");
  expect(
    (screen.getByLabelText("Alert rule name") as HTMLInputElement).disabled,
  ).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "Retry create rule" }));
  await screen.findByRole("heading", { name: "Edit New temperature" });
  const writes = f.request.mock.calls.filter(
    ([, init]) => init?.method === "PUT",
  );
  expect(writes).toHaveLength(2);
  expect(String(writes[0][0])).toBe(String(writes[1][0]));
  expect(writes[0][1]?.body).toBe(writes[1][1]?.body);
  expect(
    screen.queryByRole("heading", { name: "Draft query preview" }),
  ).toBeNull();
  expect(calls(f, "/evaluation")).toHaveLength(0);
});

it("retains CAS revisions for save, disable and delete, requiring refresh after conflict", async () => {
  let current = structuredClone(rule),
    conflictOnce = true;
  const writes: { method: string; body: Record<string, unknown> }[] = [];
  const f = fixture(signedIn, async (input, init) => {
    const path = new URL(String(input)).pathname;
    if (path.endsWith("/alert-rules"))
      return Response.json({ rules: [current] });
    if (path === `/api/alert-rules/${rule.id}`) {
      if (init?.method === "PATCH" || init?.method === "DELETE") {
        const body = JSON.parse(String(init.body));
        writes.push({ method: init.method, body });
        if (conflictOnce) {
          conflictOnce = false;
          current = { ...current, revision: "2" };
          return failure(409);
        }
        if (init.method === "DELETE") return Response.json(null);
        current = {
          ...current,
          revision: (BigInt(current.revision) + 1n).toString(),
          spec: body.spec,
        };
        return Response.json(current);
      }
      return Response.json(current);
    }
    return base(input);
  });
  show(f.runtime);
  await openSinkView("Manage");
  await open();
  await select();
  fireEvent.change(screen.getByLabelText("Alert rule name"), {
    target: { value: "Changed temperature" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Save rule changes" }));
  await screen.findByText("Refresh required");
  expect(writes).toHaveLength(1);
  expect(
    (
      screen.getByRole("button", {
        name: "Save rule changes",
      }) as HTMLButtonElement
    ).disabled,
  ).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "Refresh alert rules" }));
  await select();
  fireEvent.change(screen.getByLabelText("Alert rule name"), {
    target: { value: "Changed temperature" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Save rule changes" }));
  await screen.findByRole("heading", { name: "Edit Changed temperature" });
  fireEvent.click(screen.getByRole("button", { name: "Disable saved rule" }));
  await screen.findByRole("button", { name: "Enable saved rule" });
  fireEvent.click(screen.getByRole("button", { name: "Delete alert rule" }));
  await screen.findByText("No alert rules saved.");
  expect(writes.map((write) => write.body.expectedRevision)).toEqual([
    "1",
    "2",
    "3",
    "4",
  ]);
  expect((writes[2].body.spec as Objects.O11yAlertRuleSpec).isEnabled).toBe(
    false,
  );
});

it("retires late draft previews on edits and never treats denial as empty success", async () => {
  const late = deferred<Response>();
  let signal: AbortSignal | undefined;
  let count = 0;
  const f = fixture(signedIn, async (input, init) => {
    if (String(input).endsWith("/metrics/query/instant")) {
      count++;
      if (count === 1) {
        signal = init?.signal ?? undefined;
        return late.promise;
      }
      return failure(404);
    }
    return base(input);
  });
  show(f.runtime);
  await openSinkView("Manage");
  await open();
  await select();
  fireEvent.click(screen.getByRole("button", { name: "Preview draft query" }));
  await waitFor(() => expect(signal).toBeDefined());
  fireEvent.change(screen.getByLabelText("Alert PromQL condition"), {
    target: { value: "temperature < 0" },
  });
  expect(signal!.aborted).toBe(true);
  await act(async () => {
    late.resolve(Response.json(instant));
    await late.promise;
  });
  expect(
    screen.queryByRole("heading", { name: "Draft query preview" }),
  ).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Preview draft query" }));
  await screen.findByText(
    "This resource is unavailable or you do not have access.",
  );
  expect(screen.queryByText(/Successful empty vector/)).toBeNull();
  expect(
    screen.queryByRole("table", { name: "Instant preview samples" }),
  ).toBeNull();
});

it("clears pending status across sink changes and sign-out without leaking old source or conditions", async () => {
  const late = deferred<Response>();
  let signal: AbortSignal | undefined;
  const f = fixture(signedIn, async (input, init) => {
    if (String(input).endsWith("/evaluation")) {
      signal = init?.signal ?? undefined;
      return late.promise;
    }
    if (String(input).endsWith(`${otherSink.id}/alert-rules`))
      return Response.json({ rules: [] });
    return base(input);
  });
  show(f.runtime);
  await openSinkView("Manage");
  await open();
  await select();
  fireEvent.click(
    screen.getByRole("button", { name: "Load evaluation status" }),
  );
  await waitFor(() => expect(signal).toBeDefined());
  await selectSink(otherSink.id);
  await waitFor(() => expect(window.location.pathname).toContain(otherSink.id));
  await waitFor(() => expect(signal!.aborted).toBe(true));
  await act(async () => {
    late.resolve(Response.json(evaluation));
    await late.promise;
  });
  expect(screen.queryByText("Last successful sink revision 7")).toBeNull();
  expect(
    screen.queryByRole("table", { name: "Saved alert instances" }),
  ).toBeNull();
  await openSinkView("Manage");
  fireEvent.click(screen.getByText("Metric alerts"));
  await screen.findByText("No alert rules saved.");
  fireEvent.click(
    within(await openAccountMenu()).getByRole("menuitem", { name: "Sign out" }),
  );
  await screen.findByRole("button", { name: "Sign in with Spiral" });
  expect(screen.queryByText("Metric alerts")).toBeNull();
});

it("previews a disabled saved rule without changing its evaluation state", async () => {
  const disabled = { ...rule, spec: { ...rule.spec, isEnabled: false } };
  const f = fixture(signedIn, async (input) => {
    const path = new URL(String(input)).pathname;
    if (path.endsWith("/alert-rules"))
      return Response.json({ rules: [disabled] });
    if (path === `/api/alert-rules/${rule.id}`) return Response.json(disabled);
    if (path.endsWith("/preview"))
      return Response.json({
        ruleRevision: "1",
        result: { ...instant, vector: [] },
      });
    return base(input);
  });
  show(f.runtime);
  await openSinkView("Manage");
  await open();
  fireEvent.click(
    await screen.findByRole("button", { name: /Temperature alertDisabled/ }),
  );
  await screen.findByRole("heading", { name: "Edit Temperature alert" });
  fireEvent.change(screen.getByLabelText("Preview epoch milliseconds"), {
    target: { value: "1700000000001" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Preview saved rule" }));
  await screen.findByText(/Successful empty vector/);
  expect(calls(f, "/evaluation")).toHaveLength(0);
  expect(
    f.request.mock.calls.some(([, init]) =>
      ["PUT", "PATCH", "DELETE"].includes(init?.method ?? ""),
    ),
  ).toBe(false);
  expect(JSON.parse(String(calls(f, "/preview")[0][1]?.body))).toEqual({
    timeUnixMillis: "1700000000001",
  });
});

it("shows missing metrics and denied rule lists without an invented empty list", async () => {
  const f = fixture(signedIn, async (input) => {
    if (String(input).endsWith("/alert-rules")) return failure(404);
    return base(input);
  });
  show(f.runtime);
  await openSinkView("Manage");
  await open();
  await screen.findByText("Could not load alert rules");
  expect(screen.queryByText("No alert rules saved.")).toBeNull();
  expect(calls(f, "/preview")).toHaveLength(0);
});

it("validates UTF-8 and decimal bounds without trimming service scope or losing millisecond precision", () => {
  const draft = {
    name: "A",
    metricName: "temperature",
    serviceName: " checkout ",
    query: "temperature == 0",
    interval: "15",
    hold: "604800",
    enabled: "yes",
  };
  expect(alertSpec(draft).serviceName).toBe(" checkout ");
  expect(alertSpec({ ...draft, serviceName: "" }).serviceName).toBeUndefined();
  for (const patch of [
    { name: " " },
    { name: "é".repeat(129) },
    { metricName: "x\0" },
    { query: "" },
    { interval: "14" },
    { interval: "3601" },
    { hold: "604801" },
    { interval: "1e3" },
  ])
    expect(() => alertSpec({ ...draft, ...patch })).toThrow();
  expect(instantTime("0001700000000001")).toBe("1700000000001");
  expect(instantTime("9223372036853")).toBe("9223372036853");
  for (const value of ["9223372036854", "-1", "1.5", "1e3"])
    expect(() => instantTime(value)).toThrow();
});

it("retires previously loaded conditions and provenance when a status refresh is denied", async () => {
  let statuses = 0;
  const f = fixture(signedIn, async (input) => {
    if (String(input).endsWith("/evaluation"))
      return ++statuses === 1 ? Response.json(evaluation) : failure(404);
    return base(input);
  });
  show(f.runtime);
  await openSinkView("Manage");
  await open();
  await select();
  fireEvent.click(
    screen.getByRole("button", { name: "Load evaluation status" }),
  );
  await screen.findByRole("table", { name: "Saved alert instances" });
  fireEvent.click(
    screen.getByRole("button", { name: "Load evaluation status" }),
  );
  await screen.findByText(
    "This resource is unavailable or you do not have access.",
  );
  expect(
    screen.queryByRole("table", { name: "Saved alert instances" }),
  ).toBeNull();
  expect(screen.queryByText("Last successful sink revision 7")).toBeNull();
  expect(
    screen.queryByText(
      /No retained alert instances in this successful evaluation/,
    ),
  ).toBeNull();
});

it("keeps never-evaluated state distinct from successful empty results and refuses changed preview revisions", async () => {
  let statuses = 0;
  const never: Objects.O11yAlertRuleEvaluationResponse = {
    ruleRevision: "1",
    isEvaluating: false,
    nextEvaluationTimeUnixMillis: "1700000000001",
    evaluation: {
      health: "never",
      warnings: [],
      infos: [],
      instances: [],
      missedEvaluations: "0",
    },
  };
  const f = fixture(signedIn, async (input) => {
    if (String(input).endsWith("/evaluation"))
      return Response.json(++statuses === 1 ? never : evaluation);
    if (String(input).endsWith("/preview"))
      return Response.json({ ruleRevision: "2", result: instant });
    return base(input);
  });
  show(f.runtime);
  await openSinkView("Manage");
  await open();
  await select();
  fireEvent.click(
    screen.getByRole("button", { name: "Load evaluation status" }),
  );
  await screen.findByText("Evaluation health: Never evaluated");
  expect(
    screen.getByText(/Pending and firing conditions are not yet known/),
  ).toBeTruthy();
  expect(screen.queryByText(/Successful empty vector/)).toBeNull();
  fireEvent.click(
    screen.getByRole("button", { name: "Load evaluation status" }),
  );
  await screen.findByRole("table", { name: "Saved alert instances" });
  fireEvent.click(screen.getByRole("button", { name: "Preview saved rule" }));
  await screen.findByText("Refresh required");
  expect(
    screen.queryByRole("table", { name: "Instant preview samples" }),
  ).toBeNull();
  expect(
    screen.queryByRole("table", { name: "Saved alert instances" }),
  ).toBeNull();
});

it("routes missing metrics to setup without sending alert or evaluator requests", async () => {
  const f = fixture(signedIn, async (input) => {
    const path = new URL(String(input)).pathname;
    if (path === "/api/sinks/list") return Response.json({ sinks: [sink] });
    if (path === `/api/sinks/${sink.id}`) return Response.json(sink);
    return base(input);
  });
  show(f.runtime);
  await openSinkView("Manage");
  await screen.findByText("Metric alerts");
  fireEvent.click(screen.getByText("Metric alerts"));
  await screen.findByText("Enable metrics first");
  expect(calls(f, "/alert-rules")).toHaveLength(0);
  expect(calls(f, "/metrics/query/instant")).toHaveLength(0);
  expect(screen.getByRole("button", { name: "Enable metrics" })).toBeTruthy();
});

it("shows a typed unsupported evaluation error instead of suggesting empty success or a connection failure", async () => {
  const f = fixture(signedIn, async (input) => {
    if (String(input).endsWith("/metrics/query/instant"))
      return Response.json(
        {
          errorCode: "FAILED_PRECONDITION",
          errorName: "O11Y:UnsupportedQuery",
          errorInstanceId: rule.id,
          parameters: {},
        },
        { status: 412 },
      );
    return base(input);
  });
  show(f.runtime);
  await openSinkView("Manage");
  await open();
  await select();
  fireEvent.click(screen.getByRole("button", { name: "Preview draft query" }));
  await screen.findByText(
    /unsupported or ambiguous for instant-vector evaluation/,
  );
  expect(screen.queryByText(/Successful empty vector/)).toBeNull();
});

it("allows correcting a definitively rejected creation without treating it as an ambiguous retry", async () => {
  const f = fixture(signedIn, async (input, init) => {
    if (String(input).endsWith("/alert-rules"))
      return Response.json({ rules: [] });
    if (init?.method === "PUT" && String(input).includes("/api/alert-rules/"))
      return failure(400);
    return base(input);
  });
  show(f.runtime);
  await openSinkView("Manage");
  await open();
  await screen.findByText("No alert rules saved.");
  fireEvent.click(screen.getByRole("button", { name: "New alert rule" }));
  fill();
  fireEvent.click(screen.getByRole("button", { name: "Create alert rule" }));
  await screen.findByText(
    "The rule or query was not accepted. Check the fields, PromQL and evaluation time.",
  );
  expect(
    (screen.getByLabelText("Alert PromQL condition") as HTMLInputElement)
      .disabled,
  ).toBe(false);
  fireEvent.change(screen.getByLabelText("Alert PromQL condition"), {
    target: { value: "temperature > 1" },
  });
  expect(
    (screen.getByLabelText("Alert PromQL condition") as HTMLInputElement).value,
  ).toBe("temperature > 1");
});
