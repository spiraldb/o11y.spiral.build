import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { encodeExpression } from "@spiraldb/sdk";

import golden from "./fixtures/log-scan-options.json";
import { OTLP_LOGS_DESCRIPTOR_BASE64 } from "./otlp-logs-descriptor.ts";
import {
  facetScanOptions,
  logSearch,
  logSummaryRequest,
  searchScanOptions,
  volumeScanOptions,
  type LogScanOptions,
} from "./log-scan.ts";

const SINK = "4b1c5c1e-8d4a-4b9e-9b0e-2f1f0a6f3c11";
type Golden = Record<string, Record<string, unknown>>;

/** The ScanDAL request fields this module sets, as the Rust service serialized them. */
function wire(options: LogScanOptions) {
  return {
    columns: options.columns ?? null,
    projection:
      options.projection?.map(({ name, expression }) => ({
        name,
        expression: encodeExpression(expression),
      })) ?? null,
    filter: encodeExpression(options.filter),
    emit: options.emit,
    rowIdColumn: options.rowIdColumn ?? null,
  };
}
function expected(name: string) {
  const options = (golden as Golden)[name];
  const emit = options.emit as { type: string; aggregate?: Record<string, unknown> };
  // The SDK leaves the aggregate's unused order and limit out rather than sending null.
  if (emit.aggregate) {
    const { limit: _limit, orderBy: _orderBy, ...aggregate } = emit.aggregate;
    emit.aggregate = aggregate;
  }
  return {
    columns: options.columns,
    projection: options.projection,
    filter: options.filter,
    emit,
    rowIdColumn: options.rowIdColumn ?? null,
  };
}

const ALL_FILTERS = {
  startTimeUnixNano: String(1n << 63n),
  endTimeUnixNano: "18446744073709551615",
  serviceName: "",
  minimumSeverity: 9,
  bodyContains: 'café "quoted"',
  traceId: "0123456789ABCDEF0123456789abcdef",
  spanId: "fedcba9876543210",
  resourceFilters: [
    { columnName: "attr_region", value: "" },
    { columnName: "attr_host", value: "web-1" },
  ],
  attributeColumns: [
    { source: "scope", key: "logger.kind" },
    { source: "record", key: "http.request.method" },
    { source: "resource", key: 'a"b\\c.d' },
    { source: "record", key: "http.response.status_code" },
  ],
  attributeFilters: [
    { attribute: { source: "record", key: "http.request.method" }, operator: "eq", value: { type: "string", string: "GET" } },
    { attribute: { source: "record", key: "http.response.status_code" }, operator: "gte", value: { type: "int", int: "-500" } },
    { attribute: { source: "resource", key: "load" }, operator: "lt", value: { type: "double", double: "0.75" } },
    { attribute: { source: "scope", key: "enabled" }, operator: "neq", value: { type: "bool", bool: false } },
    { attribute: { source: "record", key: "n" }, operator: "lte", value: { type: "int", int: "9223372036854775807" } },
    { attribute: { source: "record", key: "m" }, operator: "gt", value: { type: "double", double: "-1e300" } },
  ],
  limit: 2000,
};
const SUMMARY = {
  startTimeUnixNano: "1700000000000000000",
  endTimeUnixNano: "1700000360000000001",
  serviceName: "checkout",
  resourceFilters: [{ columnName: "attr_host", value: "a" }],
  minimumSeverity: 13,
  bodyContains: "timeout",
  bucketCount: 60,
};

describe("log scans match the Rust service's requests byte for byte", () => {
  it("search", () => {
    const minimal = logSearch({ startTimeUnixNano: "100", endTimeUnixNano: "200" });
    expect(wire(searchScanOptions(minimal, SINK, []))).toEqual(expected("search_minimal"));
    const all = logSearch(ALL_FILTERS as never);
    expect(wire(searchScanOptions(all, SINK, ["attr_host", "attr_region"]))).toEqual(
      expected("search_all_filters"),
    );
  });

  it("summary volume and facets", () => {
    for (const [exclude, suffix] of [
      [false, ""],
      [true, "_excluding_own"],
    ] as const) {
      const request = logSummaryRequest({ ...SUMMARY, excludeOwnFacetFilter: exclude });
      expect(wire(volumeScanOptions(request, SINK))).toEqual(expected(`summary_volume${suffix}`));
      expect(wire(facetScanOptions(request, SINK, "service_name"))).toEqual(
        expected(`summary_service_facet${suffix}`),
      );
    }
    const excluding = logSummaryRequest({ ...SUMMARY, excludeOwnFacetFilter: true });
    expect(wire(facetScanOptions(excluding, SINK, "attr_host"))).toEqual(
      expected("summary_resource_facet_excluding_own"),
    );
    const saturated = logSummaryRequest({
      ...SUMMARY,
      startTimeUnixNano: "18446744073709550615",
      endTimeUnixNano: "18446744073709551615",
      bucketCount: 7,
    });
    expect(wire(volumeScanOptions(saturated, SINK))).toEqual(
      expected("summary_volume_saturated"),
    );
  });

  it("embeds the checked-in OTLP descriptor", () => {
    const fds = readFileSync(
      new URL("../../../../crates/o11y-storage/proto/otlp-logs.fds", import.meta.url),
    );
    expect(OTLP_LOGS_DESCRIPTOR_BASE64).toBe(fds.toString("base64"));
  });
});
