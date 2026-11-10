// @vitest-environment jsdom
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { focusManager, onlineManager } from "@tanstack/react-query";
import type { Objects } from "@o11y/api";
import {
  deferred,
  fixture,
  logResponse,
  platformResponse,
  resetRuntimeFixtures,
  row,
  selectSink,
  show,
  openSinkView,
  signedIn,
  sink,
  openSinkMenu,
} from "./test-support.tsx";
const trace = "1234567890abcdef1234567890abcdef",
  spanId = "1234567890abcdef";
const tracedSink: Objects.O11ySink = {
  ...sink,
  traces: {
    tableId: "00000000-0000-4000-8000-000000000009",
    binding: { ...sink.logsBinding, path: "spans" },
  },
};
function span(
  overrides: Partial<Objects.O11ySpanRow> = {},
): Objects.O11ySpanRow {
  return {
    traceId: trace,
    spanId,
    parentSpanId: "",
    name: "checkout call",
    serviceName: " checkout ",
    startTimeUnixNano: "1700000000000000001",
    endTimeUnixNano: "1700000000000000009",
    ingestedAtUnixNano: "1",
    kind: 1,
    flags: 0,
    ...overrides,
  };
}
function traceResponse(spans = [span()]) {
  return {
    tableId: tracedSink.traces!.tableId,
    versionId: "00000000-0000-4000-8000-000000000010",
    order: "stored",
    spans,
    truncation: "spans",
  };
}
async function base(input: RequestInfo | URL) {
  const path = new URL(String(input)).pathname;
  if (path === "/api/sinks/list") return Response.json({ sinks: [tracedSink] });
  if (path === `/api/sinks/${sink.id}`) return Response.json(tracedSink);
  return platformResponse(input);
}
afterEach(() => {
  resetRuntimeFixtures();
  focusManager.setFocused(undefined);
  onlineManager.setOnline(true);
});
async function lookup() {
  await openSinkView("Traces");
  await screen.findByLabelText("Trace ID");
  fireEvent.change(screen.getByLabelText("Trace ID"), {
    target: { value: trace },
  });
  fireEvent.click(screen.getByRole("button", { name: "Find trace" }));
  await screen.findByRole("button", { name: "Logs for trace" });
}
function body(call: readonly [RequestInfo | URL, RequestInit?]) {
  return JSON.parse(String(call[1]?.body));
}
function logCalls(f: ReturnType<typeof fixture>) {
  return f.request.mock.calls.filter(([input]) =>
    String(input).endsWith("/logs/search"),
  );
}

it("navigates across services with exact span-derived time and fresh repeated reads, resetting hiding filters", async () => {
  const f = fixture(signedIn, async (input, init) =>
    String(input).endsWith("/traces/lookup")
      ? Response.json(
          traceResponse([
            span(),
            span({
              spanId: "f".repeat(16),
              serviceName: "payments",
              startTimeUnixNano: "1700000000000000000",
              endTimeUnixNano: "1700000000000000011",
            }),
          ]),
        )
      : String(input).endsWith("/logs/search")
        ? Response.json(
            logResponse([
              row(
                JSON.parse(String(init?.body)).traceId
                  ? "trace logs"
                  : "initial logs",
              ),
            ]),
          )
        : base(input),
  );
  show(f.runtime);
  await screen.findByText("initial logs");
  fireEvent.change(screen.getByLabelText("Body contains"), {
    target: { value: "old hiding filter" },
  });
  fireEvent.change(screen.getByLabelText("Minimum severity"), {
    target: { value: "17" },
  });
  fireEvent.change(screen.getByLabelText("Row limit"), {
    target: { value: "5" },
  });
  await lookup();
  fireEvent.click(screen.getByRole("button", { name: "Logs for trace" }));
  await screen.findByText("trace logs");
  const call = logCalls(f).at(-1)!;
  expect(body(call)).toEqual({
    traceId: trace,
    startTimeUnixNano: "1699999940000000000",
    endTimeUnixNano: "1700000060000000011",
    limit: 2_000,
  });
  expect(new Headers(call[1]?.headers).get("authorization")).toBe(
    "Bearer delegated-user-token",
  );
  expect(new URL(String(call[0])).pathname).toBe(
    `/api/sinks/${sink.id}/logs/search`,
  );
  expect(
    (screen.getByLabelText("Body contains") as HTMLInputElement).value,
  ).toBe("");
  expect(
    (screen.getByLabelText("Minimum severity") as HTMLSelectElement).value,
  ).toBe("0");
  expect(
    screen.getByText(/Trace results were limited; this window/),
  ).toBeTruthy();
  const count = logCalls(f).length;
  await openSinkView("Traces");
  fireEvent.click(screen.getByRole("button", { name: "Logs for trace" }));
  await waitFor(() => expect(logCalls(f)).toHaveLength(count + 1));
  const lookups = f.request.mock.calls.filter(([input]) =>
    String(input).endsWith("/traces/lookup"),
  ).length;
  await act(async () => {
    focusManager.setFocused(false);
    focusManager.setFocused(true);
    onlineManager.setOnline(false);
    onlineManager.setOnline(true);
    await new Promise((resolve) => setTimeout(resolve, 30));
  });
  expect(logCalls(f)).toHaveLength(count + 1);
  expect(
    f.request.mock.calls.filter(([input]) =>
      String(input).endsWith("/traces/lookup"),
    ),
  ).toHaveLength(lookups);
});
it("preserves exact whitespace and present-empty span service constraints with a deliberate all-services escape", async () => {
  let empty = false;
  const f = fixture(signedIn, async (input) =>
    String(input).endsWith("/traces/lookup")
      ? Response.json(
          traceResponse([
            span({
              serviceName: empty ? "" : " checkout ",
              name: empty ? "empty service span" : "checkout call",
            }),
          ]),
        )
      : String(input).endsWith("/logs/search")
        ? Response.json(logResponse())
        : base(input),
  );
  show(f.runtime);
  await lookup();
  fireEvent.click(screen.getByText("Span identifiers"));
  fireEvent.click(
    screen.getByRole("button", { name: `Logs for span ${spanId}` }),
  );
  await waitFor(() =>
    expect(body(logCalls(f).at(-1)!)).toMatchObject({
      traceId: trace,
      spanId,
      serviceName: " checkout ",
      startTimeUnixNano: "1699999940000000001",
      endTimeUnixNano: "1700000060000000009",
    }),
  );
  empty = true;
  await openSinkView("Traces");
  fireEvent.click(screen.getByRole("button", { name: "Find trace" }));
  await screen.findByText("empty service span");
  const identifiers = screen.getByText("Span identifiers");
  if (!identifiers.closest("details")!.open) fireEvent.click(identifiers);
  fireEvent.click(
    screen.getByRole("button", { name: `Logs for span ${spanId}` }),
  );
  await waitFor(() =>
    expect(body(logCalls(f).at(-1)!)).toMatchObject({
      traceId: trace,
      spanId,
      serviceName: "",
    }),
  );
  expect(
    screen.getByPlaceholderText("Exact empty service name"),
  ).toBeTruthy();
  fireEvent.click(
    screen.getByRole("button", { name: "Remove service.name filter" }),
  );
  fireEvent.click(screen.getByRole("button", { name: "Search logs" }));
  await waitFor(() =>
    expect(body(logCalls(f).at(-1)!)).not.toHaveProperty("serviceName"),
  );
  expect(
    screen.queryByRole("button", { name: "Remove service.name filter" }),
  ).toBeNull();
});
it("retires correlated reads on edits, validates IDs and clears fixed windows back to presets", async () => {
  const late = deferred<Response>();
  let signal: AbortSignal | undefined;
  const f = fixture(signedIn, async (input, init) => {
    if (String(input).endsWith("/traces/lookup"))
      return Response.json(traceResponse());
    if (String(input).endsWith("/logs/search")) {
      const request = JSON.parse(String(init?.body));
      if (request.traceId && !request.bodyContains) {
        signal = init?.signal ?? undefined;
        return late.promise;
      }
      return Response.json(
        logResponse([
          row(request.bodyContains ? "new context logs" : "preset logs"),
        ]),
      );
    }
    return base(input);
  });
  show(f.runtime);
  await lookup();
  fireEvent.click(screen.getByRole("button", { name: "Logs for trace" }));
  await waitFor(() => expect(signal).toBeDefined());
  fireEvent.change(screen.getByLabelText("Body contains"), {
    target: { value: "new" },
  });
  expect(signal!.aborted).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "Search logs" }));
  await screen.findByText("new context logs");
  await act(async () => {
    late.resolve(Response.json(logResponse([row("retired context logs")])));
    await late.promise;
  });
  expect(screen.queryByText("retired context logs")).toBeNull();
  const before = logCalls(f).length;
  fireEvent.change(screen.getByLabelText("Log trace ID"), {
    target: { value: "" },
  });
  fireEvent.change(screen.getByLabelText("Log span ID"), {
    target: { value: spanId },
  });
  fireEvent.click(screen.getByRole("button", { name: "Search logs" }));
  await screen.findByText("A span ID requires a trace ID.");
  expect(logCalls(f)).toHaveLength(before);
  fireEvent.click(
    screen.getByRole("button", { name: "Clear correlation and use presets" }),
  );
  expect(
    (screen.getByLabelText("Time window") as HTMLSelectElement).value,
  ).toBe("60");
  expect(
    (screen.getByLabelText("Log trace ID") as HTMLInputElement).value,
  ).toBe("");
  expect(screen.queryByText("Correlation time window")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Search logs" }));
  await screen.findByText("preset logs");
  expect(body(logCalls(f).at(-1)!)).not.toHaveProperty("traceId");
});
it("does not navigate unsupported MAX timestamps and forwards manually entered normalized exact IDs", async () => {
  const f = fixture(signedIn, async (input) =>
    String(input).endsWith("/traces/lookup")
      ? Response.json(
          traceResponse([span({ endTimeUnixNano: "18446744073709551615" })]),
        )
      : String(input).endsWith("/logs/search")
        ? Response.json(logResponse())
        : base(input),
  );
  show(f.runtime);
  await lookup();
  expect(
    (
      screen.getByRole("button", {
        name: "Logs for trace",
      }) as HTMLButtonElement
    ).disabled,
  ).toBe(true);
  expect(
    screen.getAllByText(/This selection reaches the maximum uint64 timestamp/)
      .length,
  ).toBeTruthy();
  const before = logCalls(f).length;
  fireEvent.click(screen.getByRole("button", { name: "Logs for trace" }));
  expect(logCalls(f)).toHaveLength(before);
  await openSinkView("Logs");
  fireEvent.click(
    within(document.querySelector<HTMLElement>(".log-explorer")!).getByText(
      "Filter",
    ),
  );
  fireEvent.change(screen.getByLabelText("Log trace ID"), {
    target: { value: trace.toUpperCase() },
  });
  fireEvent.change(screen.getByLabelText("Log span ID"), {
    target: { value: spanId.toUpperCase() },
  });
  fireEvent.change(screen.getByLabelText("Service name"), {
    target: { value: " exact " },
  });
  fireEvent.click(screen.getByRole("button", { name: "Search logs" }));
  await waitFor(() =>
    expect(body(logCalls(f).at(-1)!)).toMatchObject({
      traceId: trace,
      spanId,
      serviceName: " exact ",
    }),
  );
});

it("cancels pending correlated logs and removes correlation context on delegated session change", async () => {
  const pending = deferred<Response>();
  let signal: AbortSignal | undefined;
  const f = fixture(signedIn, async (input, init) => {
    if (String(input).endsWith("/traces/lookup"))
      return Response.json(traceResponse());
    if (String(input).endsWith("/logs/search")) {
      if (JSON.parse(String(init?.body)).traceId) {
        signal = init?.signal ?? undefined;
        return pending.promise;
      }
      return Response.json(logResponse());
    }
    return base(input);
  });
  show(f.runtime);
  await lookup();
  fireEvent.click(screen.getByRole("button", { name: "Logs for trace" }));
  await waitFor(() => expect(signal).toBeDefined());
  act(() => f.emit({ status: "signed-out" }));
  expect(signal!.aborted).toBe(true);
  expect(screen.queryByText("Correlation time window")).toBeNull();
  await act(async () => {
    pending.resolve(
      Response.json(logResponse([row("retired delegated logs")])),
    );
    await pending.promise;
  });
  expect(screen.queryByText("retired delegated logs")).toBeNull();
  expect(screen.queryByRole("heading", { name: "Explore logs" })).toBeNull();
});

it.each([
  ["clear", "switch sinks"],
  ["clear", "cancel creation"],
  ["edit", "switch sinks"],
  ["edit", "cancel creation"],
  ["leave", "switch sinks"],
  ["leave", "cancel creation"],
] as const)(
  "does not resurrect correlation after %s and %s",
  async (retire, remount) => {
    const other = {
      ...tracedSink,
      id: "00000000-0000-4000-8000-000000000099",
      name: "Other sink",
    };
    const f = fixture(signedIn, async (input) => {
      const path = new URL(String(input)).pathname;
      if (path === "/api/sinks/list")
        return Response.json({ sinks: [tracedSink, other] });
      if (path === `/api/sinks/${other.id}`) return Response.json(other);
      if (path.endsWith("/traces/lookup"))
        return Response.json(traceResponse());
      if (path.endsWith("/logs/search")) return Response.json(logResponse());
      return base(input);
    });
    show(f.runtime);
    await lookup();
    fireEvent.click(screen.getByRole("button", { name: "Logs for trace" }));
    await waitFor(() =>
      expect(body(logCalls(f).at(-1)!)).toHaveProperty("traceId", trace),
    );
    const correlatedCount = logCalls(f).length;
    if (retire === "clear") {
      fireEvent.click(
        screen.getByRole("button", {
          name: "Clear correlation and use presets",
        }),
      );
      expect(screen.queryByText("Correlation time window")).toBeNull();
    } else if (retire === "edit") {
      fireEvent.change(screen.getByLabelText("Body contains"), {
        target: { value: "edited draft" },
      });
      expect(screen.getByText("Correlation time window")).toBeTruthy();
    }
    // Clearing or editing runs one search for the preset or edited filters; leaving runs none.
    const searched = retire === "leave" ? 0 : 1;
    await waitFor(() =>
      expect(logCalls(f)).toHaveLength(correlatedCount + searched),
    );
    if (retire === "clear")
      expect(body(logCalls(f).at(-1)!)).not.toHaveProperty("traceId");
    if (retire === "edit")
      expect(body(logCalls(f).at(-1)!)).toMatchObject({
        traceId: trace,
        bodyContains: "edited draft",
      });
    const retiredCount = logCalls(f).length;
    if (remount === "switch sinks") {
      await selectSink(other.id);
      await screen.findByRole("heading", { name: "Explore logs" });
      await selectSink(sink.id);
    } else {
      fireEvent.click(
        within(await openSinkMenu()).getByRole("menuitem", { name: "New sink" }),
      );
      await screen.findByRole("button", { name: "Create sink" });
      fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
      await openSinkView("Logs");
    }
    await screen.findByRole("heading", { name: "Explore logs" });
    await waitFor(() =>
      expect(logCalls(f).length).toBe(
        retiredCount + (remount === "switch sinks" ? 2 : 1),
      ),
    );
    const request = body(logCalls(f).at(-1)!);
    expect(request).not.toHaveProperty("traceId");
    expect(request).not.toHaveProperty("spanId");
    expect(request).not.toHaveProperty("bodyContains");
    expect(request.startTimeUnixNano).not.toBe("1699999940000000001");
    expect(screen.queryByText("Correlation time window")).toBeNull();
    expect(
      (screen.getByLabelText("Log trace ID") as HTMLInputElement).value,
    ).toBe("");
    expect(
      (screen.getByLabelText("Time window") as HTMLSelectElement).value,
    ).toBe("60");
    expect(logCalls(f).filter((call) => body(call).traceId)).toHaveLength(
      retire === "edit" ? 2 : 1,
    );
  },
);

it("preserves exact whitespace in trace window service requests", async () => {
  const f = fixture(signedIn, async (input) =>
    String(input).endsWith("/traces/search")
      ? Response.json(traceResponse([]))
      : String(input).endsWith("/logs/search")
        ? Response.json(logResponse())
        : base(input),
  );
  show(f.runtime);
  await openSinkView("Traces");
  await screen.findByLabelText("Trace service name");
  fireEvent.change(screen.getByLabelText("Trace service name"), {
    target: { value: "   " },
  });
  fireEvent.click(screen.getByRole("button", { name: "Search spans" }));
  await waitFor(() =>
    expect(
      f.request.mock.calls.filter(([input]) =>
        String(input).endsWith("/traces/search"),
      ),
    ).toHaveLength(1),
  );
  const request = f.request.mock.calls.find(([input]) =>
    String(input).endsWith("/traces/search"),
  )!;
  expect(body(request)).toHaveProperty("serviceName", "   ");
});
