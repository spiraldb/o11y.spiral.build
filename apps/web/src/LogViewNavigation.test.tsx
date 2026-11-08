// @vitest-environment jsdom
import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { focusManager } from "@tanstack/react-query";
import { initialFilters } from "./logs.tsx";
import { exportLogView, MAX_LOG_VIEW_BYTES } from "./log-view.ts";
import {
  deferred,
  fixture,
  logResponse,
  platformResponse,
  resetRuntimeFixtures,
  row,
  show,
  signedIn,
  sink,
} from "./test-support.tsx";
const traceId = "1234567890abcdef1234567890abcdef";
const other = {
  ...sink,
  id: "00000000-0000-4000-8000-000000000099",
  name: "Other sink",
};
async function base(input: RequestInfo | URL) {
  const path = new URL(String(input)).pathname;
  if (path === "/api/sinks/list")
    return Response.json({ sinks: [sink, other] });
  if (path === `/api/sinks/${sink.id}`) return Response.json(sink);
  if (path === `/api/sinks/${other.id}`) return Response.json(other);
  if (path.endsWith("/logs/search"))
    return Response.json(logResponse([row("current rows")]));
  return platformResponse(input);
}
function file(json: string, read = vi.fn(async () => json)) {
  const value = new File([json], "log-view.json", { type: "application/json" });
  Object.defineProperty(value, "text", { value: read });
  return { value, read };
}
function upload(value: File) {
  fireEvent.change(screen.getByLabelText("Import view"), {
    target: { files: [value] },
  });
}
function calls(f: ReturnType<typeof fixture>) {
  return f.request.mock.calls.filter(([input]) =>
    String(input).endsWith("/logs/search"),
  );
}
function request(f: ReturnType<typeof fixture>) {
  return JSON.parse(String(calls(f).at(-1)![1]?.body));
}
async function open() {
  await screen.findByText("current rows");
  fireEvent.click(screen.getByText("Save or load view"));
}
afterEach(() => {
  resetRuntimeFixtures();
  focusManager.setFocused(undefined);
});

it("imports relative filters without querying, preserves exact empty service, and reevaluates time only on Search", async () => {
  const f = fixture(signedIn, base);
  show(f.runtime);
  await open();
  const count = calls(f).length;
  upload(
    file(
      exportLogView(sink.id, {
        ...initialFilters,
        minutes: "15",
        service: "",
        traceId,
        body: "saved literal",
      }),
    ).value,
  );
  await screen.findByText(/View imported/);
  expect(calls(f)).toHaveLength(count);
  expect(screen.queryByText("current rows")).toBeNull();
  expect(
    (screen.getByLabelText("Time window") as HTMLSelectElement).value,
  ).toBe("15");
  expect(
    screen.getByText("Exact empty service name is selected."),
  ).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Search logs" }));
  await waitFor(() => expect(calls(f)).toHaveLength(count + 1));
  expect(request(f)).toMatchObject({
    serviceName: "",
    traceId,
    bodyContains: "saved literal",
  });
  expect(
    BigInt(request(f).endTimeUnixNano) - BigInt(request(f).startTimeUnixNano),
  ).toBe(900_000_000_000n);
  expect(BigInt(request(f).endTimeUnixNano) / 1_000_000n).toBeGreaterThan(
    BigInt(Date.now() - 5000),
  );
  expect(new Headers(calls(f).at(-1)![1]?.headers).get("authorization")).toBe(
    "Bearer delegated-user-token",
  );
});

it("imports fixed exact bounds as a draft, aborting an old query and ignoring its late rows", async () => {
  const late = deferred<Response>();
  let signal: AbortSignal | undefined;
  const f = fixture(signedIn, async (input, init) => {
    if (
      String(input).endsWith("/logs/search") &&
      !JSON.parse(String(init?.body)).traceId
    ) {
      signal = init?.signal ?? undefined;
      return late.promise;
    }
    return base(input);
  });
  show(f.runtime);
  await screen.findByLabelText("Import view");
  upload(
    file(
      exportLogView(
        sink.id,
        { ...initialFilters, traceId, service: " exact " },
        {
          startTimeUnixNano: "18446744073709551613",
          endTimeUnixNano: "18446744073709551615",
        },
      ),
    ).value,
  );
  await screen.findByText(/View imported/);
  expect(signal!.aborted).toBe(true);
  expect(calls(f)).toHaveLength(1);
  expect(screen.getByText("Imported time window")).toBeTruthy();
  expect(screen.getByText("18446744073709551613")).toBeTruthy();
  await act(async () => {
    late.resolve(Response.json(logResponse([row("retired rows")])));
    await late.promise;
  });
  expect(screen.queryByText("retired rows")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Search logs" }));
  await waitFor(() => expect(calls(f)).toHaveLength(2));
  expect(request(f)).toMatchObject({
    startTimeUnixNano: "18446744073709551613",
    endTimeUnixNano: "18446744073709551615",
    serviceName: " exact ",
    traceId,
  });
});

it("rejects oversized, malformed, unknown-field and other-sink files without reading oversized input or querying", async () => {
  const f = fixture(signedIn, base);
  show(f.runtime);
  await open();
  const large = file(" ".repeat(MAX_LOG_VIEW_BYTES + 1));
  upload(large.value);
  await screen.findByText(/128 KiB or smaller/);
  expect(large.read).not.toHaveBeenCalled();
  for (const json of [
    "{",
    JSON.stringify({
      ...JSON.parse(exportLogView(sink.id, initialFilters)),
      token: "not allowed",
    }),
    exportLogView(other.id, initialFilters),
  ]) {
    upload(file(json).value);
    await screen.findByText("Could not load or save view");
    await waitFor(() => expect(screen.queryByText(/View imported/)).toBeNull());
  }
  await screen.findByText(/different sink/);
  expect(calls(f)).toHaveLength(1);
  expect(
    (screen.getByLabelText("Body contains") as HTMLInputElement).value,
  ).toBe("");
});

it.each(["edit", "second import", "session", "sink"] as const)(
  "ignores a delayed file completion after %s",
  async (action) => {
    const f = fixture(signedIn, base);
    show(f.runtime);
    await open();
    const late = deferred<string>();
    upload(
      file(
        "pending",
        vi.fn(() => late.promise),
      ).value,
    );
    if (action === "edit")
      fireEvent.change(screen.getByLabelText("Body contains"), {
        target: { value: "new draft" },
      });
    if (action === "second import") {
      upload(
        file(exportLogView(sink.id, { ...initialFilters, body: "new import" }))
          .value,
      );
      await screen.findByText(/View imported/);
    }
    if (action === "session") act(() => f.emit({ status: "signed-out" }));
    if (action === "sink") {
      fireEvent.click(
        screen.getByRole("button", { name: /Other sink.*active/ }),
      );
      await screen.findByRole("heading", { name: "Other sink" });
    }
    await act(async () => {
      late.resolve(
        exportLogView(sink.id, {
          ...initialFilters,
          body: "retired import",
          traceId,
        }),
      );
      await late.promise;
    });
    if (action === "edit" || action === "second import")
      expect(
        (screen.getByLabelText("Body contains") as HTMLInputElement).value,
      ).toBe(action === "edit" ? "new draft" : "new import");
    if (action === "sink") {
      fireEvent.click(
        screen.getByRole("button", { name: /Production.*active/ }),
      );
      await screen.findByRole("heading", { name: "Production" });
      expect(
        (screen.getByLabelText("Body contains") as HTMLInputElement).value,
      ).toBe("");
    }
    if (action === "session")
      expect(screen.queryByLabelText("Import view")).toBeNull();
    expect(
      calls(f).every((call) => !JSON.parse(String(call[1]?.body)).traceId),
    ).toBe(true);
    expect(screen.queryByText("retired import")).toBeNull();
  },
);

it("drops imported state when current sink permission is lost and does not revive it after reopening", async () => {
  let denied = false;
  const f = fixture(signedIn, async (input) =>
    new URL(String(input)).pathname === `/api/sinks/${sink.id}` && denied
      ? new Response("not found", { status: 404 })
      : base(input),
  );
  show(f.runtime);
  await open();
  upload(
    file(
      exportLogView(sink.id, {
        ...initialFilters,
        body: "private saved filter",
        traceId,
      }),
    ).value,
  );
  await screen.findByText(/View imported/);
  denied = true;
  await act(async () => {
    focusManager.setFocused(false);
    focusManager.setFocused(true);
  });
  await screen.findByText("Could not open sink");
  expect(screen.queryByLabelText("Import view")).toBeNull();
  denied = false;
  fireEvent.click(screen.getByRole("button", { name: "Retry sink" }));
  await screen.findByLabelText("Import view");
  expect(
    (screen.getByLabelText("Body contains") as HTMLInputElement).value,
  ).toBe("");
  expect(
    (screen.getByLabelText("Log trace ID") as HTMLInputElement).value,
  ).toBe("");
  expect(
    calls(f).every((call) => !JSON.parse(String(call[1]?.body)).traceId),
  ).toBe(true);
});

it("downloads only a validated allowlisted view and refuses an invalid draft", async () => {
  const f = fixture(signedIn, base);
  show(f.runtime);
  await open();
  Object.defineProperty(URL, "createObjectURL", {
    configurable: true,
    writable: true,
    value: vi.fn(() => "blob:local-view"),
  });
  Object.defineProperty(URL, "revokeObjectURL", {
    configurable: true,
    writable: true,
    value: vi.fn(),
  });
  const click = vi
    .spyOn(HTMLAnchorElement.prototype, "click")
    .mockImplementation(() => {});
  fireEvent.change(screen.getByLabelText("Body contains"), {
    target: { value: "saved literal" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Export view" }));
  expect(click).toHaveBeenCalledOnce();
  const link = click.mock.instances[0] as HTMLAnchorElement;
  expect(link.download).toBe(`o11y-log-view-${sink.id}.json`);
  expect(link.href).toBe("blob:local-view");
  const blob = vi.mocked(URL.createObjectURL).mock.calls[0]![0] as Blob;
  const text = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = reject;
    reader.readAsText(blob);
  });
  expect(JSON.parse(text)).toEqual({
    schemaVersion: 2,
    sinkId: sink.id,
    filters: { minimumSeverity: 0, bodyContains: "saved literal", limit: 100 },
    time: { kind: "relative", minutes: 60 },
  });
  expect(text).not.toMatch(
    /delegated-user-token|apiUrl|authUrl|organizationId|userId|current rows/,
  );
  fireEvent.change(screen.getByLabelText("Row limit"), {
    target: { value: "0" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Export view" }));
  await screen.findByText("Could not load or save view");
  expect(click).toHaveBeenCalledOnce();
  expect(calls(f)).toHaveLength(1);
});
