// @vitest-environment jsdom
// @vitest-environment-options {"url":"https://ingest.example"}
import { fireEvent, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { collectorReturn } from "./collector-actions.tsx";
import { fixture, platformResponse, resetRuntimeFixtures, show, signedIn, sink } from "./test-support.tsx";

afterEach(resetRuntimeFixtures);
const state = "00000000-0000-4000-8000-000000000011";
const requestId = "00000000-0000-4000-8000-000000000012";
const storageKey = `o11y.collector-action.${state}`;
const callback = `/setup/collector-return?request_id=${requestId}&state=${state}`;
const finishPath = `/api/sinks/${sink.id}/collector-producers/${requestId}`;

function remember() {
  sessionStorage.setItem(storageKey, JSON.stringify({
    requestId, sinkId: sink.id, expectedRevision: sink.revision,
  }));
}

it("correlates both the request and single-use state with the sink in this tab", () => {
  const query = new URL(callback, location.origin).search;
  expect(collectorReturn(query, sessionStorage)).toBeUndefined();
  remember();
  expect(collectorReturn(query, sessionStorage)).toEqual({
    state, requestId, sinkId: sink.id, expectedRevision: sink.revision,
  });
  expect(collectorReturn(query + "&state=" + state, sessionStorage)).toBeUndefined();
  expect(collectorReturn(query.replace(requestId, sink.id), sessionStorage)).toBeUndefined();
  expect(collectorReturn(query.replace(state, sink.id), sessionStorage)).toBeUndefined();
});

it("uses the authorized Workload from the receipt in stock Collector config and consumes the callback", async () => {
  const next = { ...sink, revision: "2", allowedProducerIds: ["work_previous", "work_from_spiral"] };
  const app = fixture(signedIn, async (input) => {
    const { pathname } = new URL(String(input));
    if (pathname === finishPath) {
      return Response.json({ sink: next, workloadId: "work_from_spiral" });
    }
    if (pathname === `/api/sinks/${sink.id}`) return Response.json(next);
    if (pathname === "/api/sinks/list") return Response.json({ sinks: [next] });
    return platformResponse(input);
  });
  remember();
  window.history.replaceState(null, "", callback);
  show(app.runtime);
  await screen.findByRole("heading", { name: "Collector setup" });
  const call = app.request.mock.calls.find(([input]) => new URL(String(input)).pathname === finishPath);
  expect(call?.[1]?.method).toBe("PUT");
  expect(JSON.parse(String(call?.[1]?.body))).toEqual({ expectedRevision: sink.revision });
  expect(new Headers(call?.[1]?.headers).get("authorization")).toBe("Bearer delegated-user-token");
  const config = document.querySelector(".collector-setup pre.collector-config")!.textContent!;
  expect(config).toContain('client_id: "work_from_spiral"');
  expect(config).toContain(`resource: ["https://ingest.example/sinks/${sink.id}"]`);
  expect(sessionStorage.getItem(storageKey)).toBeNull();
  expect(location.search).toBe("");
});

it("rejects an uncorrelated callback before contacting the sink API", async () => {
  const app = fixture(signedIn);
  remember();
  window.history.replaceState(null, "", callback.replace(requestId, sink.id));
  show(app.runtime);
  await screen.findByText("This Workload setup could not be matched");
  expect(app.request.mock.calls.some(([input]) => String(input).includes("/collector-producers/"))).toBe(false);
});

it("uses a fresh callback state to request Spiral setup and keeps manual setup available", async () => {
  const startPath = `/api/sinks/${sink.id}/collector-producers`;
  const app = fixture(signedIn, async (input) => {
    const { pathname } = new URL(String(input));
    if (pathname === startPath) return new Response(null, { status: 503 });
    if (pathname === `/api/sinks/${sink.id}`) return Response.json(sink);
    if (pathname === "/api/sinks/list") return Response.json({ sinks: [sink] });
    return platformResponse(input);
  });
  window.history.replaceState(null, "", `/explore/${sink.id}/manage/collector`);
  show(app.runtime);
  fireEvent.click(await screen.findByRole("button", { name: "Configure Workload in Spiral" }));
  await screen.findByText("Could not start Workload setup");
  const call = app.request.mock.calls.find(([input]) => new URL(String(input)).pathname === startPath);
  expect(call?.[1]?.method).toBe("POST");
  expect(JSON.parse(String(call?.[1]?.body))).toEqual({ state: expect.stringMatching(/^[0-9a-f-]{36}$/) });
  expect(screen.getByRole("button", { name: "Copy audience" })).toBeTruthy();
});
