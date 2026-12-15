// @vitest-environment jsdom
import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import { createAgent } from "@ui-sdk/react/agent";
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

it("requires an explicit destination when several approved Projects are available", async () => {
  const agent = createAgent();
  const f = fixture(signedIn, async (input) => {
    if (String(input).includes("/projects/list"))
      return Response.json({
        projects: [
          { id: "project_one", organizationId: "org_one", description: "Production" },
          { id: "project_two", organizationId: "org_one", description: "Testing" },
        ],
      });
    return platformResponse(input);
  });
  show(f.runtime);
  fireEvent.change(await screen.findByLabelText("Sink name"), { target: { value: "Checkout" } });
  const project = await waitFor(() => {
    const field = screen.getByRole<HTMLButtonElement>("combobox", { name: "Project" });
    expect(field.disabled).toBe(false);
    return field;
  });
  const create = screen.getByRole<HTMLButtonElement>("button", { name: "Create sink" });
  expect(create.disabled).toBe(true);
  expect(agent.snapshot().map((entry) => entry.label)).toContain("Project");
  fireEvent.keyDown(project, { key: "ArrowDown" });
  fireEvent.click(await screen.findByRole("option", { name: /Testing.*project_two/ }));
  await waitFor(() => expect(create.disabled).toBe(false));
});

it("creates without a producer, then allows a Workload without leaving Collector setup", async () => {
  let current: Objects.O11ySink | undefined;
  const writes: unknown[] = [];
  const f = fixture(signedIn, async (input, init) => {
    const path = new URL(String(input)).pathname;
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
  fireEvent.change(screen.getByLabelText("Sink name"), { target: { value: "Production" } });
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
