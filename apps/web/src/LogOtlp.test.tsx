// @vitest-environment jsdom
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { focusManager, onlineManager } from "@tanstack/react-query";
import type { Objects } from "@o11y/api";
import { afterEach, expect, it, vi } from "vitest";

import {
  deferred,
  fixture,
  logResponse,
  openSinkView,
  platformResponse,
  resetRuntimeFixtures,
  row,
  show,
  signedIn,
  sink,
} from "./test-support.tsx";

const first = row("same preview", "42");
const second = row("same preview", "18446744073709551615");
const snapshot = logResponse([first, second]);
const otlp: Objects.O11yGetLogOtlpResponse = {
  record: {
    body: {
      arrayValue: {
        values: [
          { intValue: "9223372036854775807" },
          { kvlistValue: { values: [{ key: "nested", value: { boolValue: false } }] } },
          { bytesValue: "AP8=" },
        ],
      },
    },
    attributes: [{ key: "empty string", value: { stringValue: "" } }],
    timeUnixNano: "18446744073709551615",
  },
  resource: {},
  scopeSchemaUrl: "",
  resourceSchemaUrl: "https://example.com/schema/1",
};

function setup(onOtlp: (init?: RequestInit) => Promise<Response> | Response) {
  const f = fixture(signedIn, async (input, init) => {
    const path = new URL(String(input)).pathname;
    if (path === "/api/sinks/list") return Response.json({ sinks: [sink] });
    if (path === `/api/sinks/${sink.id}`) return Response.json(sink);
    if (path === `/api/sinks/${sink.id}/logs/search`) return Response.json(snapshot);
    if (path === `/api/sinks/${sink.id}/logs/otlp`) return onOtlp(init);
    return platformResponse(input);
  });
  show(f.runtime);
  return f;
}

async function selectRow(index: number) {
  fireEvent.click(await screen.findByRole("button", {
    name: new RegExp(`^Inspect log row ${index}:`),
  }));
}

function openOtlp() {
  fireEvent.click(screen.getByRole("tab", { name: "OTLP" }));
}

afterEach(() => {
  resetRuntimeFixtures();
  focusManager.setFocused(undefined);
  onlineManager.setOnline(true);
});

it("loads the selected committed row only when its OTLP tab is activated", async () => {
  const load = vi.fn(() => Response.json(otlp));
  const f = setup(load);
  await selectRow(2);
  const summary = screen.getByRole("tab", { name: "Summary", selected: true });
  expect(screen.getByRole("tabpanel", { name: "Summary" })).toBeTruthy();
  expect(load).toHaveBeenCalledTimes(0);
  summary.focus();
  fireEvent.keyDown(summary, { key: "ArrowRight" });
  expect(document.activeElement).toBe(screen.getByRole("tab", { name: "OTLP" }));
  expect(load).toHaveBeenCalledTimes(0);

  openOtlp();
  const panel = screen.getByRole("tabpanel", { name: "OTLP" });
  await within(panel).findByText(/"intValue": "9223372036854775807"/);
  expect(within(panel).getByText(/"bytesValue": "AP8="/)).toBeTruthy();
  expect(within(panel).getByText(/"boolValue": false/)).toBeTruthy();
  expect(within(panel).getByText(/"stringValue": ""/)).toBeTruthy();
  expect(within(panel).getByText(/"timeUnixNano": "18446744073709551615"/)).toBeTruthy();
  const resource = within(panel).getByText("Resource").closest("details")!;
  const scope = within(panel).getByText("Scope").closest("details")!;
  expect(resource.open).toBe(false);
  fireEvent.click(within(resource).getByText("Resource"));
  expect(resource.open).toBe(true);
  expect(within(resource).getByText("{}")).toBeTruthy();
  expect(within(resource).getByText('"https://example.com/schema/1"')).toBeTruthy();
  expect(within(scope).getByText("Absent")).toBeTruthy();

  const call = f.request.mock.calls.find(([input]) => String(input).endsWith("/logs/otlp"))!;
  expect(new Headers(call[1]?.headers).get("authorization")).toBe("Bearer delegated-user-token");
  expect(call[1]?.method).toBe("POST");
  expect(JSON.parse(String(call[1]?.body))).toEqual({
    commitId: snapshot.commitId,
    versionId: snapshot.versionId,
    rowId: second.rowId,
  });

  const writeText = vi.fn(async (_text: string) => {});
  const clipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  try {
    fireEvent.click(within(panel).getByRole("button", { name: "Copy JSON" }));
    await within(panel).findByText("OTLP JSON copied.");
    expect(JSON.parse(writeText.mock.calls[0]![0])).toEqual(otlp);
  } finally {
    if (clipboard) Object.defineProperty(navigator, "clipboard", clipboard);
    else Reflect.deleteProperty(navigator, "clipboard");
  }
  await act(async () => {
    focusManager.setFocused(false);
    focusManager.setFocused(true);
    onlineManager.setOnline(false);
    onlineManager.setOnline(true);
  });
  expect(load).toHaveBeenCalledTimes(1);
});

it.each(["row", "keyboard", "filters", "search", "view", "tab", "session"])(
  "cancels in-flight OTLP and discards late results after changing %s",
  async (change) => {
    const late = deferred<Response>();
    const load = vi.fn((_init?: RequestInit) => late.promise);
    const f = setup(load);
    await selectRow(1);
    openOtlp();
    await waitFor(() => expect(load).toHaveBeenCalledTimes(1));
    const signal = load.mock.calls[0]![0]?.signal;
    expect(signal?.aborted).toBe(false);
    if (change === "row") await selectRow(2);
    if (change === "keyboard") {
      const inspector = screen.getByRole("complementary", { name: "Record details" });
      fireEvent.keyDown(within(inspector).getByRole("tab", { name: "OTLP" }), { key: "j" });
      expect(within(inspector).getByText("Row 2 of 2 returned")).toBeTruthy();
      expect(within(inspector).getByRole("tab", { name: "Summary", selected: true })).toBeTruthy();
    }
    if (change === "search") fireEvent.click(screen.getByRole("button", { name: "Search logs" }));
    if (change === "filters") {
      fireEvent.change(screen.getByLabelText("Body contains"), { target: { value: "edited" } });
    }
    if (change === "view") await openSinkView("Manage");
    if (change === "tab") fireEvent.click(screen.getByRole("tab", { name: "Summary" }));
    if (change === "session") act(() => f.emit({ status: "signed-out" }));
    await waitFor(() => expect(signal?.aborted).toBe(true));
    await act(async () => late.resolve(Response.json(otlp)));
    if (change === "view") {
      await openSinkView("Logs");
      expect(screen.getByRole("tab", { name: "Summary", selected: true })).toBeTruthy();
    }
    expect(screen.queryByText("Decoded OTLP JSON")).toBeNull();
    expect(load).toHaveBeenCalledTimes(1);
  },
);

it("shows an explicit bounded-read error while keeping the summary available", async () => {
  setup(() => Response.json({
    errorCode: "FAILED_PRECONDITION",
    errorName: "O11Y:QueryBudgetExceeded",
    errorInstanceId: "00000000-0000-4000-8000-000000000005",
  }, { status: 412 }));
  await selectRow(1);
  openOtlp();
  expect(await screen.findByText("This record exceeds the size limit for OTLP inspection.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Copy JSON" })).toBeNull();
  fireEvent.click(screen.getByRole("tab", { name: "Summary" }));
  expect(within(screen.getByRole("tabpanel", { name: "Summary" })).getByText("same preview")).toBeTruthy();
});
