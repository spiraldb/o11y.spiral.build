import { describe, expect, it } from "vitest";
import {
  Binary,
  Bool,
  Float64,
  Int32,
  Int64,
  makeData,
  makeVector,
  Table as ArrowTable,
  Uint32,
  Uint64,
  Utf8,
  vectorFromArray,
  type DataType,
  type Vector,
} from "apache-arrow";

import golden from "./fixtures/signal-scan-options.json";
import { discoverMetricNames, searchMetricPoints, searchMetricSeries } from "./metrics.ts";
import { status, testQueries, testTable, type ScanLog } from "./testing.ts";
import type * as Wire from "./types.ts";
import { hex } from "./wire.ts";

const SINK = "01900000-0000-7000-8000-000000000001";
const TABLE = "01900000-0000-7000-8000-0000000000aa";
const VERSION = "01900000-0000-7000-8000-0000000000bb";
const PREFIX = new TextEncoder().encode("o11y/otel-series/v1\0");
const fromHex = (value: string) =>
  Uint8Array.from({ length: value.length / 2 }, (_, i) =>
    Number.parseInt(value.slice(i * 2, i * 2 + 2), 16),
  );
/** Stored keys of the metric `requests`: gauge, sum, histogram, exponential histogram, summary. */
const KEYS = golden.seriesKeys.map((value) => fromHex(value.key));

interface Point {
  sink?: string;
  name?: string;
  time?: bigint;
  service?: string | null;
  family?: number;
  temporality?: number | null;
  monotonic?: boolean | null;
  flags?: number;
  int?: bigint | null;
  double?: number | null;
  doubleBits?: bigint;
  count?: bigint | null;
  key?: Uint8Array;
  proto?: Uint8Array;
}

/** A nullable column of 64-bit values from raw bits, so NaN payloads survive. */
function words(type: DataType, values: (bigint | null)[]): Vector {
  const bitmap = new Uint8Array(Math.ceil(values.length / 8));
  values.forEach((value, i) => {
    if (value !== null) bitmap[i >> 3] |= 1 << (i & 7);
  });
  const bits = BigUint64Array.from(values, (value) => value ?? 0n);
  const data =
    type instanceof Float64
      ? new Float64Array(bits.buffer)
      : type instanceof Int64
        ? new BigInt64Array(bits.buffer)
        : bits;
  return makeVector(
    makeData({
      type,
      length: values.length,
      nullCount: values.filter((value) => value === null).length,
      data,
      nullBitmap: bitmap,
    } as never),
  );
}
const doubleBits = (value: number) => new BigUint64Array(Float64Array.of(value).buffer)[0];

function pointTable(points: Point[]): ArrowTable {
  const column = <T>(read: (p: Point) => T, type: DataType) =>
    vectorFromArray(points.map(read) as never[], type);
  const pick = <T>(value: T | undefined, fallback: T) => (value === undefined ? fallback : value);
  return new ArrowTable({
    sink_id: column((p) => p.sink ?? SINK, new Utf8()),
    metric_name: column((p) => p.name ?? "requests", new Utf8()),
    unit: column(() => "1", new Utf8()),
    description: column(() => "", new Utf8()),
    family: column((p) => p.family ?? 0, new Int32()),
    aggregation_temporality: column((p) => pick(p.temporality, null), new Int32()),
    is_monotonic: column((p) => pick(p.monotonic, null), new Bool()),
    start_time_unix_nano: words(new Uint64(), points.map(() => 0n)),
    time_unix_nano: words(new Uint64(), points.map((p) => p.time ?? 150n)),
    ingested_at_unix_nano: words(new Uint64(), points.map(() => 1000n)),
    flags: column((p) => p.flags ?? 0, new Uint32()),
    value_int: words(new Int64(), points.map((p) => pick(p.int, null))),
    value_double: words(
      new Float64(),
      points.map((p) =>
        p.doubleBits ?? (p.double === undefined ? doubleBits(1.5) : p.double === null ? null : doubleBits(p.double)),
      ),
    ),
    count: words(new Uint64(), points.map((p) => pick(p.count, null))),
    sum: words(new Float64(), points.map(() => null)),
    min: words(new Float64(), points.map(() => null)),
    max: words(new Float64(), points.map(() => null)),
    series_key: column((p) => p.key ?? KEYS[0], new Binary()),
    descriptor_key: column(() => Uint8Array.of(1), new Binary()),
    point_proto: column((p) => p.proto ?? Uint8Array.of(1), new Binary()),
    metric_descriptor_proto: column(() => Uint8Array.of(1), new Binary()),
    resource_proto: column(() => null, new Binary()),
    scope_proto: column(() => null, new Binary()),
    resource_schema_url: column(() => "", new Utf8()),
    scope_schema_url: column(() => "", new Utf8()),
    service_name: column((p) => pick(p.service, "checkout"), new Utf8()),
  });
}

const binding = { projectId: "project", branch: "main", path: "o11y/metrics" };
function sink(overrides: Partial<Wire.Sink> = {}): Wire.Sink {
  return {
    id: SINK,
    name: "sink",
    revision: "1",
    lifecycle: "active",
    allowedProducerIds: [],
    logsBinding: { ...binding, path: "o11y/logs" },
    logsTableId: "01900000-0000-7000-8000-0000000000ff",
    metrics: { binding, tableId: TABLE },
    ...overrides,
  } as Wire.Sink;
}
function fixture(points: Point[], options: { sink?: Wire.Sink } = {}) {
  const scans: ScanLog = [];
  const table = testTable(pointTable(points), { resourceId: TABLE, versionId: VERSION }, scans);
  return { queries: testQueries(table, options.sink ?? sink()), scans };
}
const window = { startTimeUnixNano: "100", endTimeUnixNano: "200" };

describe("searchMetricPoints", () => {
  it("selects one name or one exact series in the window and service, before the limit", async () => {
    const { queries, scans } = fixture([
      { time: 99n },
      { time: 100n, int: 1n, double: null },
      { name: "other" },
      { service: "billing" },
      { sink: "foreign" },
      { key: KEYS[1], family: 1, temporality: 2, monotonic: true, double: 2 },
      { time: 199n, int: 3n, double: null },
      { time: 200n },
    ]);
    const named = await searchMetricPoints(queries, SINK, {
      ...window,
      metricName: "requests",
      serviceName: "checkout",
    });
    expect(named).toMatchObject({ tableId: TABLE, versionId: VERSION, order: "stored" });
    expect(named.points.map((p) => p.timeUnixNano)).toEqual(["100", "150", "199"]);
    expect(named.points[0]).toEqual({
      metricName: "requests",
      unit: "1",
      description: "",
      family: "gauge",
      startTimeUnixNano: "0",
      timeUnixNano: "100",
      ingestedAtUnixNano: "1000",
      flags: 0,
      valueInt: "1",
      serviceName: "checkout",
      seriesKey: hex(KEYS[0]),
    });
    expect(named.points[1]).toMatchObject({
      family: "sum",
      aggregationTemporality: 2,
      isMonotonic: true,
      valueDoubleBits: String(doubleBits(2)),
    });
    expect(scans[0]).toMatchObject({ limit: 201n, batchRows: 64 });
    const series = await searchMetricPoints(queries, SINK, { ...window, seriesKey: hex(KEYS[1]) });
    expect(series.points.map((p) => p.family)).toEqual(["sum"]);
    const limited = await searchMetricPoints(queries, SINK, { ...window, metricName: "requests", limit: 2 });
    expect(limited.points).toHaveLength(2);
    expect(limited.truncation).toBe("points");
  });

  it("keeps the exact bits of doubles, and unsigned counts past 2^53", async () => {
    const nan = 0x7ff8_0000_dead_beefn;
    const { queries } = fixture([
      { doubleBits: nan },
      { double: -0 },
      { family: 2, temporality: 1, double: null, count: (1n << 53n) + 1n },
    ]);
    const response = await searchMetricPoints(queries, SINK, { ...window, metricName: "requests" });
    expect(response.points.map((p) => p.valueDoubleBits)).toEqual([
      String(nan),
      String(1n << 63n),
      undefined,
    ]);
    expect(response.points[2].count).toBe("9007199254740993");
  });

  it("fails for points that break the stored invariants", async () => {
    for (const point of [
      { int: 1n, double: 1 },
      { family: 2, temporality: 1, count: null, double: null },
      { family: 1, temporality: 3, monotonic: true },
      { family: 0, temporality: 1 },
      { family: 5 },
      { time: 0n },
    ] as Point[]) {
      const { queries } = fixture([{ ...point, time: point.time ?? 150n }]);
      const request = { startTimeUnixNano: "0", endTimeUnixNano: "200", metricName: "requests" };
      expect([point, await status(searchMetricPoints(queries, SINK, request))]).toEqual([point, 503]);
    }
    // A stale point records no value.
    const { queries } = fixture([{ flags: 1, double: null }]);
    expect((await searchMetricPoints(queries, SINK, { ...window, metricName: "requests" })).points).toHaveLength(1);
  });

  it("rejects invalid requests before reading", async () => {
    const { queries, scans } = fixture([{}]);
    for (const request of [
      { ...window },
      { ...window, metricName: "requests", seriesKey: hex(KEYS[0]) },
      { ...window, metricName: "" },
      { ...window, seriesKey: hex(KEYS[0]).toUpperCase() },
      { ...window, seriesKey: "abc" },
      { ...window, seriesKey: hex(Uint8Array.of(1, 2)) },
      { ...window, seriesKey: hex(Uint8Array.of(...PREFIX, ...new Uint8Array(64 * 1024))) },
      { ...window, metricName: "requests", serviceName: "" },
      { ...window, metricName: "requests", limit: 1001 },
      { startTimeUnixNano: "200", endTimeUnixNano: "200", metricName: "requests" },
    ])
      expect([request, await status(searchMetricPoints(queries, SINK, request))]).toEqual([request, 400]);
    expect(scans).toHaveLength(0);
  });

  it("answers missing for a sink without metrics", async () => {
    const { queries } = fixture([{}], { sink: sink({ metrics: null }) });
    expect(await status(searchMetricPoints(queries, SINK, { ...window, metricName: "requests" }))).toBe(404);
  });
});

describe("discoverMetricNames", () => {
  it("lists distinct names in the window in byte order, matching the prefix literally", async () => {
    const { queries } = fixture([
      { name: "zeta" },
      { name: "r%_\\x" },
      { name: "rX_\\x" },
      { name: "é" },
      { name: "a" },
      { name: "a" },
      { name: "b", time: 200n },
      { name: "c", service: "billing" },
    ]);
    const all = await discoverMetricNames(queries, SINK, window);
    expect(all).toMatchObject({ tableId: TABLE, versionId: VERSION });
    expect(all.names).toEqual(["a", "c", "r%_\\x", "rX_\\x", "zeta", "é"]);
    expect(all.truncation).toBeUndefined();
    const service = await discoverMetricNames(queries, SINK, { ...window, serviceName: "checkout" });
    expect(service.names).not.toContain("c");
    const prefix = await discoverMetricNames(queries, SINK, { ...window, namePrefix: "r%_\\" });
    expect(prefix.names).toEqual(["r%_\\x"]);
    const limited = await discoverMetricNames(queries, SINK, { ...window, limit: 2 });
    expect(limited).toMatchObject({ names: ["a", "c"], truncation: "names" });
  });

  it("rejects windows over seven days and invalid limits", async () => {
    const { queries, scans } = fixture([{}]);
    const week = 7n * 24n * 3600n * 1_000_000_000n;
    for (const request of [
      { startTimeUnixNano: "0", endTimeUnixNano: String(week + 1n) },
      { ...window, limit: 0 },
      { ...window, limit: 201 },
      { ...window, namePrefix: "" },
    ])
      expect(await status(discoverMetricNames(queries, SINK, request))).toBe(400);
    expect(
      await status(discoverMetricNames(queries, SINK, { startTimeUnixNano: "0", endTimeUnixNano: String(week) })),
    ).toBe(200);
    expect(scans).toHaveLength(1);
  });
});

describe("searchMetricSeries", () => {
  const request = { ...window, metricName: "requests", filters: [] as Wire.MetricTagFilter[] };
  const series = () =>
    fixture([
      { key: KEYS[0] },
      { key: KEYS[0] },
      { key: KEYS[1], family: 1, temporality: 2, monotonic: true },
      { key: KEYS[2], family: 2, temporality: 1, double: null, count: 1n },
      { key: KEYS[4], family: 4, double: null, count: 1n, time: 200n },
    ]);
  const route = (values: string[], negate?: boolean): Wire.MetricTagFilter => ({
    tag: { source: "point", key: "route" },
    values,
    negate,
  });

  it("decodes the window's series into descriptors and tag values", async () => {
    const { queries } = series();
    const response = await searchMetricSeries(queries, SINK, request);
    expect(response).toMatchObject({ tableId: TABLE, versionId: VERSION, totalSeries: 3, matchedSeries: 3 });
    expect(response.definitions).toEqual([
      { metricName: "requests", unit: "1", family: "gauge" },
      { metricName: "requests", unit: "1", family: "sum", aggregationTemporality: 2, isMonotonic: true },
      { metricName: "requests", unit: "1", family: "histogram", aggregationTemporality: 1 },
    ]);
    expect(response.tags[0]).toEqual({
      tag: { source: "resource", key: "service.name" },
      values: ["svc"],
      valuesTruncated: false,
    });
    expect(response.tags.find((t) => t.tag.key === "route")?.values).toEqual(["histogram", "sum"]);
    expect(response.tags.find((t) => t.tag.key === "d4")?.values).toEqual(["-inf"]);
  });

  it("filters series by tag text; a missing tag matches only a negated filter", async () => {
    const { queries } = series();
    const sum = await searchMetricSeries(queries, SINK, { ...request, filters: [route(["sum"])] });
    expect(sum).toMatchObject({ totalSeries: 3, matchedSeries: 1 });
    expect(sum.definitions.map((d) => d.family)).toEqual(["sum"]);
    const notSum = await searchMetricSeries(queries, SINK, { ...request, filters: [route(["sum"], true)] });
    expect(notSum.definitions.map((d) => d.family)).toEqual(["gauge", "histogram"]);
    const none = await searchMetricSeries(queries, SINK, { ...request, filters: [route([])] });
    expect(none.matchedSeries).toBe(0);
  });

  it("fails for a stored key of another metric", async () => {
    const { queries } = fixture([{ name: "other", key: KEYS[0] }]);
    expect(await status(searchMetricSeries(queries, SINK, { ...request, metricName: "other" }))).toBe(503);
  });

  it("rejects invalid filters before reading", async () => {
    const { queries, scans } = series();
    for (const filters of [
      [{ tag: { source: "scope", key: "k" }, values: [] }],
      [{ tag: { source: "point", key: "" }, values: [] }],
      [route(Array.from({ length: 101 }, String))],
      Array.from({ length: 21 }, () => route(["x"])),
    ])
      expect(await status(searchMetricSeries(queries, SINK, { ...request, filters }))).toBe(400);
    expect(scans).toHaveLength(0);
  });
});
