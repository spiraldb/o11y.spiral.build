import { describe, expect, it } from "vitest";
import {
  O11yInvalidArgumentError,
  O11yQueryBudgetExceededError,
  O11yUnsupportedQueryError,
  type Objects,
} from "@o11y/api";
import {
  chartLines,
  explorerError,
  explorerParams,
  explorerSearch,
  emptyQuery,
  nanoWindow,
  timeWindow,
  autoInterval,
  bucketCount,
  DEFAULT_STATE,
  MAX_BUCKETS,
  MAX_FILTERS,
  MAX_FILTER_VALUES,
  MAX_GROUP_BY,
  parseExplorerParams,
  seriesRequest,
  familyDefault,
  spaceDefault,
  timeAggregationLabel,
  timeAggregationsFor,
  timeseriesRequest,
  valueFormat,
  valueTicks,
  brushRange,
  type ExplorerState,
  type MetricQuery,
} from "./metrics-explorer-model.ts";

const query: MetricQuery = {
  id: "a",
  metric: "http.server.request.duration",
  filters: [
    { source: "resource", key: "service.name", values: ["checkout", "cart"], negate: false },
    { source: "point", key: "http.route", values: ["/api/a:b", "x,y"], negate: true },
  ],
  groupBy: [
    { source: "point", key: "http.route" },
    { source: "resource", key: "host.name" },
  ],
  timeAggregation: "rate",
  spaceAggregation: "max",
};
const state: ExplorerState = {
  queries: [query],
  formulas: [],
  hidden: [],
  intervalSeconds: 60,
  range: { kind: "absolute", startMs: 1_700_000_000_000, endMs: 1_700_003_600_000 },
};
const window = nanoWindow({ startMs: 1_700_000_000_000, endMs: 1_700_003_600_000 });

function envelope(name: string) {
  return {
    errorCode: "FAILED_PRECONDITION",
    errorName: `O11Y:${name}`,
    errorInstanceId: "00000000-0000-4000-8000-000000000009",
    parameters: {},
  } as ConstructorParameters<typeof O11yQueryBudgetExceededError>[0];
}

describe("URL state", () => {
  it("round-trips filters, negation, group-by, aggregations, interval and range", () => {
    const params = explorerParams(state);
    expect(parseExplorerParams(new URLSearchParams(params.toString()))).toEqual(state);
    expect(params.getAll("filter")).toEqual([
      "r:service.name:checkout,cart",
      "!p:http.route:%2Fapi%2Fa%3Ab,x%2Cy",
    ]);
  });

  it("round-trips several queries, formulas and hidden rows, keeping letters", () => {
    const several: ExplorerState = {
      ...state,
      queries: [
        query,
        { ...emptyQuery("c"), metric: "http.server.requests", groupBy: query.groupBy },
      ],
      formulas: [
        { id: "f1", expression: "a + c" },
        { id: "f2", expression: "(a - c) / c * 100" },
      ],
      hidden: ["a", "f2"],
    };
    const search = explorerSearch(several);
    expect(search).toContain("c.metric=http.server.requests&c.by=p:http.route");
    expect(search).toContain("f1=a%20%2B%20c");
    expect(search).toContain("hide=a,f2");
    expect(parseExplorerParams(new URLSearchParams(search))).toEqual(several);
    const withoutA = { ...several, queries: several.queries.slice(1), formulas: [], hidden: [] };
    expect(parseExplorerParams(new URLSearchParams(explorerSearch(withoutA)))).toEqual(withoutA);
  });

  it("reads a single-query link as query a and writes it the same way", () => {
    const link = "metric=cpu&by=r:host.name&time=max&range=4h";
    const parsed = parseExplorerParams(new URLSearchParams(link));
    expect(parsed).toEqual({
      queries: [
        {
          ...emptyQuery("a"),
          metric: "cpu",
          groupBy: [{ source: "resource", key: "host.name" }],
          timeAggregation: "max",
        },
      ],
      formulas: [],
      hidden: [],
      range: { kind: "relative", key: "4h" },
    });
    expect(explorerSearch(parsed)).toBe(link);
    expect(explorerSearch(DEFAULT_STATE)).toBe("");
    expect(parseExplorerParams(new URLSearchParams(""))).toEqual(DEFAULT_STATE);
  });

  it("drops malformed entries and clamps to the server's limits", () => {
    const parsed = parseExplorerParams(
      new URLSearchParams(
        "metric=cpu&filter=x:bad:1&filter=r:host.name:&by=q:host&time=p99&space=median&interval=7&from=5&to=1&hide=z&f9=a",
      ),
    );
    expect(parsed).toEqual({ ...DEFAULT_STATE, queries: [{ ...emptyQuery("a"), metric: "cpu" }] });
    const tooLong = parseExplorerParams(
      new URLSearchParams(`from=0&to=${8 * 24 * 60 * 60_000}`),
    );
    expect(tooLong.range).toEqual({ kind: "relative", key: "1h" });
    const wide = new URLSearchParams("metric=cpu");
    for (let index = 0; index < 25; index++) {
      wide.append("filter", `r:k${index}:${Array.from({ length: 120 }, (_, v) => v).join(",")}`);
      wide.append("by", `p:t${index}`);
    }
    const clamped = parseExplorerParams(wide).queries[0];
    expect(clamped.filters).toHaveLength(MAX_FILTERS);
    expect(clamped.filters[0].values).toHaveLength(MAX_FILTER_VALUES);
    expect(clamped.groupBy).toHaveLength(MAX_GROUP_BY);
  });
});

describe("requests", () => {
  it("builds the timeseries request from the query, window and shared interval", () => {
    expect(timeseriesRequest(query, window, 60)).toEqual({
      metricName: "http.server.request.duration",
      startTimeUnixNano: "1700000000000000000",
      endTimeUnixNano: "1700003600000000000",
      filters: [
        { tag: { source: "resource", key: "service.name" }, values: ["checkout", "cart"] },
        { tag: { source: "point", key: "http.route" }, values: ["/api/a:b", "x,y"], negate: true },
      ],
      groupBy: [
        { source: "point", key: "http.route" },
        { source: "resource", key: "host.name" },
      ],
      intervalNanos: "60000000000",
      timeAggregation: "rate",
      spaceAggregation: "max",
    });
    expect(timeseriesRequest({ ...emptyQuery("b"), metric: "cpu" }, window, 300)).toEqual({
      metricName: "cpu",
      ...window,
      filters: [],
      groupBy: [],
      intervalNanos: "300000000000",
    });
  });

  it("lists series with the same window and filters", () => {
    expect(seriesRequest(query, window)).toEqual({
      metricName: query.metric,
      ...window,
      filters: timeseriesRequest(query, window, 60).filters,
    });
  });

  it("anchors relative ranges and rejects a missing metric or a window over seven days", () => {
    expect(timeWindow({ kind: "relative", key: "15m" }, 1_700_000_900_000)).toEqual({
      startTimeUnixNano: "1700000000000000000",
      endTimeUnixNano: "1700000900000000000",
    });
    expect(() => timeseriesRequest({ ...query, metric: "" }, window, 60)).toThrow(/metric/);
    expect(() => timeWindow({ kind: "absolute", startMs: 0, endMs: 7 * 86_400_000 + 1 }, 0)).toThrow(
      /seven days/,
    );
  });

  it("chooses the server's automatic interval from the aligned window", () => {
    const hour = 3_600_000;
    expect(autoInterval({ startMs: 0, endMs: 5 * hour })).toBe(60);
    // Aligning the start down to the minute adds a bucket: 301 one-minute buckets is too many.
    expect(bucketCount({ startMs: 30_000, endMs: 30_000 + 5 * hour }, 60)).toBe(301);
    expect(autoInterval({ startMs: 30_000, endMs: 30_000 + 5 * hour })).toBe(120);
    expect(autoInterval({ startMs: 0, endMs: 7 * 24 * hour })).toBe(3600);
    expect(bucketCount({ startMs: 0, endMs: 7 * 24 * hour }, 60)).toBeGreaterThan(MAX_BUCKETS);
  });

  it("offers only the time aggregations the server accepts for the shape", () => {
    const counter = { family: "sum", isMonotonic: true, aggregationTemporality: 2 };
    expect(timeAggregationsFor({ family: "gauge" })).toEqual(["avg", "min", "max", "sum", "count"]);
    expect(timeAggregationsFor(counter).slice(0, 2)).toEqual(["rate", "increase"]);
    expect(timeAggregationsFor({ ...counter, isMonotonic: false })).not.toContain("rate");
    expect(timeAggregationsFor({ ...counter, aggregationTemporality: 0 })).not.toContain("rate");
    for (const family of ["histogram", "exponential_histogram", "summary"])
      expect(timeAggregationsFor({ family, aggregationTemporality: 1 })).toEqual([
        "rate",
        "increase",
        "avg",
        "sum",
      ]);
    expect(familyDefault({ ...counter, isMonotonic: false })).toBe("avg");
    expect(familyDefault({ family: "summary" })).toBe("rate");
    expect(timeAggregationLabel("avg", "histogram")).toBe("mean observation");
    expect(timeAggregationLabel("sum", "histogram")).toBe("observation sum");
    expect(spaceDefault({ family: "gauge" })).toBe("avg");
    expect(spaceDefault({ family: "histogram" })).toBe("sum");
    expect(timeAggregationLabel("rate", "sum")).toBe("as rate");
  });
});

describe("value formats", () => {
  it("writes durations, sizes and percentages in their units", () => {
    expect(valueFormat("ms", "gauge", "avg").format(250)).toBe("250 ms");
    expect(valueFormat("ms", "gauge", "avg").format(1500)).toBe("1.5 s");
    expect(valueFormat("s", "histogram", "avg").format(0.012)).toBe("12 ms");
    expect(valueFormat("By", "gauge", "avg").format(3 * 1024 * 1024)).toBe("3 MiB");
    expect(valueFormat("KiBy", "gauge", "max").format(2)).toBe("2 KiB");
    expect(valueFormat("%", "gauge", "avg").format(42.5)).toBe("42.5%");
    expect(valueFormat("1", "gauge", "avg").format(3)).toBe("3");
  });

  it("adds per second to rates and to units already per second", () => {
    const bytes = valueFormat("By", "sum", "rate");
    expect(bytes.format(2048)).toBe("2 KiB/s");
    expect(bytes.label).toBe("B/s");
    expect(valueFormat("By/s", "gauge", "avg").format(1024)).toBe("1 KiB/s");
    expect(valueFormat("{request}", "sum", "rate").format(12.5)).toBe("12.5 request/s");
    expect(valueFormat("1", "sum", "rate").label).toBe("per second");
  });

  it("drops the unit where the value counts observations or points", () => {
    expect(valueFormat("ms", "histogram", "rate").format(4)).toBe("4/s");
    expect(valueFormat("ms", "histogram", "increase").format(40)).toBe("40");
    expect(valueFormat("ms", "gauge", "count").format(7)).toBe("7");
    expect(valueFormat("{request}", "sum", "increase").format(9)).toBe("9 request");
  });

  it("puts y ticks on round steps of the unit", () => {
    const format = valueFormat("By", "gauge", "avg");
    const { ticks, domain } = valueTicks(100, 1000, format.tickStep);
    expect(domain[0]).toBeLessThanOrEqual(100);
    expect(domain[1]).toBeGreaterThanOrEqual(1000);
    expect(ticks.every((tick) => tick % 256 === 0)).toBe(true);
    expect(domain[0]).toBe(0);
    expect(valueTicks(-5, -2, (raw) => raw).domain[1]).toBe(0);
  });
});

describe("zoom", () => {
  const plot = { startMs: 1_000_000, intervalMs: 60_000, bucketCount: 4 };
  it("selects whole buckets from the drag's start to its end", () => {
    expect(brushRange(plot, 0.4, 0.7)).toEqual({
      kind: "absolute",
      startMs: 1_060_000,
      endMs: 1_180_000,
    });
    expect(brushRange(plot, 1, 2 / 3)).toEqual({
      kind: "absolute",
      startMs: 1_120_000,
      endMs: 1_240_000,
    });
  });
  it("keeps at least one bucket and ignores the whole chart", () => {
    expect(brushRange(plot, 0.34, 0.35)).toMatchObject({ startMs: 1_060_000, endMs: 1_120_000 });
    expect(brushRange(plot, 0, 1)).toBeUndefined();
    expect(brushRange({ ...plot, bucketCount: 1 }, 0, 1)).toBeUndefined();
  });
});

describe("lines", () => {
  const tag = (value: string): Objects.O11yMetricTag => ({
    source: "resource",
    key: "service.name",
    value,
  });
  const response = (series: Objects.O11yMetricTimeseries[]) =>
    ({
      bucketCount: 4,
      intervalNanos: "60000000000",
      startTimeUnixNano: "0",
      definition: { metricName: "cpu", unit: "1", family: "gauge" },
      timeAggregation: "avg",
      spaceAggregation: "avg",
      matchedSeries: series.length,
      series,
      tableId: "t",
      versionId: "v",
    }) as Objects.O11yQueryMetricTimeseriesResponse;

  it("fills absent buckets with gaps and sorts by average", () => {
    const { lines, total } = chartLines(
      response([
        { group: [tag("low")], seriesCount: 1, points: [{ bucket: 0, value: 1 }, { bucket: 3, value: 3 }] },
        { group: [tag("")], seriesCount: 2, points: [{ bucket: 1, value: 10 }] },
      ]),
      "cpu",
    );
    expect(total).toBe(2);
    expect(lines.map((line) => line.name)).toEqual(["service.name:N/A", "service.name:low"]);
    expect(lines[1].values).toEqual([1, null, null, 3]);
    expect(lines[1]).toMatchObject({ avg: 2, min: 1, max: 3, last: 3 });
    expect(new Set(lines.map((line) => line.id)).size).toBe(2);
  });

  it("caps rendered lines", () => {
    const many = Array.from({ length: 60 }, (_, index) => ({
      group: [tag(String(index))],
      seriesCount: 1,
      points: [{ bucket: 0, value: index }],
    }));
    const { lines, total } = chartLines(response(many), "cpu");
    expect(total).toBe(60);
    expect(lines).toHaveLength(50);
    expect(lines[0].avg).toBe(59);
  });
});

describe("errors", () => {
  it("turns budget and unsupported errors into guidance", () => {
    expect(
      explorerError(new O11yQueryBudgetExceededError(envelope("QueryBudgetExceeded"), {}))
        .guidance,
    ).toMatch(/Add a tag filter, group by fewer tags/);
    expect(
      explorerError(new O11yUnsupportedQueryError(envelope("UnsupportedQuery"), {})).guidance,
    ).toMatch(/monotonic counters/);
    expect(
      explorerError(
        new O11yInvalidArgumentError(
          { ...envelope("InvalidArgument"), errorCode: "INVALID_ARGUMENT" },
          {},
        ),
      ).title,
    ).toBe("The query was not accepted");
  });
});
