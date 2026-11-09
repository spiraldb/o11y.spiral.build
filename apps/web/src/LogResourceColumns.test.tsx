// @vitest-environment jsdom
import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { focusManager, onlineManager } from "@tanstack/react-query";
import type { Objects } from "@o11y/api";
import {
  deferred,
  fixture,
  logResponse,
  platformResponse,
  resetRuntimeFixtures,
  show,
  openSinkView,
  signedIn,
  sink,
} from "./test-support.tsx";

const other = {
  ...sink,
  id: "00000000-0000-4000-8000-000000000099",
  name: "Other sink",
};
const existing: Objects.O11yLogResourceColumn = {
  columnName: "attr_region",
  attributeKey: "cloud.region",
};
function columns(
  revision = "7",
  values = [existing],
): Objects.O11yLogResourceColumnsResponse {
  return {
    sinkRevision: revision,
    tableId: sink.logsTableId,
    versionId: "00000000-0000-4000-8000-000000000011",
    columns: values,
  };
}
async function base(input: RequestInfo | URL) {
  const path = new URL(String(input)).pathname;
  if (path === "/api/sinks/list")
    return Response.json({ sinks: [sink, other] });
  if (path === `/api/sinks/${sink.id}`) return Response.json(sink);
  if (path === `/api/sinks/${other.id}`) return Response.json(other);
  if (path.endsWith("/logs/search")) return Response.json(logResponse());
  return platformResponse(input);
}
function reads(f: ReturnType<typeof fixture>) {
  return f.request.mock.calls.filter(
    ([input, init]) =>
      String(input).endsWith("/logs/columns") && init?.method === "GET",
  );
}
function writes(f: ReturnType<typeof fixture>) {
  return f.request.mock.calls.filter(
    ([input, init]) =>
      String(input).includes("/logs/columns/") && init?.method === "PUT",
  );
}
async function open() {
  await openSinkView("Manage");
  await screen.findByText("Resource string columns");
  fireEvent.click(screen.getByText("Resource string columns"));
}
function fill(name = "attr_team", key = " team ") {
  fireEvent.change(screen.getByLabelText("Log column name"), {
    target: { value: name },
  });
  fireEvent.change(screen.getByLabelText("Resource attribute key"), {
    target: { value: key },
  });
}
function add() {
  fireEvent.click(screen.getByRole("button", { name: "Add resource column" }));
}
afterEach(() => {
  resetRuntimeFixtures();
  focusManager.setFocused(undefined);
  onlineManager.setOnline(true);
});

it("loads only when expanded, cancels on close and fetches afresh on reopen without focus/reconnect work", async () => {
  const late = deferred<Response>();
  let signal: AbortSignal | undefined;
  let count = 0;
  const f = fixture(signedIn, async (input, init) => {
    if (String(input).endsWith("/logs/columns")) {
      count++;
      if (count === 1) {
        signal = init?.signal ?? undefined;
        return late.promise;
      }
      return Response.json(columns("9"));
    }
    return base(input);
  });
  show(f.runtime);
  await openSinkView("Manage");
  await screen.findByText("Resource string columns");
  expect(reads(f)).toHaveLength(0);
  await open();
  await waitFor(() => expect(signal).toBeDefined());
  fireEvent.click(screen.getByText("Resource string columns"));
  await waitFor(() => expect(signal!.aborted).toBe(true));
  await act(async () => {
    late.resolve(
      Response.json(
        columns("8", [{ columnName: "attr_retired", attributeKey: "retired" }]),
      ),
    );
    await late.promise;
  });
  await open();
  await screen.findByLabelText("Log column name");
  expect(screen.queryByText("attr_retired")).toBeNull();
  expect(reads(f)).toHaveLength(2);
  await act(async () => {
    focusManager.setFocused(false);
    focusManager.setFocused(true);
    onlineManager.setOnline(false);
    onlineManager.setOnline(true);
    await new Promise((resolve) => setTimeout(resolve, 20));
  });
  expect(reads(f)).toHaveLength(2);
  expect(writes(f)).toHaveLength(0);
});

it("uses current list revision and delegated auth, waits for confirmation, retains exact keys and refreshes sink details", async () => {
  const late = deferred<Response>();
  let sinkReads = 0;
  const f = fixture(signedIn, async (input, init) => {
    const path = new URL(String(input)).pathname;
    if (path === `/api/sinks/${sink.id}`) sinkReads++;
    if (path.endsWith("/logs/columns")) return Response.json(columns());
    if (init?.method === "PUT" && path.includes("/logs/columns/"))
      return late.promise;
    return base(input);
  });
  show(f.runtime);
  await open();
  await screen.findByLabelText("Log column name");
  fill();
  add();
  await waitFor(() => expect(writes(f)).toHaveLength(1));
  const call = writes(f)[0]!;
  expect(new URL(String(call[0])).pathname).toBe(
    `/api/sinks/${sink.id}/logs/columns/attr_team`,
  );
  expect(JSON.parse(String(call[1]?.body))).toEqual({
    expectedRevision: "7",
    attributeKey: " team ",
  });
  expect(new Headers(call[1]?.headers).get("authorization")).toBe(
    "Bearer delegated-user-token",
  );
  expect(screen.queryByText(/Configured attr_team for future/)).toBeNull();
  await act(async () => {
    late.resolve(
      Response.json(
        columns("8", [
          existing,
          { columnName: "attr_team", attributeKey: " team " },
        ]),
      ),
    );
    await late.promise;
  });
  await screen.findByText("Configured attr_team for future accepted requests.");
  expect(screen.getByText("attr_team")).toBeTruthy();
  expect(
    screen.getByText(
      (_text, element) =>
        element?.tagName === "CODE" &&
        element.textContent === JSON.stringify(" team "),
    ),
  ).toBeTruthy();
  await waitFor(() => expect(sinkReads).toBe(2));
  expect(reads(f)).toHaveLength(1);
  fireEvent.click(screen.getByText("Column configuration details"));
  expect(screen.getByText("8")).toBeTruthy();
  expect(screen.getAllByText(sink.logsTableId).length).toBeGreaterThan(0);
  expect(screen.getByText("00000000-0000-4000-8000-000000000011")).toBeTruthy();
});

it("requires manual refresh after conflict and retries only with the freshly loaded revision", async () => {
  let load = 0,
    write = 0;
  const f = fixture(signedIn, async (input, init) => {
    if (String(input).endsWith("/logs/columns"))
      return Response.json(columns(++load === 1 ? "7" : "12"));
    if (init?.method === "PUT" && String(input).includes("/logs/columns/"))
      return ++write === 1
        ? new Response("conflict", { status: 409 })
        : Response.json(
            columns("13", [
              existing,
              { columnName: "attr_team", attributeKey: " team " },
            ]),
          );
    return base(input);
  });
  show(f.runtime);
  await open();
  await screen.findByLabelText("Log column name");
  fill();
  add();
  await screen.findByText(
    "The configuration changed. Refresh it and try again.",
  );
  expect(writes(f)).toHaveLength(1);
  expect(reads(f)).toHaveLength(1);
  expect(
    (
      screen.getByRole("button", {
        name: "Add resource column",
      }) as HTMLButtonElement
    ).disabled,
  ).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "Refresh columns" }));
  await screen.findByLabelText("Log column name");
  add();
  await screen.findByText("Configured attr_team for future accepted requests.");
  expect(
    writes(f).map((call) => JSON.parse(String(call[1]?.body)).expectedRevision),
  ).toEqual(["7", "12"]);
});

it("rejects duplicate/invalid definitions locally and disables additions at the sixteen-column limit", async () => {
  let full = false;
  const f = fixture(signedIn, async (input) =>
    String(input).endsWith("/logs/columns")
      ? Response.json(
          columns(
            "7",
            full
              ? Array.from({ length: 16 }, (_, i) => ({
                  columnName: `attr_team${i}`,
                  attributeKey: `team${i}`,
                }))
              : [existing],
          ),
        )
      : base(input),
  );
  show(f.runtime);
  await open();
  await screen.findByLabelText("Log column name");
  fill("attr_region", "other");
  add();
  await screen.findByText(/This column name is already configured/);
  fill("attr_team", "cloud.region");
  add();
  await screen.findByText(/already has a column/);
  fill("attr_Bad", "team");
  add();
  await screen.findByText(/Use a column name starting/);
  expect(writes(f)).toHaveLength(0);
  full = true;
  fireEvent.click(screen.getByRole("button", { name: "Refresh columns" }));
  await screen.findByText("Column limit reached");
  expect(
    screen.queryByRole("button", { name: "Add resource column" }),
  ).toBeNull();
  expect(writes(f)).toHaveLength(0);
});

it("conceals a denied read and does not expose a form, server detail or hidden counts", async () => {
  const f = fixture(signedIn, async (input) =>
    String(input).endsWith("/logs/columns")
      ? new Response("hidden column count 11", { status: 404 })
      : base(input),
  );
  show(f.runtime);
  await open();
  await screen.findByText("Could not load resource columns");
  expect(
    screen.getByText("This resource is unavailable or you do not have access."),
  ).toBeTruthy();
  expect(screen.queryByLabelText("Log column name")).toBeNull();
  expect(screen.queryByText(/hidden column count/)).toBeNull();
  expect(reads(f)).toHaveLength(1);
  expect(writes(f)).toHaveLength(0);
});

it.each([404, 503, 200])(
  "does not report a ghost successful configuration for failure/inconsistent response %s",
  async (status) => {
    const f = fixture(signedIn, async (input, init) => {
      if (String(input).endsWith("/logs/columns"))
        return Response.json(columns());
      if (init?.method === "PUT" && String(input).includes("/logs/columns/"))
        return status === 200
          ? Response.json(columns("8"))
          : new Response("private failure", { status });
      return base(input);
    });
    show(f.runtime);
    await open();
    await screen.findByLabelText("Log column name");
    fill();
    add();
    await screen.findByText("Could not configure resource column");
    expect(screen.queryByText("attr_team")).toBeNull();
    expect(screen.queryByText(/Configured attr_team for future/)).toBeNull();
    expect(screen.queryByText("private failure")).toBeNull();
    expect(writes(f)).toHaveLength(1);
  },
);

it.each(["close", "sink", "session", "account"] as const)(
  "cancels a pending configuration on %s and ignores late success",
  async (action) => {
    const late = deferred<Response>();
    let signal: AbortSignal | undefined;
    const f = fixture(signedIn, async (input, init) => {
      if (String(input).endsWith("/logs/columns"))
        return Response.json(columns());
      if (init?.method === "PUT" && String(input).includes("/logs/columns/")) {
        signal = init?.signal ?? undefined;
        return late.promise;
      }
      return base(input);
    });
    show(f.runtime);
    await open();
    await screen.findByLabelText("Log column name");
    fill();
    add();
    await waitFor(() => expect(signal).toBeDefined());
    if (action === "close")
      fireEvent.click(screen.getByText("Resource string columns"));
    if (action === "sink") {
      fireEvent.click(
        screen.getByRole("button", { name: /Other sink.*active/ }),
      );
      await screen.findByRole("heading", { name: "Other sink" });
    }
    if (action === "session") act(() => f.emit({ status: "signed-out" }));
    if (action === "account")
      act(() =>
        f.emit({
          status: "signed-in",
          userId: "user_two",
          organizationId: "org_one",
          expiresAt: Date.now() + 300_000,
        }),
      );
    await waitFor(() => expect(signal!.aborted).toBe(true));
    await act(async () => {
      late.resolve(
        Response.json(
          columns("8", [
            existing,
            { columnName: "attr_team", attributeKey: " team " },
          ]),
        ),
      );
      await late.promise;
    });
    expect(screen.queryByText(/Configured attr_team for future/)).toBeNull();
    expect(writes(f)).toHaveLength(1);
    if (action === "close") {
      await open();
      await screen.findByLabelText("Log column name");
      expect(screen.queryByText("attr_team")).toBeNull();
    }
  },
);
