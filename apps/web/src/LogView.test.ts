import { expect, it } from "vitest";
import { initialFilters } from "./logs.tsx";
import {
  exportLogView,
  importLogView,
  logViewDraft,
  MAX_LOG_VIEW_BYTES,
} from "./log-view.ts";
const sink = "00000000-0000-4000-8000-000000000001";
const traceId = "1234567890abcdef1234567890abcdef",
  spanId = "1234567890abcdef";
function view() {
  return JSON.parse(exportLogView(sink, initialFilters));
}

it("exports only allowlisted draft state and preserves absent, empty and exact service plus correlation bounds", () => {
  const draft = {
    ...initialFilters,
    service: "",
    traceId,
    spanId,
    body: "literal needle",
    token: "never export",
    url: "https://secret.invalid",
    rows: ["private record"],
  };
  const json = exportLogView(sink, draft, {
    startTimeUnixNano: "18446744073709551613",
    endTimeUnixNano: "18446744073709551615",
  });
  expect(JSON.parse(json)).toEqual({
    schemaVersion: 2,
    sinkId: sink,
    filters: {
      serviceName: "",
      traceId,
      spanId,
      minimumSeverity: 0,
      bodyContains: "literal needle",
      limit: 2_000,
    },
    time: {
      kind: "fixed",
      startTimeUnixNano: "18446744073709551613",
      endTimeUnixNano: "18446744073709551615",
    },
  });
  expect(json).not.toMatch(/token|url|rows|private record|secret/);
  expect(logViewDraft(importLogView(json, sink))).toEqual({
    filters: {
      ...initialFilters,
      ...{ service: "", traceId, spanId, body: "literal needle" },
    },
    timeWindow: {
      startTimeUnixNano: "18446744073709551613",
      endTimeUnixNano: "18446744073709551615",
    },
  });
  expect(
    importLogView(
      exportLogView(sink, { ...initialFilters, service: "  checkout  " }),
      sink,
    ).filters.serviceName,
  ).toBe("  checkout  ");
  expect(
    importLogView(exportLogView(sink, initialFilters), sink).filters,
  ).not.toHaveProperty("serviceName");
  expect(view().time).toEqual({ kind: "relative", minutes: 60 });
});

it("rejects wrong versions, unknown/redundant fields, other sinks and authority-bearing payloads", () => {
  const base = view();
  for (const value of [
    null,
    [],
    { ...base, schemaVersion: 5 },
    { ...base, token: "x" },
    { ...base, account: "x" },
    { ...base, apiUrl: "https://example.invalid" },
    { ...base, records: [] },
    { ...base, correlation: { traceId } },
    { ...base, filters: { ...base.filters, credentials: {} } },
    { ...base, time: { ...base.time, startTimeUnixNano: "0" } },
    { ...base, sinkId: "00000000-0000-0000-0000-000000000000" },
  ])
    expect(() => importLogView(JSON.stringify(value), sink)).toThrow();
  expect(() =>
    importLogView(
      JSON.stringify({
        ...base,
        sinkId: "00000000-0000-4000-8000-000000000099",
      }),
      sink,
    ),
  ).toThrow(/different sink/);
});

it("rejects malformed filters, unsupported ranges and non-exact uint64 decimal values", () => {
  const base = view();
  for (const filters of [
    { limit: 0 },
    { limit: 2_001 },
    { limit: 1.5 },
    { limit: "1" },
    { minimumSeverity: 2 },
    { serviceName: null },
    { bodyContains: "" },
    { bodyContains: "é".repeat(513) },
    { traceId: "0".repeat(32) },
    { traceId: "f".repeat(31) },
    { traceId: "F".repeat(32) },
    { spanId },
    { traceId, spanId: "g".repeat(16) },
  ])
    expect(() =>
      importLogView(
        JSON.stringify({ ...base, filters: { ...base.filters, ...filters } }),
        sink,
      ),
    ).toThrow();
  for (const time of [
    { kind: "relative", minutes: 1 },
    { kind: "fixed", startTimeUnixNano: "0", endTimeUnixNano: "0" },
    { kind: "fixed", startTimeUnixNano: "2", endTimeUnixNano: "1" },
    ...["-1", "01", "1e3", "1.5", "18446744073709551616", 1].map((value) => ({
      kind: "fixed",
      startTimeUnixNano: "0",
      endTimeUnixNano: value,
    })),
  ])
    expect(() =>
      importLogView(JSON.stringify({ ...base, time }), sink),
    ).toThrow();
  expect(() =>
    exportLogView(sink, { ...initialFilters, limit: "0" }),
  ).toThrow();
  expect(() => importLogView("{", sink)).toThrow(/supported log view/);
  expect(() => importLogView(" ".repeat(MAX_LOG_VIEW_BYTES + 1), sink)).toThrow(
    /128 KiB/,
  );
});

it("round-trips attribute columns and filters as version 3 and checks them on import", () => {
  const attributeColumns = [
    { source: "resource", key: "host.name" },
    { source: "record", key: "http.response.status_code" },
  ];
  const attributeFilters = [
    {
      attribute: { source: "record", key: "http.response.status_code" },
      operator: "gte",
      value: { type: "int", int: "200" },
    },
  ];
  const json = exportLogView(sink, { ...initialFilters, attributeColumns, attributeFilters });
  const exported = JSON.parse(json);
  expect(exported.schemaVersion).toBe(3);
  expect(exported.filters).toMatchObject({ attributeColumns, attributeFilters });
  expect(logViewDraft(importLogView(json, sink)).filters).toMatchObject({
    attributeColumns,
    attributeFilters,
  });
  const v2 = { ...exported, schemaVersion: 2 };
  for (const value of [
    v2,
    { ...exported, filters: { ...exported.filters, attributeColumns: [attributeColumns[0], attributeColumns[0]] } },
    { ...exported, filters: { ...exported.filters, attributeColumns: [{ source: "span", key: "k" }] } },
    { ...exported, filters: { ...exported.filters, attributeColumns: [{ source: "record", key: "" }] } },
    {
      ...exported,
      filters: {
        ...exported.filters,
        attributeFilters: [{ ...attributeFilters[0], value: { type: "int", int: "9223372036854775808" } }],
      },
    },
    {
      ...exported,
      filters: {
        ...exported.filters,
        attributeFilters: [{ ...attributeFilters[0], value: { type: "string", string: "x" } }],
      },
    },
  ])
    expect(() => importLogView(JSON.stringify(value), sink)).toThrow();
});

it("round-trips HTTP filters without losing int64 precision", () => {
  const filters = { ...initialFilters, httpMethod: "GET", httpStatusCode: "9223372036854775807" };
  const view = importLogView(exportLogView(sink, filters), sink);
  expect(view.schemaVersion).toBe(4);
  expect(logViewDraft(view).filters).toMatchObject(filters);
  expect(() => exportLogView(sink, { ...filters, httpStatusCode: "9223372036854775808" })).toThrow();
});
