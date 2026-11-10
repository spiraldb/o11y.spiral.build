// @vitest-environment jsdom
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import type { Objects } from "@o11y/api";
import { afterEach, expect, it, vi } from "vitest";

import {
  fixture,
  logResponse,
  openSinkView,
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

it("enables chosen signals after creation in revision order and reports a signal it could not enable", async () => {
  const bodies: { path: string; body: unknown }[] = [];
  let current: Objects.O11ySink | undefined;
  const f = fixture(signedIn, async (input, init) => {
    const path = new URL(String(input)).pathname;
    if (path === "/api/sinks/list")
      return Response.json({ sinks: current ? [current] : [] });
    if (init?.method === "PUT" && path.startsWith("/api/sinks/")) {
      bodies.push({ path, body: JSON.parse(String(init.body)) });
      if (path.endsWith("/metrics"))
        return Response.json({ code: "unavailable", message: "busy" }, { status: 503 });
      const id = path.split("/")[3]!;
      current = path.endsWith("/traces")
        ? { ...current!, traces, revision: "2" }
        : { ...sink, id, revision: "1" };
      return Response.json(current);
    }
    if (current && path === `/api/sinks/${current.id}`) return Response.json(current);
    if (path.endsWith("/logs/search")) return Response.json(logResponse());
    return platformResponse(input);
  });
  show(f.runtime);
  await screen.findByRole("heading", { name: "Create a logs sink" });
  fireEvent.change(screen.getByLabelText("Sink name"), {
    target: { value: "Production" },
  });
  const project = await waitFor(() => {
    const field = screen.getByRole<HTMLButtonElement>("combobox", { name: "Project" });
    expect(field.disabled).toBe(false);
    return field;
  });
  fireEvent.keyDown(project, { key: "ArrowDown" });
  fireEvent.click(await screen.findByRole("option", { name: /Production.*project_one/ }));
  fireEvent.click(screen.getByLabelText(/^Traces/));
  fireEvent.click(screen.getByLabelText(/^Metrics/));
  fireEvent.click(screen.getByRole("button", { name: "Create sink" }));

  await screen.findByRole("heading", { name: "Collector setup" });
  const id = current!.id;
  expect(bodies).toEqual([
    {
      path: `/api/sinks/${id}`,
      body: { name: "Production", projectId: "project_one", allowedProducerIds: [] },
    },
    { path: `/api/sinks/${id}/traces`, body: { expectedRevision: "1" } },
    { path: `/api/sinks/${id}/metrics`, body: { expectedRevision: "2" } },
  ]);
  expect(screen.getByText("Some signals were not enabled")).toBeTruthy();
  expect(screen.getByText(/Metrics could not be enabled/)).toBeTruthy();
  await openSettingsSection("General");
  const destinations = await screen.findByRole("list", { name: "Signal destinations" });
  expect(within(destinations).getByText(/spans/)).toBeTruthy();
  expect(within(destinations).getByRole("button", { name: "Enable metrics" })).toBeTruthy();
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
  const check = await screen.findByRole("button", { name: "Check for data" });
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
