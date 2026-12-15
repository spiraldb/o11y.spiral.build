// @vitest-environment jsdom
import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import type { Objects } from "@o11y/api";
import { afterEach, expect, it, vi } from "vitest";

import {
  fixture,
  logResponse,
  platformResponse,
  resetRuntimeFixtures,
  row,
  show,
  signedIn,
  sink,
  openSettingsSection,
} from "./test-support.tsx";

afterEach(() => {
  vi.useRealTimers();
  resetRuntimeFixtures();
});

const traces = {
  tableId: "00000000-0000-4000-8000-000000000004",
  binding: { ...sink.logsBinding, path: "spans" },
};

const storageKey = JSON.stringify(["o11y-project", "user_one", "org_one", "inst_one"]);
const requestId = "00000000-0000-4000-8000-000000000085";
const attempt = "00000000-0000-4000-8000-000000000086";

function returnFromStudio(state = attempt) {
  sessionStorage.setItem(storageKey, JSON.stringify({ name: "Production", attempt, requestId, sinkId: sink.id }));
  window.history.replaceState(null, "", `/setup?state=${state}&request_id=${requestId}&projectId=forged`);
}

it("asks Studio for a Project without fetching Projects or creating a sink", async () => {
  const f = fixture(signedIn, async input => {
    if (String(input).includes("/sink-projects/")) return Response.json({ requestId, rejected: true });
    return platformResponse(input);
  });
  show(f.runtime);
  fireEvent.change(await screen.findByLabelText("Sink name"), { target: { value: "Checkout" } });
  fireEvent.click(screen.getByRole("button", {name: "Choose Project in Spiral"}));
  await screen.findByText(/Project selection was declined/);
  expect(screen.queryByRole("button", {name: "Create sink"})).toBeNull();
  expect(f.request.mock.calls.some(([i, init]) => String(i).includes("/projects/list") || init?.method === "PUT")).toBe(false);
});

it("ignores an unrelated return without reading its Project or restoring a name", async () => {
  returnFromStudio("unrelated");
  const f = fixture(signedIn, async input => platformResponse(input));
  show(f.runtime);
  await screen.findByText(/doesn’t match/);
  expect(screen.getByLabelText<HTMLInputElement>("Sink name").value).toBe("");
  expect(f.request.mock.calls.some(([i]) => String(i).includes("/sink-projects/"))).toBe(false);
});

it("does not accept another Action receipt for the same tab", async () => {
  returnFromStudio();
  const f = fixture(signedIn, async input => String(input).includes("/sink-projects/")
    ? Response.json({requestId: attempt, projectId: "foreign", rejected: false}) : platformResponse(input));
  show(f.runtime);
  await screen.findByText("Could not select Project");
  expect(screen.queryByText("foreign")).toBeNull();
  expect(screen.queryByRole("button", {name:"Create sink"})).toBeNull();
});

it("creates without a producer, then allows a Workload without leaving Collector setup", async () => {
  returnFromStudio();
  let current: Objects.O11ySink | undefined;
  const writes: unknown[] = [];
  const f = fixture(signedIn, async (input, init) => {
    const path = new URL(String(input)).pathname;
    if (path === `/api/sink-projects/${attempt}`) return Response.json({requestId, projectId: "project_one", rejected: false});
    if (path === "/api/sinks/list")
      return Response.json({ sinks: current ? [current] : [] });
    if (init?.method === "PUT" || init?.method === "PATCH") {
      const body = JSON.parse(String(init.body));
      writes.push(body);
      current = { ...sink, id: path.split("/")[3]!, allowedProducerIds: body.allowedProducerIds,
        revision: init.method === "PUT" ? "1" : "2" };
      return Response.json(current);
    }
    if (current && path === `/api/sinks/${current.id}`) return Response.json(current);
    return platformResponse(input);
  });
  show(f.runtime);
  await screen.findByRole("heading", { name: "Create a logs sink" });
  await screen.findByText("project_one");
  expect(screen.getByLabelText<HTMLInputElement>("Sink name").value).toBe("Production");
  const create = screen.getByRole<HTMLButtonElement>("button", { name: "Create sink" });
  await waitFor(() => expect(create.disabled).toBe(false));
  expect(screen.queryByRole("checkbox")).toBeNull();
  expect(screen.queryByLabelText("Producer Workload ID")).toBeNull();
  expect(screen.queryByText("Application access")).toBeNull();
  expect(writes).toHaveLength(0);
  fireEvent.click(create);
  const field = await screen.findByLabelText("Collector Workload ID");
  expect(screen.getByText("No Workload allowed")).toBeTruthy();
  expect(writes).toEqual([{ name: "Production", projectId: "project_one", allowedProducerIds: [] }]);
  fireEvent.change(field, { target: { value: "work_one" } });
  fireEvent.click(screen.getByRole("button", { name: "Allow Collector" }));
  await screen.findByText(/Allowed producer/);
  expect(screen.getByText("Intake active")).toBeTruthy();
  expect(writes[1]).toEqual({
    name: "Production", lifecycle: "active", expectedRevision: "1", allowedProducerIds: ["work_one"],
  });
  expect(window.location.pathname).toBe(`/explore/${current!.id}/manage/collector`);
  fireEvent.click(screen.getByText("Coding agent"));
  const prompt = await screen.findByRole("button", { name: "Copy setup prompt" });
  expect(prompt).toBeTruthy();
  const text = document.querySelector("pre.collector-config")!.textContent;
  expect(text).toContain("Instrument this application");
  expect(text).toContain('client_id: "work_one"');
  expect(text).not.toContain("test-binding");
  expect(text).not.toContain("delegated-user-token");
});

it("checks for arriving data only when asked, with one-row reads over a bounded window, until data appears", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  const enabled = { ...sink, traces };
  let logsArrived = false;
  const f = fixture(signedIn, async (input) => {
    const path = new URL(String(input)).pathname;
    if (path === "/api/sinks/list") return Response.json({ sinks: [enabled] });
    if (path === `/api/sinks/${sink.id}`) return Response.json(enabled);
    if (path.endsWith("/logs/search"))
      return Response.json(logResponse(logsArrived ? [row("arrived")] : []));
    if (path.endsWith("/traces/search"))
      return Response.json({
        order: "stored",
        spans: [],
        tableId: traces.tableId,
        versionId: "00000000-0000-4000-8000-000000000005",
      });
    return platformResponse(input);
  });
  const calls = (suffix: string) =>
    f.request.mock.calls
      .filter(([input]) => String(input).endsWith(suffix))
      .map(([, init]) => JSON.parse(String(init?.body)));
  show(f.runtime);
  await openSettingsSection("Collector");
  const check = await screen.findByRole("button", { name: "Verify data" });
  const before = calls("/logs/search").length;
  expect(calls("/traces/search")).toHaveLength(0);
  fireEvent.click(check);
  await waitFor(() => expect(calls("/traces/search")).toHaveLength(1));
  const [logs] = calls("/logs/search").slice(before);
  expect(logs.limit).toBe(1);
  expect(
    BigInt(logs.endTimeUnixNano) - BigInt(logs.startTimeUnixNano),
  ).toBe(15n * 60n * 1_000_000_000n);
  expect(calls("/traces/search")[0].limit).toBe(1);
  expect(await screen.findAllByText(/Waiting for the first record/)).toHaveLength(2);

  logsArrived = true;
  await act(async () => {
    await vi.advanceTimersByTimeAsync(5_000);
  });
  await screen.findByRole("link", { name: "Open in Logs" });
  const settled = calls("/logs/search").length;
  await act(async () => {
    await vi.advanceTimersByTimeAsync(15_000);
  });
  // Logs stop polling once data is found; traces keep checking.
  expect(calls("/logs/search")).toHaveLength(settled);
  expect(calls("/traces/search").length).toBeGreaterThan(2);
});
