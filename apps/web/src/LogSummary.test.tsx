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
        counts: { ...base.severities, error: 0, info: 3 },
      },
      {
        startTimeUnixNano: "6000",
        counts: { ...base.severities, error: 9 },
      },
    ],
    services: {
      values: [
        { value: "checkout", count: 9 },
        { value: null, count: 3 },
      ],
      otherCount: 0,
      complete: true,
    },
    resourceFacets: [
      {
        columnName: "attr_environment",
        facet: { values: [{ value: "", count: 12 }], otherCount: 4, complete: false },
      },
    ],
    ...overrides,
  };
}

function explorer(response = summary()) {
  const f = fixture(signedIn, async (input) => {
    const path = new URL(String(input)).pathname;
    if (path === "/api/sinks/list") return Response.json({ sinks: [sink] });
    if (path === `/api/sinks/${sink.id}`) return Response.json(sink);
    if (path.endsWith("/logs/search"))
      return Response.json({
        ...logResponse([row("summarized record")]),
        resourceColumns: [
          { columnName: "attr_environment", attributeKey: "deployment.environment" },
        ],
      });
    if (path.endsWith("/logs/summary")) return Response.json(response);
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
    "more distinct values than tracked",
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

it("labels partial summaries and keeps search usable when counting fails", async () => {
  const partial = explorer(summary({ truncation: "time" }));
  show(partial.runtime);
  expect(await screen.findByText(/Partial: counting stopped after 10 seconds/)).toBeTruthy();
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
