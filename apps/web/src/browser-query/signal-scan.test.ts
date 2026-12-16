import { describe, expect, it } from "vitest";
import { encodeExpression, type Emit, type Expression } from "@spiraldb/sdk";

import golden from "./fixtures/signal-scan-options.json";
import {
  metricPointScanOptions,
  metricPointSearch,
  nameDiscovery,
  nameScanOptions,
  seriesInfo,
  seriesScanOptions,
  seriesSearch,
} from "./metrics.ts";
import { attributeText } from "./series-key.ts";
import { traceScanOptions } from "./traces.ts";
import { hex } from "./wire.ts";

const SINK = "4b1c5c1e-8d4a-4b9e-9b0e-2f1f0a6f3c11";
const U64_MAX = "18446744073709551615";
const WEEK = 7n * 24n * 3600n * 1_000_000_000n;

interface Options {
  columns?: string[];
  filter: Expression;
  limit?: bigint;
  batchRows?: number;
  emit?: Emit;
}
/** The fields the Rust service set, as it serialized them. */
function wire(options: Options) {
  return {
    columns: options.columns ?? null,
    filter: encodeExpression(options.filter),
    limit: options.limit === undefined ? null : Number(options.limit),
    batchRows: options.batchRows ?? null,
    emit: options.emit ?? null,
  };
}
type Case = Record<string, unknown> & { emit: unknown };
function expected(group: keyof typeof golden, name: string) {
  const value = (golden[group] as Record<string, Case>)[name];
  return { ...value, emit: value.emit ?? null };
}
const fromHex = (value: string) =>
  Uint8Array.from({ length: value.length / 2 }, (_, i) =>
    Number.parseInt(value.slice(i * 2, i * 2 + 2), 16),
  );

describe("scan options match the service's byte for byte", () => {
  it("traces", () => {
    const traceId = Uint8Array.from({ length: 16 }, (_, i) => 0xa0 + i);
    expect(wire(traceScanOptions({ type: "trace", traceId }, 200, SINK))).toEqual(
      expected("traces", "trace_id"),
    );
    expect(
      wire(traceScanOptions({ type: "window", start: 10n, end: BigInt(U64_MAX) }, 200, SINK)),
    ).toEqual(expected("traces", "window"));
    const start = 1n << 63n;
    expect(
      wire(
        traceScanOptions(
          { type: "window", start, end: start + 5n, serviceName: ' café "x"' },
          200,
          SINK,
        ),
      ),
    ).toEqual(expected("traces", "window_service"));
  });

  it("metric points", () => {
    const named = metricPointSearch({
      metricName: 'http.server.duration "é"',
      startTimeUnixNano: "100",
      endTimeUnixNano: "300",
      serviceName: "checkout",
    });
    expect(wire(metricPointScanOptions(named, SINK))).toEqual(
      expected("metricPoints", "name_service"),
    );
    const keyed = metricPointSearch({
      seriesKey: `${hex(new TextEncoder().encode("o11y/otel-series/v1\0"))}01ff`,
      startTimeUnixNano: "0",
      endTimeUnixNano: U64_MAX,
      limit: 1000,
    });
    expect(wire(metricPointScanOptions(keyed, SINK))).toEqual(
      expected("metricPoints", "series_key"),
    );
  });

  it("metric names", () => {
    const base = { startTimeUnixNano: "100", endTimeUnixNano: "300" };
    const scan = (request: object) => wire(nameScanOptions(nameDiscovery({ ...base, ...request }), SINK));
    expect(scan({ serviceName: "checkout", namePrefix: "r%_\\雪" })).toEqual(
      expected("metricNames", "service_prefix"),
    );
    expect(scan({})).toEqual(expected("metricNames", "bare"));
    expect(scan({ namePrefix: "r%_\\雪" })).toEqual(expected("metricNames", "prefix"));
  });

  it("metric series", () => {
    const request = {
      metricName: "requests",
      startTimeUnixNano: "5",
      endTimeUnixNano: String(WEEK + 5n),
      filters: [],
    };
    expect(
      wire(seriesScanOptions(seriesSearch({ ...request, serviceName: 'checkout "é"' }), SINK)),
    ).toEqual(expected("metricSeries", "service"));
    expect(wire(seriesScanOptions(seriesSearch(request), SINK))).toEqual(
      expected("metricSeries", "bare"),
    );
  });
});

describe("series keys decode as the service decodes them", () => {
  const FAMILY = ["gauge", "sum", "histogram", "exponential_histogram", "summary"];
  it.each(golden.seriesKeys.map((value) => [FAMILY[value.family], value] as const))(
    "%s",
    (_, value) => {
      const info = seriesInfo(fromHex(value.key), "requests");
      const definition: Record<string, unknown> = {
        metricName: "requests",
        unit: value.unit,
        family: FAMILY[value.family],
      };
      if (value.temporality !== null) definition.aggregationTemporality = value.temporality;
      if (value.monotonic !== null) definition.isMonotonic = value.monotonic;
      expect(info.definition).toEqual(definition);
      expect(
        [...info.tags].map(([id, text]) => {
          const [source, key] = id.split("\0");
          return [source === "point", key, text];
        }),
      ).toEqual(expect.arrayContaining(value.tags));
      expect(info.tags.size).toBe(value.tags.length);
    },
  );

  it("writes nested doubles as serde_json does", () => {
    const doubles = [
      1e15, 1e16, 1e17, 123456789012345680, 1e20, 1e21, 1e22, 1e-5, 1e-6, 1e-7, 1.5e-7, 5e-324,
      1.7976931348623157e308, 0.1, -1.5e-10, 2.5e-5, 0.000001234,
    ];
    // Printed by the service's `attribute_text` for an array of these doubles.
    expect(
      attributeText({ type: "array", values: doubles.map((value) => ({ type: "double", value })) }),
    ).toBe(
      "[1000000000000000.0,1e+16,1e+17,1.2345678901234568e+17,1e+20,1e+21,1e+22,0.00001,1e-6," +
        "1e-7,1.5e-7,5e-324,1.7976931348623157e+308,0.1,-1.5e-10,0.000025,1.234e-6]",
    );
  });

  it("refuses keys the service could not have written", () => {
    const key = fromHex(golden.seriesKeys[1].key);
    for (const corrupt of [
      key.subarray(0, key.length - 1),
      Uint8Array.of(...key, 0),
      Uint8Array.of(0, ...key.subarray(1)),
    ])
      expect(() => seriesInfo(corrupt, "requests")).toThrow(
        expect.objectContaining({ status: 503 }),
      );
    // Another metric's key in this metric's rows means the rows are inconsistent.
    expect(() => seriesInfo(key, "other")).toThrow(expect.objectContaining({ status: 503 }));
  });
});
