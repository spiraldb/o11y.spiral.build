// @vitest-environment jsdom
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  deferred,
  fixture,
  installation,
  logResponse,
  openSinkView,
  platformResponse,
  resetRuntimeFixtures,
  row,
  selectSink,
  show,
  signedIn,
  sink,
  openSettingsSection,
  openSinkMenu,
} from "./test-support.tsx";
import { searchRequest, timestamp } from "./logs.tsx";
import { producerIds } from "./sinks.tsx";

afterEach(resetRuntimeFixtures);
async function withSink(input: RequestInfo | URL) {
  const path = new URL(String(input)).pathname;
  if (path === "/api/sinks/list") return Response.json({ sinks: [sink] });
  if (path === `/api/sinks/${sink.id}`) return Response.json(sink);
  if (path.endsWith("/logs/search")) return Response.json(logResponse());
  return platformResponse(input);
}

describe("sink and logs workspace", () => {
  it("renders real API rows, exact timestamp fractions and explicit response truncation", async () => {
    const f = fixture(signedIn, async (input) =>
      String(input).endsWith("/logs/search")
        ? Response.json(
            logResponse([row("payment declined")], "response_bytes"),
          )
        : withSink(input),
    );
    show(f.runtime);
    await screen.findByText("payment declined");
    // The table shows milliseconds; the exact nanoseconds stay on the cell.
    expect(screen.getByText("2023-11-14 22:13:20.000")).toBeTruthy();
    expect(screen.getByTitle("Event time · 1700000000000000001 ns")).toBeTruthy();
    expect(screen.getByText(/response size limit was reached/)).toBeTruthy();
    expect(screen.getByRole("grid", { name: /Newest first from one committed snapshot/ })).toBeTruthy();
    const call = f.request.mock.calls.find(([input]) =>
      String(input).endsWith("/logs/search"),
    )!;
    expect(new Headers(call[1]?.headers).get("x-o11y-session")).toBe("test-binding");
    expect(JSON.parse(String(call[1]?.body)).limit).toBe(2_000);
  });

  it("opens the linked sink while the picker loads and restores views from history", async () => {
    const list = deferred<Response>();
    const f = fixture(signedIn, (input) =>
      String(input).endsWith("/api/sinks/list") ? list.promise : withSink(input),
    );
    const base = `/explore/${sink.id}`;
    window.history.replaceState(null, "", `${base}/manage`);
    const { unmount } = show(f.runtime);
    const manage = await screen.findByRole("link", { name: "Settings" });
    expect(manage.getAttribute("aria-current")).toBe("page");
    expect(screen.getByRole("link", { name: "Logs" }).getAttribute("href"))
      .toBe(`${base}/logs`);
    await openSinkView("Logs");
    await screen.findByRole("heading", { name: "Explore logs" });
    expect(window.location.pathname).toBe(`${base}/logs`);
    window.history.back();
    await waitFor(() => expect(manage.getAttribute("aria-current")).toBe("page"));
    expect(window.location.pathname).toBe(`${base}/manage`);
    window.history.forward();
    await screen.findByRole("heading", { name: "Explore logs" });
    expect(window.location.pathname).toBe(`${base}/logs`);
    await act(async () => list.resolve(Response.json({ sinks: [sink] })));
    unmount();
    show(f.runtime);
    await screen.findByRole("heading", { name: "Explore logs" });
    expect(window.location.pathname).toBe(`${base}/logs`);
  });

  it("offers a way back from an unknown route without requesting a sink", async () => {
    window.history.replaceState(null, "", "/explore/not-a-sink/logs");
    const f = fixture(signedIn, withSink);
    show(f.runtime);
    await screen.findByText("Page not found");
    expect(f.request.mock.calls.some(([input]) =>
      new URL(String(input)).pathname.startsWith("/api/sinks/"),
    )).toBe(false);
    fireEvent.click(screen.getByRole("link", { name: "Back to workspace" }));
    await screen.findByRole("heading", { name: "Explore logs" });
    expect(window.location.pathname).toBe(`/explore/${sink.id}/logs`);
  });

  it("keeps an unavailable deep link in place and does not query other sinks", async () => {
    const unavailableId = "00000000-0000-4000-8000-000000000099";
    const path = `/explore/${unavailableId}/logs`;
    window.history.replaceState(null, "", path);
    const f = fixture(signedIn, (input) =>
      String(input).endsWith(`/api/sinks/${unavailableId}`)
        ? Promise.resolve(Response.json({ errorName: "O11Y:NotFound" }, { status: 404 }))
        : withSink(input),
    );
    show(f.runtime);
    await screen.findByText("This resource is unavailable or you do not have access.");
    expect(window.location.pathname).toBe(path);
    expect(f.request.mock.calls.some(([input]) =>
      String(input).endsWith("/logs/search"),
    )).toBe(false);
  });

  it("loads another sink page without changing the current investigation", async () => {
    const second = {
      ...sink,
      id: "00000000-0000-4000-8000-000000000098",
      name: "Secondary",
      lifecycle: "suspended",
      logsBinding: { ...sink.logsBinding, projectId: "project_two", branch: "dev" },
    };
    const pageRequests: unknown[] = [];
    const f = fixture(signedIn, async (input, init) => {
      const path = new URL(String(input)).pathname;
      if (path === "/api/sinks/list") {
        const request = JSON.parse(String(init?.body));
        pageRequests.push(request);
        return request.pageToken
          ? Response.json({ sinks: [second] })
          : Response.json({ sinks: [sink], nextPageToken: "next-page" });
      }
      if (path === `/api/sinks/${second.id}`) return Response.json(second);
      if (path.endsWith("/logs/search")) {
        return Response.json(logResponse([
          row(path.includes(second.id) ? "second sink record" : "first sink record"),
        ]));
      }
      return withSink(input);
    });
    show(f.runtime);
    await screen.findByText("first sink record");
    expect(screen.getByRole("button", { name: `Sink: ${sink.name}` })).toBeTruthy();
    const menu = await openSinkMenu();
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Load more sinks" }));
    await waitFor(() =>
      expect(menu.querySelector(`[data-sink-id="${second.id}"]`)).not.toBeNull(),
    );
    expect(
      menu.querySelector(`[data-sink-id="${sink.id}"]`)?.getAttribute("aria-checked"),
    ).toBe("true");
    expect(screen.getByText("first sink record")).toBeTruthy();
    expect(pageRequests).toEqual([{ pageSize: 50 }, { pageSize: 50, pageToken: "next-page" }]);
    fireEvent.keyDown(menu, { key: "Escape" });
    await selectSink(second.id);
    await screen.findByText("second sink record");
    expect(screen.getByRole("button", { name: "Sink: Secondary" })).toBeTruthy();
    expect(screen.getByText("project_two / dev")).toBeTruthy();
    expect(screen.getByText("Intake suspended")).toBeTruthy();
    expect(screen.queryByText("first sink record")).toBeNull();
  });

  it("retains a log snapshot and draft across views, and aborts hidden work", async () => {
    const late = deferred<Response>();
    let pending: AbortSignal | undefined;
    const f = fixture(signedIn, async (input, init) => {
      if (!String(input).endsWith("/logs/search")) return withSink(input);
      const request = JSON.parse(String(init?.body));
      if (request.bodyContains) {
        pending = init?.signal ?? undefined;
        return late.promise;
      }
      return Response.json(logResponse([row("retained log snapshot")]));
    });
    const logCalls = () => f.request.mock.calls.filter(([input]) =>
      String(input).endsWith("/logs/search"),
    );
    show(f.runtime);
    await screen.findByText("retained log snapshot");
    await openSinkView("Manage");
    expect(screen.queryByRole("heading", { name: "Explore logs" })).toBeNull();
    await openSinkView("Logs");
    expect(screen.getByRole("grid", { name: /Newest first from one committed snapshot/ })).toBeTruthy();
    expect(logCalls()).toHaveLength(1);

    fireEvent.change(screen.getByLabelText("Body contains"), {
      target: { value: "draft filter" },
    });
    await openSinkView("Traces");
    await openSinkView("Logs");
    expect((screen.getByLabelText("Body contains") as HTMLInputElement).value)
      .toBe("draft filter");
    expect(logCalls()).toHaveLength(1);
    fireEvent.click(screen.getByRole("button", { name: "Search logs" }));
    await waitFor(() => expect(pending).toBeDefined());
    await openSinkView("Metrics");
    await waitFor(() => expect(pending!.aborted).toBe(true));
    await act(async () => {
      late.resolve(Response.json(logResponse([row("late hidden result")])));
      await late.promise;
    });
    expect(screen.queryByText("late hidden result")).toBeNull();
    expect(logCalls()).toHaveLength(2);
    expect(f.request.mock.calls.some(([input]) =>
      /\/(?:traces|metrics)\/(?:search|lookup)/.test(String(input)),
    )).toBe(false);
  });

  it("aborts an old search and never replaces the current results with a late response", async () => {
    const old = deferred<Response>();
    let oldSignal: AbortSignal | undefined;
    const f = fixture(signedIn, async (input, init) => {
      if (String(input).endsWith("/logs/search")) {
        const query = JSON.parse(String(init?.body));
        if (!query.bodyContains) {
          oldSignal = init?.signal ?? undefined;
          return old.promise;
        }
        return Response.json(logResponse([row("current result")]));
      }
      return withSink(input);
    });
    show(f.runtime);
    await screen.findByLabelText("Body contains");
    await waitFor(() => expect(oldSignal).toBeDefined());
    fireEvent.change(screen.getByLabelText("Body contains"), {
      target: { value: "current" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Search logs" }));
    await screen.findByText("current result");
    expect(oldSignal!.aborted).toBe(true);
    await act(async () => {
      old.resolve(Response.json(logResponse([row("retired result")])));
      await old.promise;
    });
    expect(screen.queryByText("retired result")).toBeNull();
    expect(screen.getByText("current result")).toBeTruthy();
  });

  it("shows search failures instead of stale rows or fabricated results", async () => {
    const f = fixture(signedIn, async (input, init) => {
      if (String(input).endsWith("/logs/search"))
        return JSON.parse(String(init?.body)).bodyContains
          ? new Response("unavailable", { status: 503 })
          : Response.json(logResponse([row("previous result")]));
      return withSink(input);
    });
    show(f.runtime);
    await screen.findByText("previous result");
    fireEvent.change(screen.getByLabelText("Body contains"), {
      target: { value: "new search" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Search logs" }));
    await screen.findByText("Could not search logs");
    expect(
      screen.getByText("The service is unavailable. Try again shortly."),
    ).toBeTruthy();
    expect(screen.queryByText("previous result")).toBeNull();
  });

  it("never opens tenant screens before installation approval", async () => {
    const f = fixture(signedIn, async (input) =>
      String(input).includes("/api/apps/user/installation")
        ? Response.json({
            ...installation,
            installation: { ...installation.installation, status: "requested" },
          })
        : platformResponse(input),
    );
    show(f.runtime);
    await screen.findByText("Waiting for approval");
    expect(
      screen
        .getByRole("link", { name: "Open installation setup" })
        .getAttribute("href"),
    ).toBe(installation.configurationUrl);
    expect(
      f.request.mock.calls.some(([input]) =>
        String(input).includes("/api/sinks"),
      ),
    ).toBe(false);
  });

  it("clears sink and log data on a session change even with work in flight", async () => {
    const f = fixture(signedIn, withSink);
    show(f.runtime);
    await screen.findByRole("heading", { name: "Explore logs" });
    act(() => f.emit({ status: "signed-out" }));
    expect(screen.queryByRole("heading", { name: "Explore logs" })).toBeNull();
    expect(screen.queryByRole("button", { name: /^Sink: / })).toBeNull();
  });

  it("updates settings with the exact expected revision through the generated PATCH route", async () => {
    const updates: unknown[] = [];
    const f = fixture(signedIn, async (input, init) => {
      if (init?.method === "PATCH") {
        const request = JSON.parse(String(init.body));
        updates.push(request);
        return Response.json({ ...sink, ...request, revision: "2" });
      }
      return withSink(input);
    });
    show(f.runtime);
    await openSinkView("Manage");
    await screen.findByText("Sink settings");
    fireEvent.click(screen.getByText("Sink settings"));
    fireEvent.change(screen.getByLabelText("Sink name"), {
      target: { value: "Production paused" },
    });
    expect(screen.getByLabelText<HTMLInputElement>("Producer Workload ID").value)
      .toBe("work_producer");
    fireEvent.change(screen.getByLabelText("Intake state"), {
      target: { value: "suspended" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save settings" }));
    await screen.findByRole("button", { name: "Sink: Production paused" });
    expect(updates).toEqual([
      {
        expectedRevision: "1",
        name: "Production paused",
        allowedProducerIds: ["work_producer"],
        lifecycle: "suspended",
      },
    ]);
  });

  it("preserves the creation ID across an unchanged retry and sends no credentials in the payload", async () => {
    const requests: { id: string; body: unknown }[] = [];
    const projects = deferred<Response>();
    let projectRequests = 0;
    let created = false;
    const f = fixture(signedIn, async (input, init) => {
      const path = new URL(String(input)).pathname;
      if (path.endsWith("/projects/list")) {
        projectRequests += 1;
        return projects.promise;
      }
      if (path === "/api/sinks/list")
        return Response.json({ sinks: created ? [sink] : [] });
      if (init?.method === "PUT" && path.startsWith("/api/sinks/")) {
        requests.push({
          id: path.split("/").at(-1)!,
          body: JSON.parse(String(init.body)),
        });
        if (requests.length === 1)
          return new Response("unavailable", {
            status: 503,
            headers: { "retry-after": "120" },
          });
        created = true;
        return Response.json({ ...sink, id: requests[0].id });
      }
      if (path.startsWith("/api/sinks/") && init?.method === "GET")
        return Response.json({ ...sink, id: requests[0]?.id ?? sink.id });
      if (path.endsWith("/logs/search")) return Response.json(logResponse());
      return platformResponse(input);
    });
    show(f.runtime);
    await screen.findByRole("heading", { name: "Create a logs sink" });
    fireEvent.change(screen.getByLabelText("Sink name"), {
      target: { value: "Production" },
    });
    const projectField = () =>
      screen.getByRole<HTMLButtonElement>("combobox", { name: "Project" });
    const loadingProject = projectField();
    const create = screen.getByRole<HTMLButtonElement>("button", {
      name: "Create sink",
    });
    expect(loadingProject.disabled).toBe(true);
    expect(loadingProject.textContent).toBe("Loading projects…");
    expect(loadingProject.getAttribute("aria-busy")).toBe("true");
    expect(create.disabled).toBe(true);
    fireEvent.click(create);
    expect(requests).toHaveLength(0);

    projects.resolve(await platformResponse("https://api.example/projects/list"));
    await waitFor(() => expect(projectField().disabled).toBe(false));
    expect(create.disabled).toBe(true);
    fireEvent.keyDown(projectField(), { key: "ArrowDown" });
    const option = await screen.findByRole("option", {
      name: /Production.*project_one/,
    });
    fireEvent.click(option);
    expect(create.disabled).toBe(false);
    expect(projectRequests).toBe(1);
    fireEvent.change(screen.getByLabelText("Producer Workload ID"), {
      target: { value: "work_one, work_two" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Create sink" }));
    await screen.findByText("Could not create sink");
    fireEvent.click(screen.getByRole("button", { name: "Create sink" }));
    await screen.findByRole("heading", { name: "Collector setup" });
    expect(window.location.pathname).toBe(
      `/explore/${requests[0].id}/manage/collector`,
    );
    expect(screen.queryByRole("heading", { name: "Explore logs" })).toBeNull();
    expect(requests).toHaveLength(2);
    expect(requests[1].id).toBe(requests[0].id);
    expect(requests[0].body).toEqual({
      name: "Production",
      projectId: "project_one",
      allowedProducerIds: ["work_one", "work_two"],
    });
  });
});

describe("search and producer input semantics", () => {
  it("preserves nanoseconds and literal case-sensitive body text", () => {
    const query = searchRequest(
      {
        minutes: "60",
        service: " checkout ",
        severity: "17",
        body: "  literal ",
        limit: "250",
      },
      1_700_000_000_000,
    );
    expect(query).toEqual({
      startTimeUnixNano: "1699996400000000000",
      endTimeUnixNano: "1700000000000000000",
      serviceName: " checkout ",
      minimumSeverity: 17,
      bodyContains: "  literal ",
      limit: 250,
    });
    expect(timestamp("1700000000000000001")).toBe(
      "2023-11-14T22:13:20.000000001Z",
    );
    expect(timestamp("0")).toBe("Unknown time");
  });
  it("rejects invalid bounds and normalizes a bounded Workload allowlist", () => {
    expect(() =>
      searchRequest({
        minutes: "60",
        service: "",
        severity: "0",
        body: "",
        limit: "2001",
      }),
    ).toThrow(/row limit/);
    expect(producerIds("work_one, work_two work_one")).toEqual([
      "work_one",
      "work_two",
    ]);
    expect(() => producerIds("user_not_a_producer")).toThrow(/work_/);
    expect(() =>
      producerIds(Array.from({ length: 65 }, (_, i) => `work_${i}`).join(",")),
    ).toThrow(/64/);
  });
});

describe("Collector producer origin", () => {
  it("uses a configured application audience for another stack", () => {
    const f = fixture(signedIn, withSink, {
      VITE_O11Y_APP_AUDIENCE: "https://api.example/apps/client_ui",
    });
    expect(f.runtime.config.appAudience).toBe("https://api.example/apps/client_ui");
    expect(fixture(signedIn, withSink, { VITE_O11Y_APP_AUDIENCE: "" }).runtime.config.appAudience).toBe(
      "https://api.spiraldb.dev/apps/client_ui",
    );
    expect(() =>
      fixture(signedIn, withSink, {
        VITE_O11Y_APP_AUDIENCE: "http://api.example/apps/client_ui",
      }),
    ).toThrow(/VITE_O11Y_APP_AUDIENCE/);
  });

  it("keeps HTTP local exploration usable while withholding invalid producer setup", async () => {
    const f = fixture(
      signedIn,
      async (input) =>
        String(input).endsWith("/logs/search")
          ? Response.json(logResponse([row("local HTTP exploration")]))
          : withSink(input),
      { VITE_O11Y_ORIGIN: undefined },
    );
    expect(f.runtime.config.o11yOrigin).toBe(window.location.origin);
    expect(window.location.protocol).toBe("http:");
    show(f.runtime);
    await screen.findByText("local HTTP exploration");
    await openSettingsSection("Collector");
    await screen.findByText("Set a public ingest address");
    expect(
      screen.getByText(/This deployment needs its public HTTPS ingest address/),
    ).toBeTruthy();
    expect(document.querySelector(".collector-setup pre")).toBeNull();
    expect(
      screen.queryByRole("button", { name: "Copy Collector configuration" }),
    ).toBeNull();
    expect(
      screen.queryByText(`${window.location.origin}/sinks/${sink.id}`),
    ).toBeNull();
    const calls = f.request.mock.calls.filter(([input]) =>
      new URL(String(input)).pathname.startsWith("/api/sinks"),
    );
    expect(calls.length).toBeGreaterThan(0);
    expect(
      calls.every(
        ([input]) => new URL(String(input)).origin === window.location.origin,
      ),
    ).toBe(true);
  });

  it("copies an application-audience JWT grant with the sink endpoint and enabled pipelines", async () => {
    const enabled = {
      ...sink,
      traces: {
        tableId: "00000000-0000-4000-8000-000000000004",
        binding: { ...sink.logsBinding, path: "spans" },
      },
      metrics: {
        tableId: "00000000-0000-4000-8000-000000000005",
        binding: { ...sink.logsBinding, path: "points" },
      },
    };
    const f = fixture(
      signedIn,
      async (input) => {
        const path = new URL(String(input)).pathname;
        if (path === "/api/sinks/list") return Response.json({ sinks: [enabled] });
        if (path === `/api/sinks/${sink.id}`) return Response.json(enabled);
        return withSink(input);
      },
      { VITE_SPIRAL_AUTH_URL: "https://auth.example/spiral" },
    );
    const writeText = vi.fn().mockResolvedValue(undefined);
    const previous = Object.getOwnPropertyDescriptor(navigator, "clipboard");
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    try {
      show(f.runtime);
      await openSettingsSection("Collector");
      await screen.findByRole("heading", { name: "Collector setup" });
      fireEvent.click(
        screen.getByRole("button", { name: "Copy Collector configuration" }),
      );
      await screen.findByText("Configuration copied.");
      const config = document.querySelector(".collector-setup pre.collector-config")!.textContent!;
      expect(writeText).toHaveBeenCalledExactlyOnceWith(config);
      const sinkUrl = `https://ingest.example/sinks/${sink.id}`;
      const tokenUrl = "https://auth.example/spiral/oauth/token";
      expect(config).toContain(`endpoint: "${sinkUrl}"`);
      // Spiral assigns the app `<stack API>/apps/<app_id>`; new Collectors name only that.
      expect(config).toContain(
        'resource: ["https://api.spiraldb.dev/apps/client_ui"]',
      );
      expect(config).not.toContain('resource: ["https://ingest.example"]');
      expect(config).not.toContain(`resource: ["${sinkUrl}"]`);
      // A Workload's own audience list no longer gates app-audience tokens.
      expect(screen.queryByRole("button", { name: "Copy audience" })).toBeNull();
      expect(screen.queryByText(/add this application's audience/)).toBeNull();
      expect(config).toContain(`token_url: "${tokenUrl}"`);
      expect(config).toContain('audience: "https://auth.example/spiral"');
      expect(config).toContain("authenticator: oauth2client/spiral");
      expect(config).toContain("extensions: [oauth2client/spiral]");
      expect(config).toContain("exporters: [otlp_http/o11y]");
      expect(config).toContain(
        "grant_type: urn:ietf:params:oauth:grant-type:jwt-bearer",
      );
      expect(config).toContain('client_id: "work_producer"');
      expect(config).toContain(
        "client_certificate_key_file: /etc/otelcol/collector.pem",
      );
      expect(config).toContain(
        'client_certificate_key_id: "${env:SPIRAL_WORKLOAD_KEY_ID}"',
      );
      expect(config).toContain("expiry_buffer: 10s");
      expect(config).not.toContain("bearertokenauth");
      expect(config).toContain("compression: none");
      expect(config).toContain("sending_queue:\n      enabled: false");
      for (const signal of ["logs", "traces", "metrics"])
        expect(config).toContain(`    ${signal}:`);
      expect(config).not.toContain("delegated-user-token");
      expect(screen.queryByText("Set a public ingest address")).toBeNull();
    } finally {
      if (previous) Object.defineProperty(navigator, "clipboard", previous);
      else Reflect.deleteProperty(navigator, "clipboard");
    }
  });
});
