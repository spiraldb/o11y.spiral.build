// @vitest-environment jsdom
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

import {
  fixture,
  logResponse,
  openSettingsSection,
  platformResponse,
  resetRuntimeFixtures,
  show,
  signedIn,
  sink,
} from "./test-support.tsx";

afterEach(resetRuntimeFixtures);

const metrics = {
  tableId: "00000000-0000-4000-8000-000000000006",
  binding: { ...sink.logsBinding, path: "points" },
};
const withMetrics = { ...sink, metrics };
const studioUrl = "https://studio.example/actions/request";

it("proposes the Tables without a fold and opens Studio to approve them", async () => {
  const f = fixture(signedIn, async (input, init) => {
    const path = new URL(String(input)).pathname;
    if (path === "/api/sinks/list") return Response.json({ sinks: [withMetrics] });
    if (path === `/api/sinks/${sink.id}`) return Response.json(withMetrics);
    if (path.endsWith("/logs/search")) return Response.json(logResponse());
    if (path === `/api/sinks/${sink.id}/ingest`)
      return Response.json({
        folds: [
          {
            tableId: sink.logsTableId,
            foldTriggerId: "00000000-0000-4000-8000-000000000007",
            maintenanceTriggerId: "00000000-0000-4000-8000-000000000008",
            recordedAt: "1",
          },
        ],
        latestRequest: { id: "00000000-0000-4000-8000-000000000009", status: "rejected" },
      });
    if (path === `/api/sinks/${sink.id}/ingest/requests` && init?.method === "POST")
      return Response.json({
        request: { id: "00000000-0000-4000-8000-00000000000a", status: "pending" },
        studioUrl,
      });
    return platformResponse(input);
  });
  show(f.runtime);
  await openSettingsSection("Collector");
  const tables = await screen.findByRole("list", { name: "Ingest setup by Table" });
  const [logs, points] = within(tables).getAllByRole("listitem");
  expect(within(logs!).getByText("Scheduled")).toBeTruthy();
  expect(within(points!).getByText("Direct")).toBeTruthy();
  expect(screen.getByText(/last request was not approved/)).toBeTruthy();
  const assign = vi.fn();
  vi.spyOn(window, "location", "get").mockReturnValue({ ...window.location, assign });
  fireEvent.click(screen.getByRole("button", { name: "Set up ingest" }));
  await waitFor(() => expect(assign).toHaveBeenCalledWith(studioUrl));
});

it("returns from Studio to the sink named by the request's state", async () => {
  window.history.replaceState(
    null,
    "",
    `/ingest-setup?request_id=00000000-0000-4000-8000-000000000009&state=${sink.id}`,
  );
  const f = fixture(signedIn, async (input) => {
    const path = new URL(String(input)).pathname;
    if (path === "/api/sinks/list") return Response.json({ sinks: [sink] });
    if (path === `/api/sinks/${sink.id}`) return Response.json(sink);
    return platformResponse(input);
  });
  show(f.runtime);
  await screen.findByRole("list", { name: "Ingest setup by Table" });
  expect(window.location.pathname).toBe(`/explore/${sink.id}/manage/collector`);
  expect(
    f.request.mock.calls.some(
      ([input]) => new URL(String(input)).pathname === `/api/sinks/${sink.id}/ingest`,
    ),
  ).toBe(true);
});
