// @vitest-environment jsdom
import {
  act,
  fireEvent,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import type { Objects } from "@o11y/api";
import { duration, traceId } from "./traces.tsx";
import {
  deferred,
  fixture,
  logResponse,
  platformResponse,
  resetRuntimeFixtures,
  row,
  show,
  openSinkView,
  signedIn,
  sink,
} from "./test-support.tsx";

afterEach(resetRuntimeFixtures);
const id = "0123456789abcdef0123456789abcdef";
const traceSink: Objects.O11ySink = {
  ...sink,
  traces: {
    tableId: "00000000-0000-4000-8000-000000000004",
    binding: { ...sink.logsBinding, path: "spans" },
  },
};
const span: Objects.O11ySpanRow = {
  traceId: id,
  spanId: "0123456789abcdef",
  parentSpanId: "1123456789abcdef",
  startTimeUnixNano: "1700000000000000001",
  endTimeUnixNano: "1700000000001234568",
  ingestedAtUnixNano: "1700000000002345678",
  name: "POST /pay",
  serviceName: "checkout",
  kind: 2,
  statusCode: 2,
  statusMessage: "declined",
  flags: 1,
};
const response = {
  tableId: traceSink.traces!.tableId,
  versionId: "00000000-0000-4000-8000-000000000005",
  order: "stored",
  spans: [span],
  truncation: "spans",
};
async function withSink(input: RequestInfo | URL, enabled = true) {
  const path = new URL(String(input)).pathname;
  const current = enabled ? traceSink : sink;
  if (path === "/api/sinks/list") return Response.json({ sinks: [current] });
  if (path === `/api/sinks/${sink.id}`) return Response.json(current);
  if (path.endsWith("/logs/search"))
    return Response.json(
      logResponse([{ ...row("correlated log"), traceId: id }]),
    );
  return platformResponse(input);
}
it("opens a correlated trace through the generated delegated API and displays missing parents and bounds", async () => {
  const f = fixture(signedIn, async (input) =>
    String(input).endsWith("/traces/lookup")
      ? Response.json(response)
      : withSink(input),
  );
  show(f.runtime);
  await screen.findByText("correlated log");
  fireEvent.click(screen.getByRole("button", { name: /^Inspect log row 1:/ }));
  fireEvent.click(screen.getByRole("button", { name: `Open trace ${id}` }));
  await screen.findByText("POST /pay");
  const storedSpans = screen.getByRole("table", {
    name: /Spans for the selected trace/,
  });
  expect(within(storedSpans).getByText("1.234567 ms")).toBeTruthy();
  expect(screen.getByRole("heading", { name: "Trace waterfall" })).toBeTruthy();
  expect(within(storedSpans).getByText(span.startTimeUnixNano)).toBeTruthy();
  expect(screen.getByText("Parent outside these results")).toBeTruthy();
  expect(screen.getByText(/The span limit was reached/)).toBeTruthy();
  expect(screen.getByText(/Late spans may arrive/)).toBeTruthy();
  const call = f.request.mock.calls.find(([input]) =>
    String(input).endsWith("/traces/lookup"),
  )!;
  expect(JSON.parse(String(call[1]?.body))).toEqual({
    traceId: id,
    limit: 200,
  });
  expect(new Headers(call[1]?.headers).get("authorization")).toBe(
    "Bearer delegated-user-token",
  );
  const other = "1123456789abcdef0123456789abcdef";
  fireEvent.change(screen.getByLabelText("Trace ID"), {
    target: { value: other },
  });
  fireEvent.click(screen.getByRole("button", { name: "Find trace" }));
  await waitFor(() =>
    expect(
      f.request.mock.calls.filter(([input]) =>
        String(input).endsWith("/traces/lookup"),
      ),
    ).toHaveLength(2),
  );
  // A repeated log click is a new navigation even after the explorer changed internally.
  await openSinkView("Logs");
  fireEvent.click(screen.getByRole("button", { name: `Open trace ${id}` }));
  await waitFor(() =>
    expect(
      f.request.mock.calls.filter(([input]) =>
        String(input).endsWith("/traces/lookup"),
      ),
    ).toHaveLength(3),
  );
  const lookups = f.request.mock.calls.filter(([input]) =>
    String(input).endsWith("/traces/lookup"),
  );
  expect(
    lookups.map(([, init]) => JSON.parse(String(init?.body)).traceId),
  ).toEqual([id, other, id]);
  // An unsaved invalid edit must not affect navigation from an existing span.
  fireEvent.change(screen.getByLabelText("Span limit"), {
    target: { value: "1001" },
  });
  fireEvent.click(screen.getByRole("button", { name: id }));
  expect(
    f.request.mock.calls.some(([, init]) =>
      String(init?.body).includes('"limit":1001'),
    ),
  ).toBe(false);
});
it("rejects invalid trace IDs without calling the API", async () => {
  const f = fixture(signedIn, (input) => withSink(input));
  show(f.runtime);
  await openSinkView("Traces");
  await screen.findByLabelText("Trace search");
  fireEvent.change(screen.getByLabelText("Trace search"), {
    target: { value: "id" },
  });
  fireEvent.change(screen.getByLabelText("Trace ID"), {
    target: { value: "0".repeat(32) },
  });
  fireEvent.click(screen.getByRole("button", { name: "Find trace" }));
  await screen.findByText(/Enter a nonzero trace ID/);
  expect(
    f.request.mock.calls.some(([input]) =>
      String(input).endsWith("/traces/lookup"),
    ),
  ).toBe(false);
});
it("enables traces with the current sink revision and updates the explorer", async () => {
  let enabled = false;
  const f = fixture(signedIn, async (input, init) => {
    if (String(input).endsWith(`/sinks/${sink.id}/traces`)) {
      expect(init?.method).toBe("PUT");
      expect(JSON.parse(String(init?.body))).toEqual({ expectedRevision: "1" });
      enabled = true;
      return Response.json({ ...traceSink, revision: "2" });
    }
    return withSink(input, enabled);
  });
  show(f.runtime);
  await openSinkView("Traces");
  await screen.findByRole("heading", { name: "Traces are not enabled" });
  fireEvent.click(screen.getByRole("button", { name: "Manage sink" }));
  await screen.findByRole("button", { name: "Enable traces" });
  expect(screen.queryByText("Explore traces")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Enable traces" }));
  await waitFor(() =>
    expect(screen.queryByRole("button", { name: "Enable traces" })).toBeNull(),
  );
  await openSinkView("Traces");
  await screen.findByRole("heading", { name: "Explore traces" });
  expect(screen.queryByRole("button", { name: "Enable traces" })).toBeNull();
});
it("aborts trace requests and removes spans when the delegated session changes", async () => {
  const pending = deferred<Response>();
  let signal: AbortSignal | null | undefined;
  const f = fixture(signedIn, async (input, init) => {
    if (String(input).endsWith("/traces/search")) {
      signal = init?.signal;
      return pending.promise;
    }
    return withSink(input);
  });
  show(f.runtime);
  await openSinkView("Traces");
  await screen.findByRole("button", { name: "Search spans" });
  fireEvent.click(screen.getByRole("button", { name: "Search spans" }));
  await waitFor(() => expect(signal).toBeDefined());
  act(() => f.emit({ status: "signed-out" }));
  expect(signal!.aborted).toBe(true);
  await act(async () => {
    pending.resolve(Response.json(response));
    await pending.promise;
  });
  expect(screen.queryByText("POST /pay")).toBeNull();
  expect(screen.queryByRole("heading", { name: "Explore traces" })).toBeNull();
});
it("preserves nanosecond duration arithmetic and normalizes only valid nonzero IDs", () => {
  expect(duration("18446744073700000000", "18446744073700000001")).toBe(
    "0.000001 ms",
  );
  expect(duration("2", "1")).toBe("Invalid duration");
  expect(traceId(` ${id.toUpperCase()} `)).toBe(id);
  for (const value of ["0".repeat(32), "f".repeat(31), "g".repeat(32)])
    expect(() => traceId(value)).toThrow();
});

it("shows unknown protocol status codes without labelling them unset", async () => {
  const f = fixture(signedIn, async (input) =>
    String(input).endsWith("/traces/search")
      ? Response.json({
          ...response,
          spans: [{ ...span, statusCode: 99, statusMessage: "" }],
        })
      : withSink(input),
  );
  show(f.runtime);
  await openSinkView("Traces");
  await screen.findByRole("button", { name: "Search spans" });
  fireEvent.click(screen.getByRole("button", { name: "Search spans" }));
  await screen.findByText("Unknown (99)");
});

it("keeps window results table-only and waterfall paging does not request more data", async () => {
  const spans = Array.from({ length: 101 }, (_, index) => ({
    ...span,
    spanId: (index + 1).toString(16).padStart(16, "0"),
    parentSpanId: "",
    name: `page span ${index + 1}`,
  }));
  const f = fixture(signedIn, async (input) =>
    String(input).endsWith("/traces/lookup") ||
    String(input).endsWith("/traces/search")
      ? Response.json({ ...response, spans, truncation: undefined })
      : withSink(input),
  );
  show(f.runtime);
  await openSinkView("Traces");
  await screen.findByLabelText("Trace search");
  fireEvent.change(screen.getByLabelText("Trace search"), {
    target: { value: "id" },
  });
  fireEvent.change(screen.getByLabelText("Trace ID"), {
    target: { value: id },
  });
  fireEvent.click(screen.getByRole("button", { name: "Find trace" }));
  await screen.findByRole("heading", { name: "Trace waterfall" });
  fireEvent.click(screen.getByRole("button", { name: "Next waterfall page" }));
  expect(screen.getByText(/Waterfall rows 101–101 of 101/)).toBeTruthy();
  expect(
    f.request.mock.calls.filter(([input]) =>
      String(input).endsWith("/traces/lookup"),
    ),
  ).toHaveLength(1);
  fireEvent.change(screen.getByLabelText("Trace search"), {
    target: { value: "window" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Search spans" }));
  await waitFor(() =>
    expect(
      screen.queryByRole("heading", { name: "Trace waterfall" }),
    ).toBeNull(),
  );
  expect(
    await screen.findByRole("table", { name: /Matching spans/ }),
  ).toBeTruthy();
});
