// @vitest-environment jsdom
import {
  act,
  fireEvent,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import type { Objects } from "@o11y/api";
import { initialFilters, searchRequest } from "./logs.tsx";
import { validateResourceFilters } from "./log-resource-filters.ts";
import {
  exportLogView,
  importLogView,
  logViewDraft,
  MAX_LEGACY_LOG_VIEW_BYTES,
  MAX_LOG_VIEW_BYTES,
} from "./log-view.ts";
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
const definitions: Objects.O11yLogResourceColumn[] = [
  { columnName: "attr_team", attributeKey: " team " },
  { columnName: "attr_region", attributeKey: "cloud.region" },
];
const filters = [
  { columnName: "attr_team", value: "" },
  { columnName: "attr_region", value: " eu " },
];
function response(
  rows: Objects.O11yLogRow[] = [],
): Objects.O11ySearchLogsResponse {
  return {
    ...logResponse(rows),
    sinkRevision: "9007199254740993",
    resourceColumns: definitions,
  };
}
async function base(input: RequestInfo | URL) {
  const path = new URL(String(input)).pathname;
  if (path === "/api/sinks/list") return Response.json({ sinks: [sink] });
  if (path === `/api/sinks/${sink.id}`) return Response.json(sink);
  if (path.endsWith("/logs/search")) return Response.json(response());
  return platformResponse(input);
}
function calls(f: ReturnType<typeof fixture>) {
  return f.request.mock.calls.filter(([input]) =>
    String(input).endsWith("/logs/search"),
  );
}
function upload(json: string) {
  const file = new File([json], "view.json", { type: "application/json" });
  Object.defineProperty(file, "text", { value: vi.fn(async () => json) });
  fireEvent.change(screen.getByLabelText("Import view"), {
    target: { files: [file] },
  });
}
afterEach(resetRuntimeFixtures);

it("validates bounded unique exact string filters, preserving empty/whitespace and rejecting null", () => {
  const request = searchRequest({
    ...initialFilters,
    resourceFilters: filters,
  });
  expect(request.resourceFilters).toEqual(filters);
  for (const values of [
    [filters[0]!, filters[0]!],
    [{ columnName: "body_text", value: "x" }],
    [{ columnName: "attr_team", value: "é".repeat(513) }],
    Array.from({ length: 17 }, (_, i) => ({
      columnName: `attr_x${i}`,
      value: "",
    })),
  ])
    expect(() => validateResourceFilters(values)).toThrow();
  const file = JSON.parse(exportLogView(sink.id, initialFilters));
  file.filters.resourceFilters = [{ columnName: "attr_team", value: null }];
  expect(() => importLogView(JSON.stringify(file), sink.id)).toThrow();
});

it("shows explicit native null/empty/whitespace values and separate exact record/config revisions", async () => {
  const records = [
    {
      ...row("null record"),
      sinkRevision: "1",
      resourceValues: { attr_team: null, attr_region: "eu" },
    },
    {
      ...row("empty record", "1"),
      sinkRevision: "2",
      resourceValues: { attr_team: "", attr_region: " eu " },
    },
  ];
  const f = fixture(signedIn, async (input) =>
    String(input).endsWith("/logs/search")
      ? Response.json(response(records))
      : base(input),
  );
  show(f.runtime);
  await screen.findByText("null record");
  fireEvent.click(screen.getByRole("button", { name: /^Inspect log row 1:/ }));
  const inspector = screen.getByRole("complementary", { name: "Record details" });
  const values = () => within(inspector).getByRole("list", { name: "Native resource values" });
  expect(within(values()).getByText("null")).toBeTruthy();
  expect(within(inspector).getByText(/Null can mean a missing or non-string attribute/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: /^Inspect log row 2:/ }));
  expect(screen.getAllByRole("complementary", { name: "Record details" })).toHaveLength(1);
  expect(within(values()).getByText('""')).toBeTruthy();
  expect(
    within(values()).getByText(
      (_text, element) =>
        element?.classList.contains("value-string") === true && element.textContent === " eu ",
    ),
  ).toBeTruthy();
  const fields = within(inspector).getByRole("list", { name: "Log record fields" });
  expect(within(fields).getByText("sinkRevision").closest("li")!.textContent).toBe("sinkRevision2");
  fireEvent.click(screen.getByText("Snapshot details"));
  expect(screen.getByText("9007199254740993")).toBeTruthy();
  expect(
    f.request.mock.calls.some(([input]) =>
      String(input).includes("/logs/columns"),
    ),
  ).toBe(false);
});

it("imports every v2 filter without query or loss, keeps definitions through edits and sends exact generated request values", async () => {
  const f = fixture(signedIn, base);
  show(f.runtime);
  fireEvent.click(await screen.findByText("Filter"));
  await screen.findByRole("button", { name: "Add resource filter" });
  await waitFor(() =>
    expect(
      (
        screen.getByRole("button", {
          name: "Add resource filter",
        }) as HTMLButtonElement
      ).disabled,
    ).toBe(false),
  );
  fireEvent.click(screen.getByText("Save or load view"));
  const count = calls(f).length;
  upload(
    exportLogView(sink.id, { ...initialFilters, resourceFilters: filters }),
  );
  await screen.findByText(/View imported/);
  expect(calls(f)).toHaveLength(count);
  expect(
    (screen.getByLabelText("Exact resource value 1") as HTMLInputElement).value,
  ).toBe("");
  expect(
    (screen.getByLabelText("Exact resource value 2") as HTMLInputElement).value,
  ).toBe(" eu ");
  fireEvent.change(screen.getByLabelText("Exact resource value 2"), {
    target: { value: "  EU  " },
  });
  expect(
    within(screen.getByLabelText("Resource column 2")).getByRole("option", {
      name: /attr_region/,
    }),
  ).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Search logs" }));
  await waitFor(() => expect(calls(f)).toHaveLength(count + 1));
  const call = calls(f).at(-1)!;
  expect(JSON.parse(String(call[1]?.body)).resourceFilters).toEqual([
    filters[0],
    { columnName: "attr_region", value: "  EU  " },
  ]);
  expect(new Headers(call[1]?.headers).get("authorization")).toBe(
    "Bearer delegated-user-token",
  );
  fireEvent.click(
    screen.getByRole("button", { name: "Remove resource filter 1" }),
  );
  expect(
    (screen.getByLabelText("Resource column 1") as HTMLSelectElement).value,
  ).toBe("attr_region");
});

it("cancels a resource-filter query on value edits and never restores late rows while retaining editing definitions", async () => {
  const late = deferred<Response>();
  let signal: AbortSignal | undefined;
  const f = fixture(signedIn, async (input, init) => {
    if (
      String(input).endsWith("/logs/search") &&
      JSON.parse(String(init?.body)).resourceFilters
    ) {
      signal = init?.signal ?? undefined;
      return late.promise;
    }
    return base(input);
  });
  show(f.runtime);
  fireEvent.click(await screen.findByText("Filter"));
  await waitFor(() =>
    expect(
      (
        screen.getByRole("button", {
          name: "Add resource filter",
        }) as HTMLButtonElement
      ).disabled,
    ).toBe(false),
  );
  fireEvent.click(screen.getByRole("button", { name: "Add resource filter" }));
  fireEvent.click(screen.getByRole("button", { name: "Search logs" }));
  await waitFor(() => expect(signal).toBeDefined());
  fireEvent.change(screen.getByLabelText("Exact resource value 1"), {
    target: { value: "new" },
  });
  expect(signal!.aborted).toBe(true);
  await act(async () => {
    late.resolve(
      Response.json(
        response([
          {
            ...row("retired resource result"),
            resourceValues: { attr_team: "", attr_region: null },
          },
        ]),
      ),
    );
    await late.promise;
  });
  expect(screen.queryByText("retired resource result")).toBeNull();
  expect(
    within(screen.getByLabelText("Resource column 1")).getAllByRole("option"),
  ).toHaveLength(2);
  expect(calls(f)).toHaveLength(2);
});

it("preserves unknown imported filters for correction and shows server rejection rather than searching without them", async () => {
  const unknown = [{ columnName: "attr_unknown", value: "" }];
  const f = fixture(signedIn, async (input, init) =>
    String(input).endsWith("/logs/search") &&
    JSON.parse(String(init?.body)).resourceFilters
      ? new Response("unknown", { status: 400 })
      : base(input),
  );
  show(f.runtime);
  await screen.findByLabelText("Import view");
  upload(
    exportLogView(sink.id, { ...initialFilters, resourceFilters: unknown }),
  );
  await screen.findByText(/View imported/);
  expect(calls(f)).toHaveLength(1);
  fireEvent.click(screen.getByRole("button", { name: "Search logs" }));
  await screen.findByText("Could not search logs");
  expect(JSON.parse(String(calls(f).at(-1)![1]?.body)).resourceFilters).toEqual(
    unknown,
  );
  expect(
    (screen.getByLabelText("Resource column 1") as HTMLSelectElement).value,
  ).toBe("attr_unknown");
});

it("reads strict bounded v1 and v2 files, with all sixteen escaped v2 literals intact", () => {
  const legacy = JSON.parse(exportLogView(sink.id, initialFilters));
  legacy.schemaVersion = 1;
  expect(
    logViewDraft(importLogView(JSON.stringify(legacy), sink.id)).filters
      .resourceFilters,
  ).toBeUndefined();
  legacy.filters.resourceFilters = filters;
  expect(() => importLogView(JSON.stringify(legacy), sink.id)).toThrow();
  delete legacy.filters.resourceFilters;
  expect(() =>
    importLogView(
      JSON.stringify(legacy) + " ".repeat(MAX_LEGACY_LOG_VIEW_BYTES),
      sink.id,
    ),
  ).toThrow(/Version 1/);
  const all = Array.from({ length: 16 }, (_, i) => ({
    columnName: `attr_x${i}`,
    value: "\u0001".repeat(1024),
  }));
  const json = exportLogView(sink.id, {
    ...initialFilters,
    resourceFilters: all,
  });
  expect(new TextEncoder().encode(json).length).toBeGreaterThan(
    MAX_LEGACY_LOG_VIEW_BYTES,
  );
  expect(new TextEncoder().encode(json).length).toBeLessThanOrEqual(
    MAX_LOG_VIEW_BYTES,
  );
  expect(
    logViewDraft(importLogView(json, sink.id)).filters.resourceFilters,
  ).toEqual(all);
  const value = JSON.parse(json);
  value.filters.resourceFilters[0].token = "forbidden";
  expect(() => importLogView(JSON.stringify(value), sink.id)).toThrow();
});

it("replaces resource filters and editing hints on account change, ignoring the prior account's late response", async () => {
  const late = deferred<Response>();
  let signal: AbortSignal | undefined;
  let replacement = false;
  const f = fixture(signedIn, async (input, init) => {
    if (String(input).endsWith("/logs/search")) {
      if (JSON.parse(String(init?.body)).resourceFilters) {
        signal = init?.signal ?? undefined;
        return late.promise;
      }
      return Response.json(replacement ? logResponse() : response());
    }
    return base(input);
  });
  show(f.runtime);
  await waitFor(() =>
    expect(
      (
        screen.getByRole("button", {
          name: "Add resource filter",
        }) as HTMLButtonElement
      ).disabled,
    ).toBe(false),
  );
  fireEvent.click(screen.getByRole("button", { name: "Add resource filter" }));
  fireEvent.click(screen.getByRole("button", { name: "Search logs" }));
  await waitFor(() => expect(signal).toBeDefined());
  replacement = true;
  act(() =>
    f.emit({
      status: "signed-in",
      userId: "user_two",
      organizationId: "org_one",
      expiresAt: Date.now() + 300_000,
    }),
  );
  await waitFor(() => expect(signal!.aborted).toBe(true));
  await waitFor(() => expect(calls(f)).toHaveLength(3));
  await act(async () => {
    late.resolve(
      Response.json(
        response([
          {
            ...row("old account value"),
            resourceValues: { attr_team: "private", attr_region: null },
          },
        ]),
      ),
    );
    await late.promise;
  });
  expect(screen.queryByText("old account value")).toBeNull();
  expect(screen.queryByLabelText("Exact resource value 1")).toBeNull();
  expect(
    (
      screen.getByRole("button", {
        name: "Add resource filter",
      }) as HTMLButtonElement
    ).disabled,
  ).toBe(true);
  expect(JSON.parse(String(calls(f).at(-1)![1]?.body))).not.toHaveProperty(
    "resourceFilters",
  );
});
