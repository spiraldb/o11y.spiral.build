// @vitest-environment jsdom
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import type { Objects } from "@o11y/api";
import { afterEach, expect, it } from "vitest";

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
    | ((request: { startTimeUnixNano: string; endTimeUnixNano: string }) => Objects.O11ySummarizeLogsResponse) = summary(),
  httpColumnsAvailable = true,
) {
  const f = fixture(signedIn, async (input, init) => {
    const path = new URL(String(input)).pathname;
    if (path === "/api/sinks/list") return Response.json({ sinks: [sink] });
    if (path === `/api/sinks/${sink.id}`) return Response.json(sink);
    if (path.endsWith("/logs/search"))
      return Response.json({
        ...logResponse([row("summarized record")]),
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
  expect(counted).toEqual(filters);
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

  fireEvent.click(within(facets).getByText("Empty string"));
  await waitFor(() => expect(f.bodies("/logs/search")).toHaveLength(3));
  expect(f.bodies("/logs/search")[2].resourceFilters).toEqual([
    { columnName: "attr_environment", value: "" },
  ]);
  expect(within(facets).getByText(/4 in other values/).textContent).toContain(
    "more than 1,024 distinct values; listed counts can be low",
  );

  fireEvent.click(within(facets).getByTitle("Show Warn and more severe"));
  await waitFor(() => expect(f.bodies("/logs/search")).toHaveLength(4));
  expect(f.bodies("/logs/search")[3].minimumSeverity).toBe(13);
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
  fireEvent.doubleClick(bars);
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
});


it("keeps ordinary exploration available and disables HTTP controls before schema declaration", async () => {
  const f = explorer(summary({ httpStatusCodes: undefined }), false);
  show(f.runtime);
  await screen.findByText("12 matching logs");
  await screen.findByText("summarized record");
  expect(screen.queryByRole("heading", { name: "HTTP status" })).toBeNull();
  fireEvent.click(screen.getByText("Filter", { selector: "summary" }));
  expect((screen.getByRole("textbox", { name: "HTTP method" }) as HTMLInputElement).disabled).toBe(true);
  expect((screen.getByRole("textbox", { name: "HTTP status" }) as HTMLInputElement).disabled).toBe(true);
  expect(screen.getByText(/Ordinary log searches remain available/)).toBeTruthy();
});
