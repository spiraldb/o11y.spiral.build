// @vitest-environment jsdom
import { act, fireEvent, screen, waitFor } from "@testing-library/react";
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

it("allows a Workload on a sink without one, without leaving Collector setup", async () => {
  let current = { ...sink, allowedProducerIds: [] as string[] };
  const writes: unknown[] = [];
  const f = fixture(signedIn, async (input, init) => {
    const path = new URL(String(input)).pathname;
    if (path === "/api/sinks/list") return Response.json({ sinks: [current] });
    if (init?.method === "PATCH") {
      const body = JSON.parse(String(init.body));
      writes.push(body);
      current = { ...current, allowedProducerIds: body.allowedProducerIds, revision: "2" };
      return Response.json(current);
    }
    if (path === `/api/sinks/${sink.id}`) return Response.json(current);
    return platformResponse(input);
  });
  window.history.replaceState(null, "", `/explore/${sink.id}/manage/collector`);
  show(f.runtime);
  const field = await screen.findByLabelText("Collector Workload ID");
  expect(screen.getByText("No Workload allowed")).toBeTruthy();
  fireEvent.change(field, { target: { value: "work_one" } });
  fireEvent.click(screen.getByRole("button", { name: "Allow Collector" }));
  await screen.findByText(/Allowed producer/);
  expect(writes).toEqual([
    { name: sink.name, lifecycle: "active", expectedRevision: sink.revision, allowedProducerIds: ["work_one"] },
  ]);
  expect(window.location.pathname).toBe(`/explore/${sink.id}/manage/collector`);
  fireEvent.click(screen.getByText("Coding agent"));
  await screen.findByRole("button", { name: "Copy setup prompt" });
  const text = document.querySelector("pre.collector-config")!.textContent;
  expect(text).toContain('client_id: "work_one"');
  expect(text).not.toContain("test-binding");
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
