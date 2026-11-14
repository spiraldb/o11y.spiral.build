// @vitest-environment jsdom
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import type { Objects } from "@o11y/api";
import {
  fixture,
  logResponse,
  platformResponse,
  resetRuntimeFixtures,
  row,
  show,
  signedIn,
  sink,
} from "./test-support.tsx";

afterEach(resetRuntimeFixtures);

const versionId = "00000000-0000-4000-8000-000000000005";
const id = "chat-123";
const trace = "0123456789abcdef0123456789abcdef";
const other = "1123456789abcdef0123456789abcdef";
const span: Objects.O11ySpanRow = {
  traceId: trace,
  spanId: "0123456789abcdef",
  parentSpanId: "",
  startTimeUnixNano: "1700000000000000001",
  endTimeUnixNano: "1700000000000000099",
  ingestedAtUnixNano: "1700000000000000999",
  name: "interaction",
  kind: 1,
  flags: 1,
};
const group = (
  conversationId: string,
  rows: string,
  lastSeenUnixNano: string,
) => ({ conversationId, rows, lastSeenUnixNano });
function start(traces = true) {
  const current = traces
    ? {
        ...sink,
        traces: {
          tableId: versionId,
          binding: { ...sink.logsBinding, path: "spans" },
        },
      }
    : sink;
  const f = fixture(signedIn, async (input, init) => {
    const path = new URL(String(input)).pathname;
    if (path.endsWith("/sinks/list"))
      return Response.json({ sinks: [current] });
    if (path.endsWith(sink.id)) return Response.json(current);
    if (path.endsWith("/conversations"))
      return Response.json({
        logs: {
          versionId,
          groups: [group("log-only", "1", "10"), group(id, "3", "30")],
          truncated: !traces,
        },
        spans: traces
          ? { versionId, groups: [group(id, "2", "40")], truncated: false }
          : null,
      });
    if (path.endsWith("/logs/search")) {
      const req = JSON.parse(String(init?.body));
      return Response.json(
        logResponse(
          req.traceId
            ? [{ ...row("linked by trace alone"), traceId: trace }]
            : [
                { ...row("untraced log", "7"), traceId: "" },
                { ...row("correlated log", "8"), traceId: trace },
                { ...row("second trace", "9"), traceId: other },
              ],
        ),
      );
    }
    if (path.endsWith("/logs/otlp"))
      return Response.json({ record: {}, resource: {}, scope: {} });
    if (path.endsWith("/traces/search") || path.endsWith("/traces/lookup"))
      return Response.json({
        tableId: versionId,
        versionId,
        order: "stored",
        spans: [
          span,
          {
            ...span,
            spanId: "1123456789abcdef",
            name: "tool",
            parentSpanId: span.spanId,
          },
        ],
      });
    return platformResponse(input);
  });
  window.history.replaceState(null, "", `/explore/${sink.id}/conversations`);
  show(f.runtime);
  return (suffix: string) =>
    f.request.mock.calls
      .filter(([input]) => String(input).endsWith(suffix))
      .map(([, init]) => JSON.parse(String(init?.body)));
}

it("groups both signals by chat and opens the underlying logs and trace", async () => {
  const calls = start();
  const chat = await screen.findByRole("button", { name: id });
  const list = screen.getByRole("table", {
    name: /Conversations in the selected/,
  });
  expect(within(list).getAllByRole("row")[1].textContent).toContain(id);
  expect(
    within(chat.closest("tr")!)
      .getAllByRole("cell")
      .slice(-2)
      .map((td) => td.textContent),
  ).toEqual(["2", "3"]);
  fireEvent.click(chat);
  await screen.findByRole("heading", { name: "Traces (2)" });
  await screen.findByRole("heading", { name: "Logs (3)" });
  expect(calls("/logs/search")).toContainEqual({
    ...calls("/conversations")[0],
    conversationId: id,
    limit: 200,
  });
  expect(calls("/traces/search")).toContainEqual({
    ...calls("/conversations")[0],
    conversationId: id,
    limit: 500,
  });
  expect(screen.getByText("Referenced by log")).toBeTruthy();
  expect(calls("/logs/otlp")).toHaveLength(0);
  fireEvent.click(screen.getByRole("button", { name: "untraced log" }));
  await waitFor(() =>
    expect(calls("/logs/otlp")[0]).toEqual({
      rowId: "7",
      versionId: logResponse().versionId,
      commitId: logResponse().commitId,
    }),
  );
  fireEvent.click(screen.getByRole("button", { name: trace }));
  await screen.findByRole("heading", { name: "Trace waterfall" });
  expect(calls("/traces/lookup")[0]).toMatchObject({ traceId: trace });
  fireEvent.click(screen.getByRole("link", { name: "Conversations" }));
  fireEvent.click(
    await screen.findByRole("button", { name: `Open logs for trace ${trace}` }),
  );
  await screen.findByText("linked by trace alone");
  expect(calls("/logs/search").at(-1)).toMatchObject({
    ...calls("/conversations")[0],
    traceId: trace,
  });
  expect(calls("/logs/search").at(-1)).not.toHaveProperty("conversationId");
});

it("accepts an unlisted exact ID for a historical UTC day on a logs-only sink", async () => {
  const calls = start(false);
  await screen.findByText(/Conversation groups were limited/);
  fireEvent.change(screen.getByLabelText("Conversation time window"), {
    target: { value: "0" },
  });
  fireEvent.change(screen.getByLabelText("Conversation date (UTC)"), {
    target: { value: "2024-01-15" },
  });
  fireEvent.change(screen.getByLabelText("Conversation ID"), {
    target: { value: "literal.%/id" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Find conversation" }));
  await screen.findByRole("heading", { name: "Logs (3)" });
  expect(calls("/logs/search")[0]).toEqual({
    conversationId: "literal.%/id",
    limit: 200,
    startTimeUnixNano: "1705276800000000000",
    endTimeUnixNano: "1705363200000000000",
  });
  expect(calls("/traces/search")).toHaveLength(0);
});
