// @vitest-environment jsdom
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import type { Objects } from "@o11y/api";
import { afterEach, expect, it, vi } from "vitest";

import {
  fixture,
  logResponse,
  platformResponse,
  resetRuntimeFixtures,
  row,
  show,
  signedIn,
  sink,
  summaryResponse,
} from "./test-support.tsx";
import { widened } from "./logs.tsx";

afterEach(resetRuntimeFixtures);

function summary(
  overrides: Partial<Objects.O11ySummarizeLogsResponse> = {},
): Objects.O11ySummarizeLogsResponse {
  const base = summaryResponse(12);
  return {
    ...base,
    bucketWidthNanos: "1000",
    buckets: [
      {
        startTimeUnixNano: "5000",
        counts: { ...base.severities, error: "0", info: "3" },
      },
      {
        startTimeUnixNano: "6000",
        counts: { ...base.severities, error: "9" },
      },
    ],
    services: {
      values: [
        { value: "checkout", count: "9" },
        { value: null, count: "3" },
      ],
      otherCount: "0",
      complete: true,
    },
    resourceFacets: [
      {
        columnName: "attr_environment",
        facet: { values: [{ value: "", count: "12" }], otherCount: "4", complete: false },
      },
    ],
    ...overrides,
  };
}

function explorer(
  response:
    | Objects.O11ySummarizeLogsResponse
    | ((request: Objects.O11ySummarizeLogsRequest) => Objects.O11ySummarizeLogsResponse) = summary(),
  searchRows = (_request: Objects.O11ySearchLogsRequest) => [row("summarized record")],
  httpColumnsAvailable = true,
) {
  const f = fixture(signedIn, async (input, init) => {
    const path = new URL(String(input)).pathname;
    if (path === "/api/sinks/list") return Response.json({ sinks: [sink] });
    if (path === `/api/sinks/${sink.id}`) return Response.json(sink);
    if (path.endsWith("/logs/search"))
      return Response.json({
        ...logResponse(searchRows(JSON.parse(String(init?.body)))),
        httpColumnsAvailable,
        resourceColumns: [
          { columnName: "attr_environment", attributeKey: "deployment.environment" },
        ],
      });
    if (path.endsWith("/logs/summary"))
      return Response.json(
        typeof response === "function" ? response(JSON.parse(String(init?.body))) : response,
      );
    return platformResponse(input);
  });
  const bodies = (suffix: string) =>
    f.request.mock.calls
      .filter(([input]) => String(input).endsWith(suffix))
      .map(([, init]) => JSON.parse(String(init?.body)));
  return { ...f, bodies };
}

it("summarizes exactly the searched window and filters without the row limit", async () => {
  const f = explorer();
  show(f.runtime);
  await screen.findByText("12 matching logs");
  const [search] = f.bodies("/logs/search");
  const [counted] = f.bodies("/logs/summary");
  const { limit, ...filters } = search;
  expect(limit).toBe(2_000);
  expect(counted).toEqual({ ...filters, excludeOwnFacetFilter: true });
  const volume = screen.getByRole("region", { name: "Log volume" });
  expect(within(volume).getByText("Error 12")).toBeTruthy();
  // An empty bucket cannot be zoomed into; a bucket with records can.
  expect(
    within(volume).getByRole("button", { name: /^Zoom to .*, 9 logs$/ }),
  ).toBeTruthy();
});

it("applies a facet value as an exact filter and searches immediately", async () => {
  const f = explorer();
  show(f.runtime);
  const facets = await screen.findByRole("complementary", { name: "Field values" });
  await within(facets).findByText("checkout");
  // Null cannot be expressed as an exact filter.
  expect(
    (within(facets).getByText("null").closest("button") as HTMLButtonElement).disabled,
  ).toBe(true);
  fireEvent.click(within(facets).getByText("checkout"));
  await waitFor(() => expect(f.bodies("/logs/search")).toHaveLength(2));
  expect(f.bodies("/logs/search")[1].serviceName).toBe("checkout");
  expect((screen.getByLabelText("Service name") as HTMLInputElement).value).toBe(
    "checkout",
  );

  fireEvent.click(await within(facets).findByText("Empty string"));
  await waitFor(() => expect(f.bodies("/logs/search")).toHaveLength(3));
  expect(f.bodies("/logs/search")[2].resourceFilters).toEqual([
    { columnName: "attr_environment", value: "" },
  ]);
  expect((await within(facets).findByText(/4 in other values/)).textContent).toContain(
    "more than 1,024 distinct values; listed counts can be low",
  );

  fireEvent.click(within(facets).getByTitle("Show Warn and more severe"));
  await waitFor(() => expect(f.bodies("/logs/search")).toHaveLength(4));
  expect(f.bodies("/logs/search")[3].minimumSeverity).toBe(13);
});

it("keeps counts for all levels while severity filters the rows in the displayed window", async () => {
  const records = Array.from({ length: 3_219 }, (_, index) => {
    if (index < 3_000)
      return { ...row("info message", String(index)), severityNumber: 9, severityText: "INFO" };
    if (index < 3_218)
      return { ...row("warn message", String(index)), severityNumber: 13, severityText: "WARN" };
    return row("error message", String(index));
  });
  const base = summaryResponse(records.length);
  const counts = { ...base.severities, error: "1", warn: "218", info: "3000" };
  const f = explorer(
    ({ startTimeUnixNano, minimumSeverity }) => ({
      ...base,
      severities: counts,
      buckets: [{ startTimeUnixNano, counts }],
      services: {
        values: [{
          value: "checkout",
          count: String(records.filter((record) => record.severityNumber >= (minimumSeverity ?? 0)).length),
        }],
        otherCount: "0",
        complete: true,
      },
    }),
    ({ minimumSeverity, limit }) =>
      records.filter((record) => record.severityNumber >= (minimumSeverity ?? 0)).slice(0, limit ?? undefined),
  );
  const now = Date.now();
  const clock = vi.spyOn(Date, "now").mockReturnValue(now);
  show(f.runtime);
  await screen.findByText("3,219 matching logs");
  await screen.findByText("2,000 rows returned");
  expect(screen.queryByText("error message")).toBeNull();
  const facets = within(screen.getByRole("complementary", { name: "Field values" }));
  const volume = within(screen.getByRole("region", { name: "Log volume" }));
  const initial = f.bodies("/logs/search")[0];
  clock.mockReturnValue(now + 60_000);
  fireEvent.click(facets.getByRole("button", { name: /^Error\s*1$/ }));
  await screen.findByText("1 row returned");
  expect(screen.getByText("error message")).toBeTruthy();
  expect(screen.queryByText("info message")).toBeNull();
  expect(f.bodies("/logs/search")[1]).toEqual({ ...initial, minimumSeverity: 17 });
  expect(facets.getByRole("button", { name: /^Info\s*3,000$/ })).toBeTruthy();
  expect(facets.getByRole("button", { name: /^checkout\s*1$/ })).toBeTruthy();
  expect(volume.getByText("3,219 logs across all severities")).toBeTruthy();
  expect(volume.getByText("Warn 218")).toBeTruthy();
  expect(volume.getByRole("button", { name: /3,219 logs$/ })).toBeTruthy();

  fireEvent.click(facets.getByRole("button", { name: /^Warn\s*218$/ }));
  await screen.findByText("219 rows returned");
  expect(f.bodies("/logs/search")[2]).toEqual({ ...initial, minimumSeverity: 13 });
  fireEvent.click(screen.getByRole("button", { name: "Remove severity filter" }));
  await screen.findByText("2,000 rows returned");
  expect(f.bodies("/logs/search")[3]).toEqual(initial);
  expect(f.bodies("/logs/summary").map((body) => body.minimumSeverity)).toEqual([undefined, 17, 13, undefined]);

  fireEvent.change(screen.getByLabelText("Minimum severity"), { target: { value: "17" } });
  await screen.findByText("1 row returned");
  fireEvent.click(await facets.findByRole("button", { name: /^checkout\s*1$/ }));
  await waitFor(() => expect(f.bodies("/logs/summary").at(-1)).toMatchObject({
    serviceName: "checkout", minimumSeverity: 17, excludeOwnFacetFilter: true,
  }));
  expect(f.bodies("/logs/search").at(-1)).toMatchObject({ serviceName: "checkout", minimumSeverity: 17 });

  fireEvent.click(screen.getByRole("button", { name: "Search logs" }));
  await waitFor(() => expect(f.bodies("/logs/summary")).toHaveLength(7));
});

it("keeps service and resource alternatives usable when the table has no matches", async () => {
  const columnName = "attr_environment";
  const records = [
    { service: "api", env: "prod" },
    { service: "api", env: "dev" },
    ...Array.from({ length: 4 }, () => ({ service: "worker", env: "dev" })),
  ];
  const counts = (values: string[]): Objects.O11yLogFacet => ({
    values: Array.from(new Set(values), (value) => ({
      value, count: String(values.filter((item) => item === value).length),
    })),
    otherCount: "0",
    complete: true,
  });
  const f = explorer(
    ({ serviceName, resourceFilters }) => {
      const env = resourceFilters?.[0]?.value;
      const inEnv = records.filter((record) => env === undefined || record.env === env);
      const inService = records.filter((record) => serviceName === undefined || record.service === serviceName);
      return {
        ...summaryResponse(inService.filter((record) => inEnv.includes(record)).length),
        services: counts(inEnv.map((record) => record.service)),
        resourceFacets: [{ columnName, facet: counts(inService.map((record) => record.env)) }],
      };
    },
    ({ serviceName, resourceFilters }) =>
      records.filter((record) =>
        (serviceName === undefined || record.service === serviceName) &&
        (!resourceFilters?.length || record.env === resourceFilters[0].value),
      ).map((record, index) => row(`${record.service} in ${record.env}`, String(index))),
  );
  show(f.runtime);
  const facets = within(await screen.findByRole("complementary", { name: "Field values" }));
  fireEvent.click(await facets.findByText("prod"));
  await facets.findByText("dev");
  // A typed value can have no matches with the selected environment.
  fireEvent.change(screen.getByLabelText("Service name"), { target: { value: "worker" } });
  await screen.findByText("0 rows returned");
  const service = await facets.findByRole("button", { name: /^api\s*1$/ });
  const env = facets.getByRole("button", { name: /^dev\s*4$/ });
  expect(f.bodies("/logs/summary").at(-1)).toMatchObject({
    excludeOwnFacetFilter: true, serviceName: "worker", resourceFilters: [{ columnName, value: "prod" }],
  });
  expect(env.querySelector<HTMLElement>(".log-facet-fill")?.style.width).toBe("100%");
  expect(service.querySelector<HTMLElement>(".log-facet-fill")?.style.width).toBe("100%");
  fireEvent.click(env);
  await screen.findByText("4 rows returned");
  fireEvent.click(await facets.findByText("api"));
  await waitFor(() => expect(f.bodies("/logs/search").at(-1)).toMatchObject({
    serviceName: "api", resourceFilters: [{ columnName, value: "dev" }],
    startTimeUnixNano: f.bodies("/logs/search")[0].startTimeUnixNano,
    endTimeUnixNano: f.bodies("/logs/search")[0].endTimeUnixNano,
  }));
});

it("hides the overview if the filtered search loses access to the sink", async () => {
  const f = fixture(signedIn, async (input, init) => {
    const path = new URL(String(input)).pathname;
    if (path === "/api/sinks/list") return Response.json({ sinks: [sink] });
    if (path === `/api/sinks/${sink.id}`) return Response.json(sink);
    if (path.endsWith("/logs/summary")) return Response.json(summary());
    if (path.endsWith("/logs/search"))
      return JSON.parse(String(init?.body)).minimumSeverity
        ? new Response(null, { status: 404 })
        : Response.json(logResponse([]));
    return platformResponse(input);
  });
  show(f.runtime);
  fireEvent.click(await screen.findByTitle("Show Error and more severe"));
  await screen.findByText("Could not search logs");
  expect(screen.queryByText("Error 12")).toBeNull();
  expect(screen.queryByTitle("Show Warn and more severe")).toBeNull();
});

it("zooms into a bucket as a fixed window that presets can clear", async () => {
  const f = explorer();
  show(f.runtime);
  const volume = await screen.findByRole("region", { name: "Log volume" });
  fireEvent.click(
    await within(volume).findByRole("button", { name: /, 9 logs$/ }),
  );
  await waitFor(() => expect(f.bodies("/logs/search")).toHaveLength(2));
  const zoomed = f.bodies("/logs/search")[1];
  expect([zoomed.startTimeUnixNano, zoomed.endTimeUnixNano]).toEqual(["6000", "7000"]);
  expect(f.bodies("/logs/summary")[1].startTimeUnixNano).toBe("6000");
  const picker = screen.getByLabelText("Time window") as HTMLSelectElement;
  expect(picker.value).toBe("correlation");
  expect(picker.selectedOptions[0].textContent).toMatch(/ UTC$/);
  expect(picker.title).toContain("(6000–7000 ns)");
  fireEvent.change(picker, { target: { value: "60" } });
  await waitFor(() => expect(f.bodies("/logs/search")).toHaveLength(3));
  const preset = f.bodies("/logs/search")[2];
  expect(BigInt(preset.endTimeUnixNano) - BigInt(preset.startTimeUnixNano)).toBe(
    3_600_000_000_000n,
  );
  expect((screen.getByLabelText("Time window") as HTMLSelectElement).value).toBe("60");
});

it("drags across the volume to zoom to a wall-clock range, and Escape cancels a drag", async () => {
  // Two buckets that split the searched window, so positions map to known times.
  const f = explorer(({ startTimeUnixNano, endTimeUnixNano }) => {
    const start = BigInt(startTimeUnixNano);
    const half = (BigInt(endTimeUnixNano) - start + 1n) / 2n;
    return summary({
      bucketWidthNanos: half.toString(),
      buckets: summary().buckets.map((bucket, index) => ({
        ...bucket,
        startTimeUnixNano: (start + half * BigInt(index)).toString(),
      })),
    });
  });
  show(f.runtime);
  const volume = await screen.findByRole("region", { name: "Log volume" });
  await within(volume).findByRole("button", { name: /, 9 logs$/ });
  const bars = volume.querySelector<HTMLElement>(".log-volume-bars")!;
  bars.getBoundingClientRect = () => new DOMRect(100, 0, 400, 52);
  const [first] = f.bodies("/logs/search");
  const start = BigInt(first.startTimeUnixNano);
  const end = BigInt(first.endTimeUnixNano);

  // Hovering shows the cursor's time and the count in the bar under it.
  fireEvent.pointerMove(bars, { clientX: 450 });
  expect(within(volume).getByText(/ UTC · 9 logs in bar$/)).toBeTruthy();

  // Escape abandons a drag without searching.
  fireEvent.pointerDown(bars, { button: 0, clientX: 150 });
  fireEvent.pointerMove(document, { clientX: 300 });
  expect(volume.querySelector(".log-volume-selection")).toBeTruthy();
  fireEvent.keyDown(document, { key: "Escape" });
  fireEvent.pointerUp(document, { clientX: 300 });
  expect(volume.querySelector(".log-volume-selection")).toBeNull();
  expect(f.bodies("/logs/search")).toHaveLength(1);

  // A quarter to three quarters of the bars, rounded outward to whole seconds.
  fireEvent.pointerDown(bars, { button: 0, clientX: 200 });
  fireEvent.pointerMove(document, { clientX: 400 });
  expect(within(volume).getByText(/UTC · \d+m/)).toBeTruthy();
  fireEvent.pointerUp(document, { clientX: 400 });
  await waitFor(() => expect(f.bodies("/logs/search")).toHaveLength(2));
  const second = 1_000_000_000n;
  const half = (end - start + 1n) / 2n;
  const at = (fraction: number) => start + BigInt(Math.round(Number(half) * fraction));
  const zoomed = f.bodies("/logs/search")[1];
  expect(BigInt(zoomed.startTimeUnixNano)).toBe((at(0.5) / second) * second);
  expect(BigInt(zoomed.endTimeUnixNano)).toBe(
    ((half + at(0.5) + second - 1n) / second) * second,
  );

  // Double-clicking returns to the window the drag zoomed from: the relative preset.
  const picker = screen.getByLabelText("Time window") as HTMLSelectElement;
  expect(picker.value).toBe("correlation");
  await within(volume).findByRole("button", { name: /, 9 logs$/ });
  fireEvent.doubleClick(volume.querySelector(".log-volume-bars")!);
  await waitFor(() => expect(f.bodies("/logs/search")).toHaveLength(3));
  const restored = f.bodies("/logs/search")[2];
  expect(BigInt(restored.endTimeUnixNano) - BigInt(restored.startTimeUnixNano)).toBe(
    3_600_000_000_000n,
  );
  expect(picker.value).toBe("60");
});

it("widens a fixed window around its center when there is no zoom to return to", () => {
  const now = 10_000n;
  // Centered while the result ends by now.
  expect(widened({ startTimeUnixNano: "4000", endTimeUnixNano: "6000" }, now)).toEqual({
    startTimeUnixNano: "3000",
    endTimeUnixNano: "7000",
  });
  // Shifted back rather than reaching past now.
  expect(widened({ startTimeUnixNano: "7000", endTimeUnixNano: "9000" }, now)).toEqual({
    startTimeUnixNano: "6000",
    endTimeUnixNano: "10000",
  });
  // A window already in the future is not pulled back before its own end.
  expect(widened({ startTimeUnixNano: "11000", endTimeUnixNano: "12000" }, now)).toEqual({
    startTimeUnixNano: "10000",
    endTimeUnixNano: "12000",
  });
});

it("prints exact counts past the old row cap and keeps search usable when counting fails", async () => {
  const large = explorer(summary({ matchedRows: "5000000000" }));
  show(large.runtime);
  expect(await screen.findByText("5,000,000,000 matching logs")).toBeTruthy();
  resetRuntimeFixtures();
  document.body.innerHTML = "";

  const f = fixture(signedIn, async (input) => {
    const path = new URL(String(input)).pathname;
    if (path === "/api/sinks/list") return Response.json({ sinks: [sink] });
    if (path === `/api/sinks/${sink.id}`) return Response.json(sink);
    if (path.endsWith("/logs/search"))
      return Response.json(logResponse([row("still searchable")]));
    if (path.endsWith("/logs/summary"))
      return Response.json({ code: "unavailable", message: "busy" }, { status: 503 });
    return platformResponse(input);
  });
  show(f.runtime);
  await screen.findByText("still searchable");
  expect(await screen.findByText(/^Volume unavailable:/)).toBeTruthy();
});

it("groups HTTP statuses over the filtered summary and applies an exact integer filter", async () => {
  const f = explorer(summary({
    httpStatusCodes: {
      values: [{ statusCode: "200", count: "11" }, { statusCode: null, count: "1" }],
      otherCount: "0",
      complete: true,
    },
  }));
  show(f.runtime);
  const facets = await screen.findByRole("complementary", { name: "Field values" });
  await within(facets).findByText("HTTP status");
  fireEvent.click(within(facets).getByRole("button", { name: /200.*11/ }));
  await waitFor(() => expect(f.bodies("/logs/search").at(-1)?.httpStatusCode).toBe("200"));
  await waitFor(() => expect(f.bodies("/logs/summary").at(-1)?.httpStatusCode).toBe("200"));
  fireEvent.click(screen.getByText("Filter", { selector: "summary" }));
  expect((screen.getByRole("textbox", { name: "HTTP method" }) as HTMLInputElement).disabled).toBe(false);
  expect(screen.queryByText(/save its settings first|General → Save settings/)).toBeNull();
});


it("keeps ordinary exploration available when HTTP columns are missing", async () => {
  const f = explorer(summary({ httpStatusCodes: undefined }), undefined, false);
  show(f.runtime);
  await screen.findByText("12 matching logs");
  await screen.findByText("summarized record");
  expect(screen.queryByRole("heading", { name: "HTTP status" })).toBeNull();
  fireEvent.click(screen.getByText("Filter", { selector: "summary" }));
  expect((screen.getByRole("textbox", { name: "HTTP method" }) as HTMLInputElement).disabled).toBe(true);
  expect((screen.getByRole("textbox", { name: "HTTP status" }) as HTMLInputElement).disabled).toBe(true);
  expect(screen.getByText(/HTTP columns are missing from this Table/)).toBeTruthy();
  expect(screen.queryByText(/save its settings first|General → Save settings/)).toBeNull();
});
