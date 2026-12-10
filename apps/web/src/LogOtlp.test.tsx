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
    attributes: [
      { key: "empty string", value: { stringValue: "" } },
      { key: "http.response.status_code", value: { intValue: "200" } },
      { key: "http.response.status_code", value: { stringValue: "200" } },
    ],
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


/** Open a draft from the inspector once it has reloaded after the previous search. */
async function startDraft(name: string) {
  await waitFor(() => {
    const inspector = screen.getByRole("complementary", { name: "Record details" });
    fireEvent.click(within(inspector).getByRole("button", { name }));
    screen.getByRole("textbox", { name: "Filter value" });
  });
}

function panel() {
  return screen.getByRole("complementary", { name: "Record details" });
}

afterEach(() => {
  resetRuntimeFixtures();
  focusManager.setFocused(undefined);
  onlineManager.setOnline(true);
});

it("shows the searched record at once and adds the stored OTLP payload when it loads", async () => {
  const late = deferred<Response>();
  const load = vi.fn(() => late.promise);
  const f = setup(load);
  await selectRow(2);
  // The search row renders before the payload read completes.
  expect(within(panel()).getByText("same preview")).toBeTruthy();
  // The Attributes section is held with a placeholder once the load outlasts the indicator delay.
  expect(within(panel()).queryByRole("status", { name: "Loading attributes" })).toBeNull();
  expect(await within(panel()).findByRole("status", { name: "Loading attributes" })).toBeTruthy();
  await waitFor(() => expect(load).toHaveBeenCalledTimes(1));
  await act(async () => late.resolve(Response.json(otlp)));

  // The body is the first Details field; a structured body becomes a tree once loaded.
  await within(panel()).findByRole("list", { name: "Log attributes" });
  const fields = within(panel()).getByRole("list", { name: "Log record fields" });
  const body = fields.firstElementChild as HTMLElement;
  expect(within(body).getByText("body")).toBeTruthy();
  const int64 = within(body).getByText("9223372036854775807");
  expect(int64.closest("li")!.textContent).toBe("[0]9223372036854775807int");
  expect(within(body).getByText("nested").closest("li")!.textContent).toBe("nestedfalse");
  const bytes = within(body).getByText("0x00ff");
  expect(bytes.getAttribute("title")).toBe("base64 AP8=");

  const attributes = within(panel()).getByRole("list", { name: "Log attributes" });
  const rows = [...attributes.children].map(
    (li) =>
      [".value-tree-key", ".value-tree-value"]
        .map((part) => li.querySelector(part)?.textContent)
        .join(""),
  );
  expect(rows).toEqual([
    'empty string""',
    "http.response.status_code200int",
    "http.response.status_codeduplicate200",
  ]);
  expect(within(fields).getByText("sinkRevision")).toBeTruthy();
  // Nothing precedes the attributes: time, service and message are already table columns.
  expect(panel().querySelector(".log-record-body")!.firstElementChild!.getAttribute("aria-label"))
    .toBe("Attributes");

  // The Resource has only a schema URL; an absent Scope has no section.
  const resource = within(panel()).getByRole("region", { name: "Resource" });
  const url = within(resource).getByText(
    (_text, element) =>
      element?.classList.contains("value-string") === true &&
      element.textContent === "https://example.com/schema/1",
  );
  // URLs may wrap only after a slash.
  expect(url.querySelectorAll("wbr")).toHaveLength(4);
  expect(within(panel()).queryByRole("region", { name: "Scope" })).toBeNull();

  expect(within(panel()).queryByRole("status")).toBeNull();
  const raw = within(panel()).getByRole("region", { name: "OTLP JSON" });
  expect(raw.querySelector("pre")).toBeNull();
  const show = within(raw).getByRole("button", { name: "Show" });
  expect(show.getAttribute("aria-expanded")).toBe("false");
  fireEvent.click(show);
  expect(within(raw).getByRole("button", { name: "Hide" }).getAttribute("aria-expanded")).toBe("true");
  expect(within(raw).getAllByText('"intValue"')[0]!.className).toBe("value-tree-key");
  expect(within(raw).getByText('"9223372036854775807"').className).toBe("value-string");
  // Copy is the panel's only JSON action, in the OTLP JSON heading.
  expect(within(panel()).getAllByRole("button", { name: /^Cop/ })).toHaveLength(1);

  const call = f.request.mock.calls.find(([input]) => String(input).endsWith("/logs/otlp"))!;
  expect(new Headers(call[1]?.headers).get("x-o11y-session")).toBe("test-binding");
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
    fireEvent.click(within(raw).getByRole("button", { name: "Copy" }));
    await within(raw).findByRole("button", { name: "Copied" });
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

it.each(["row", "keyboard", "filters", "search", "view", "session"])(
  "cancels the in-flight OTLP read and discards its late result after changing %s",
  async (change) => {
    const late = deferred<Response>();
    // Later reads never settle, so only the first one could render.
    const load = vi.fn((_init?: RequestInit) => new Promise<Response>(() => {}));
    load.mockImplementationOnce(() => late.promise);
    const f = setup(load);
    await selectRow(1);
    await waitFor(() => expect(load).toHaveBeenCalledTimes(1));
    const signal = load.mock.calls[0]![0]?.signal;
    expect(signal?.aborted).toBe(false);
    if (change === "row") await selectRow(2);
    if (change === "keyboard") {
      fireEvent.keyDown(within(panel()).getByRole("heading", { name: "Record details" }), {
        key: "j",
      });
      expect(within(panel()).getByText("Row 2 of 2 returned")).toBeTruthy();
    }
    if (change === "search") fireEvent.click(screen.getByRole("button", { name: "Search logs" }));
    if (change === "filters") {
      fireEvent.change(screen.getByLabelText("Body contains"), { target: { value: "edited" } });
    }
    if (change === "view") await openSinkView("Manage");
    if (change === "session") act(() => f.emit({ status: "signed-out" }));
    await waitFor(() => expect(signal?.aborted).toBe(true));
    await act(async () => late.resolve(Response.json(otlp)));
    if (change === "view") await openSinkView("Logs");
    expect(screen.queryByRole("list", { name: "Log attributes" })).toBeNull();
  },
);

it("shows an explicit bounded-read error while keeping the searched record", async () => {
  setup(() => Response.json({
    errorCode: "FAILED_PRECONDITION",
    errorName: "O11Y:QueryBudgetExceeded",
    errorInstanceId: "00000000-0000-4000-8000-000000000005",
  }, { status: 412 }));
  await selectRow(1);
  expect(await screen.findByText("This record exceeds the size limit for OTLP inspection.")).toBeTruthy();
  expect(within(panel()).queryByRole("button", { name: "Copy" })).toBeNull();
  expect(within(panel()).getByText("same preview")).toBeTruthy();
  expect(within(panel()).getByRole("list", { name: "Log record fields" })).toBeTruthy();
});

it("adds an attribute column and filter from the record panel and keeps the record open", async () => {
  const requests: Objects.O11ySearchLogsRequest[] = [];
  const statusCode = { source: "record", key: "http.response.status_code" } as const;
  const f = fixture(signedIn, async (input, init) => {
    const path = new URL(String(input)).pathname;
    if (path === "/api/sinks/list") return Response.json({ sinks: [sink] });
    if (path === `/api/sinks/${sink.id}`) return Response.json(sink);
    if (path === `/api/sinks/${sink.id}/logs/search`) {
      const request = JSON.parse(String(init?.body)) as Objects.O11ySearchLogsRequest;
      requests.push(request);
      const columns = request.attributeColumns ?? [];
      return Response.json({
        ...snapshot,
        rows: snapshot.rows.map((value, index) => ({
          ...value,
          attributeValues: columns.map(() =>
            index === 1 ? { type: "int", int: "200" } : { type: "gap", gap: "absent" },
          ),
        })),
      });
    }
    if (path === `/api/sinks/${sink.id}/logs/otlp`) return Response.json(otlp);
    return platformResponse(input);
  });
  show(f.runtime);
  await selectRow(2);
  const attributes = await within(panel()).findByRole("list", { name: "Log attributes" });
  // The repeated key has no controls: columns and filters read the first occurrence.
  expect(within(attributes).getAllByRole("button", { name: /column$/ })).toHaveLength(2);

  fireEvent.click(
    within(attributes).getByRole("button", { name: "Add http.response.status_code as a column" }),
  );
  await waitFor(() => expect(requests.at(-1)?.attributeColumns).toEqual([statusCode]));
  expect(await screen.findByText("200", { selector: ".log-grid .value-number" })).toBeTruthy();
  const inspector = await screen.findByRole("complementary", { name: "Record details" });
  expect(within(inspector).getByText("Row 2 of 2 returned")).toBeTruthy();
  expect(
    (await within(inspector).findByRole("button", {
      name: "Remove http.response.status_code column",
    })).getAttribute("aria-pressed"),
  ).toBe("true");

  // The filter control opens a draft in the query field; nothing runs until it applies.
  const searches = requests.length;
  fireEvent.click(
    within(inspector).getByRole("button", { name: "Filter by http.response.status_code" }),
  );
  const draft = screen.getByRole("group", { name: "New http.response.status_code filter" });
  const operator = within(draft).getByRole("combobox", { name: "Operator" }) as HTMLSelectElement;
  expect([...operator.options].map((option) => option.textContent)).toEqual([
    "=", "≠", "<", "≤", ">", "≥",
  ]);
  const value = within(draft).getByRole("textbox", { name: "Filter value" });
  expect((value as HTMLInputElement).value).toBe("200");
  fireEvent.change(value, { target: { value: "2.5" } });
  fireEvent.keyDown(value, { key: "Enter" });
  expect(value.getAttribute("aria-invalid")).toBe("true");
  expect(requests).toHaveLength(searches);
  fireEvent.change(operator, { target: { value: "gte" } });
  fireEvent.change(value, { target: { value: "400" } });
  fireEvent.keyDown(value, { key: "Enter" });
  await waitFor(() =>
    expect(requests.at(-1)?.attributeFilters).toEqual([
      { attribute: statusCode, operator: "gte", value: { type: "int", int: "400" } },
    ]),
  );
  expect(requests.at(-1)?.attributeColumns).toEqual([statusCode]);
  expect(screen.queryByRole("group", { name: /^New .* filter$/ })).toBeNull();

  // A token reopens as a draft that replaces it; Escape discards the draft.
  fireEvent.click(screen.getByRole("button", { name: "Edit http.response.status_code filter" }));
  const edit = screen.getByRole("textbox", { name: "Filter value" });
  fireEvent.change(edit, { target: { value: "500" } });
  fireEvent.keyDown(edit, { key: "Enter" });
  await waitFor(() =>
    expect(requests.at(-1)?.attributeFilters).toEqual([
      { attribute: statusCode, operator: "gte", value: { type: "int", int: "500" } },
    ]),
  );
  const count = requests.length;
  await startDraft("Filter by http.response.status_code");
  fireEvent.keyDown(screen.getByRole("textbox", { name: "Filter value" }), { key: "Escape" });
  expect(screen.queryByRole("group", { name: /^New .* filter$/ })).toBeNull();
  expect(requests).toHaveLength(count);

  // The table header's control comes first; removing the last column drops the field.
  const [tableRemove] = screen.getAllByRole("button", {
    name: "Remove http.response.status_code column",
  });
  expect(tableRemove!.closest("aside")).toBeNull();
  fireEvent.click(tableRemove!);
  await waitFor(() => expect(requests).toHaveLength(count + 1));
  expect(requests.at(-1)?.attributeColumns ?? []).toEqual([]);
  expect(requests.at(-1)?.attributeFilters).toHaveLength(1);
});

it("offers scope attribute columns and native trace and span filters from the record panel", async () => {
  const requests: Objects.O11ySearchLogsRequest[] = [];
  const traceId = "5b8efff798038103d269b633813fc60c";
  const spanId = "eee19b7ec3c1b174";
  const f = fixture(signedIn, async (input, init) => {
    const path = new URL(String(input)).pathname;
    if (path === "/api/sinks/list") return Response.json({ sinks: [sink] });
    if (path === `/api/sinks/${sink.id}`) return Response.json(sink);
    if (path === `/api/sinks/${sink.id}/logs/search`) {
      requests.push(JSON.parse(String(init?.body)));
      return Response.json({
        ...snapshot,
        rows: snapshot.rows.map((value) => ({ ...value, traceId, spanId })),
      });
    }
    if (path === `/api/sinks/${sink.id}/logs/otlp`)
      return Response.json({
        ...otlp,
        record: { ...otlp.record as object, traceId, spanId },
        scope: { name: "logger", attributes: [{ key: "logger.kind", value: { stringValue: "app" } }] },
      });
    return platformResponse(input);
  });
  show(f.runtime);
  await selectRow(2);
  const scope = await within(panel()).findByRole("region", { name: "Scope" });
  fireEvent.click(within(scope).getByRole("button", { name: "Add scope.logger.kind as a column" }));
  await waitFor(() =>
    expect(requests.at(-1)?.attributeColumns).toEqual([{ source: "scope", key: "logger.kind" }]),
  );

  // A string attribute offers only equality operators.
  const inspector = screen.getByRole("complementary", { name: "Record details" });
  await startDraft("Filter by scope.logger.kind");
  const operator = screen.getByRole("combobox", { name: "Operator" }) as HTMLSelectElement;
  expect([...operator.options].map((option) => option.value)).toEqual(["eq", "neq"]);
  fireEvent.change(operator, { target: { value: "neq" } });
  fireEvent.click(screen.getByRole("button", { name: "Apply scope.logger.kind filter" }));
  await waitFor(() =>
    expect(requests.at(-1)?.attributeFilters).toEqual([
      {
        attribute: { source: "scope", key: "logger.kind" },
        operator: "neq",
        value: { type: "string", string: "app" },
      },
    ]),
  );

  await startDraft(`Filter by span ${spanId}`);
  fireEvent.keyDown(screen.getByRole("textbox", { name: "Filter value" }), { key: "Enter" });
  await waitFor(() => expect(requests.at(-1)).toMatchObject({ traceId, spanId }));
  await startDraft(`Filter by trace ${traceId}`);
  fireEvent.keyDown(screen.getByRole("textbox", { name: "Filter value" }), { key: "Enter" });
  await waitFor(() => expect(requests.at(-1)?.spanId).toBeUndefined());
  expect(requests.at(-1)?.traceId).toBe(traceId);
});
