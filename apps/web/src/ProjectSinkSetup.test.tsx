// @vitest-environment jsdom
import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

import { draftKey } from "./project-sink-setup.tsx";
import {
  fixture,
  platformResponse,
  resetRuntimeFixtures,
  show,
  signedIn,
} from "./test-support.tsx";

afterEach(() => {
  vi.useRealTimers();
  resetRuntimeFixtures();
});

const environment = { VITE_O11Y_COLLECTOR_URL: "https://collector.example" };
const storageKey = draftKey("user_one", "org_one", "inst_one");
const projectRequest = "00000000-0000-4000-8000-0000000000a1";
const setupRequest = "00000000-0000-4000-8000-0000000000a2";
const attempt = "00000000-0000-4000-8000-0000000000a3";
const project = "observability-12";
const studioUrl = "https://studio.example/actions/request";
const suggested = {
  suggestedTrust: {
    issuer: "https://accounts.google.com",
    conditions: [{ key: "sub", value: "1234" }],
  },
  note: "The Collector runs on Google Cloud as service account 1234.",
};
const producer = {
  workloadId: "work_collector",
  trust: {
    issuer: "https://container.googleapis.com/v1/projects/p/locations/l/clusters/c",
    conditions: [{ key: "sub", value: "system:serviceaccount:otel:collector" }],
  },
};

function path(input: RequestInfo | URL) {
  return new URL(String(input)).pathname;
}

it("chooses a Project, then proposes its Tables and a producer suggested from the answer", async () => {
  const f = fixture(
    signedIn,
    async (input, init) => {
      if (path(input).startsWith("/api/sink-projects/"))
        return Response.json({ requestId: projectRequest, rejected: false, projectId: project });
      if (path(input).startsWith(`/api/projects/${project}/sink/setups/`) && init?.method === "POST")
        return Response.json({ requestId: setupRequest, rejected: false, studioUrl });
      if (path(input) === "/api/project-sinks/list") return Response.json({ sinks: [] });
      return platformResponse(input);
    },
    environment,
  );
  window.history.replaceState(null, "", "/setup");
  show(f.runtime);
  const choose = await screen.findByRole("button", { name: "Choose Project in Spiral" });
  const assign = vi.fn();
  vi.spyOn(window, "location", "get").mockReturnValue({ ...window.location, assign });
  fireEvent.click(choose);
  await screen.findByText("Where does your Collector run?");
  fireEvent.change(screen.getByLabelText("Service account unique ID"), {
    target: { value: "1234" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Set up in Spiral" }));
  await waitFor(() => expect(assign).toHaveBeenCalledWith(studioUrl));
  const call = f.request.mock.calls.find(([input]) => path(input).includes("/sink/setups/"))!;
  expect(JSON.parse(String(call[1]?.body))).toEqual(suggested);
  const draft = JSON.parse(sessionStorage.getItem(storageKey)!);
  expect(draft).toMatchObject({ stage: "collector", projectId: project, request: suggested });
  expect(path(call[0])).toBe(`/api/projects/${project}/sink/setups/${draft.attempt}`);
  // The old intake's sink store is never written.
  expect(f.request.mock.calls.some(([input, init]) =>
    path(input).startsWith("/api/sinks/") && init?.method === "PUT")).toBe(false);
});

it("replays the tab's own request after approval and shows a keyless configuration", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  sessionStorage.setItem(
    storageKey,
    JSON.stringify({ stage: "collector", attempt, requestId: setupRequest, projectId: project, request: suggested }),
  );
  window.history.replaceState(null, "", `/setup?state=${attempt}&request_id=${setupRequest}`);
  let logsArrived = false;
  const f = fixture(
    signedIn,
    async (input) => {
      if (path(input) === `/api/projects/${project}/sink/setups/${attempt}`)
        return Response.json({ requestId: setupRequest, rejected: false, producer });
      if (path(input) === `/api/projects/${project}/sink/arrivals`)
        return Response.json({ logs: logsArrived });
      if (path(input) === "/api/project-sinks/list") return Response.json({ sinks: [] });
      return platformResponse(input);
    },
    environment,
  );
  show(f.runtime);
  await screen.findByText("Configure your Collector");
  const config = document.querySelector(".collector-config")!.textContent!;
  expect(config).toContain("bearertokenauth");
  expect(config).toContain(
    '"https://collector.example/projects/observability-12/workloads/work_collector"',
  );
  expect(config).not.toMatch(/\.pem|client_secret|key_id/i);
  fireEvent.click(screen.getByRole("radio", { name: "Pod spec" }));
  expect(document.querySelector(".collector-config")!.textContent).toContain(
    "serviceAccountName: collector",
  );
  const setup = f.request.mock.calls.find(([input]) => path(input).includes("/sink/setups/"))!;
  expect(JSON.parse(String(setup[1]?.body))).toEqual(suggested);
  await screen.findByText("No data yet");
  const arrivals = () =>
    f.request.mock.calls.filter(([input]) => path(input).endsWith("/sink/arrivals"));
  expect(JSON.parse(String(arrivals()[0]![1]?.body)).since).toMatch(/^\d+$/);
  logsArrived = true;
  await act(async () => {
    await vi.advanceTimersByTimeAsync(5_000);
  });
  await screen.findByText("Receiving data");
  const settled = arrivals().length;
  await act(async () => {
    await vi.advanceTimersByTimeAsync(15_000);
  });
  expect(arrivals()).toHaveLength(settled);
});

it("ignores a return that does not match this tab's request", async () => {
  sessionStorage.setItem(
    storageKey,
    JSON.stringify({ stage: "collector", attempt, requestId: setupRequest, projectId: project, request: suggested }),
  );
  window.history.replaceState(null, "", `/setup?state=forged&request_id=${setupRequest}`);
  const f = fixture(signedIn, async (input) => {
    if (path(input) === "/api/project-sinks/list") return Response.json({ sinks: [] });
    return platformResponse(input);
  }, environment);
  show(f.runtime);
  await screen.findByText(/doesn’t match a request in this tab/);
  expect(screen.getByText("Where should your telemetry go?")).toBeTruthy();
  expect(f.request.mock.calls.some(([input]) => path(input).includes("/sink/"))).toBe(false);
});

it("reports a declined approval and offers a fresh attempt", async () => {
  sessionStorage.setItem(
    storageKey,
    JSON.stringify({ stage: "collector", attempt, requestId: setupRequest, projectId: project, request: {} }),
  );
  window.history.replaceState(null, "", `/setup?state=${attempt}&request_id=${setupRequest}`);
  const f = fixture(signedIn, async (input) => {
    if (path(input).includes("/sink/setups/"))
      return Response.json({ requestId: setupRequest, rejected: true });
    if (path(input) === "/api/project-sinks/list") return Response.json({ sinks: [] });
    return platformResponse(input);
  }, environment);
  show(f.runtime);
  await screen.findByText(/not approved: it was declined, expired or failed/);
  expect(screen.getByRole("button", { name: "Set up in Spiral" })).toBeTruthy();
});

it("pages past Projects without sinks, then opens the first sink", async () => {
  const f = fixture(signedIn, async (input, init) => {
    if (path(input) === "/api/project-sinks/list")
      return JSON.parse(String(init?.body)).pageToken === "next"
        ? Response.json({
            sinks: [{ projectId: project, logsTableId: "00000000-0000-4000-8000-0000000000b1" }],
          })
        : Response.json({ sinks: [], nextPageToken: "next" });
    if (path(input) === `/api/projects/${project}/sink`)
      return Response.json({ projectId: project, logsTableId: "00000000-0000-4000-8000-0000000000b1" });
    return platformResponse(input);
  }, environment);
  show(f.runtime);
  await waitFor(() => expect(window.location.pathname).toBe(`/project-sinks/${project}`));
  await screen.findByRole("list", { name: "Sink Tables" });
  expect(screen.getByText("00000000-0000-4000-8000-0000000000b1")).toBeTruthy();
  expect(screen.getAllByText("Not set up")).toHaveLength(2);
  expect(screen.getByText("Where does your Collector run?")).toBeTruthy();
});
