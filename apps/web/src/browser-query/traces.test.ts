import { describe, expect, it } from "vitest";
import {
  Binary,
  Int32,
  makeData,
  makeVector,
  Table as ArrowTable,
  Uint32,
  Uint64,
  Utf8,
  vectorFromArray,
  type Vector,
} from "apache-arrow";

import { lookupTrace, searchTraces } from "./traces.ts";
import { status, testQueries, testTable, type ScanLog } from "./testing.ts";
import type * as Wire from "./types.ts";

const SINK = "01900000-0000-7000-8000-000000000001";
const TABLE = "01900000-0000-7000-8000-0000000000aa";
const VERSION = "01900000-0000-7000-8000-0000000000bb";

interface Span {
  sink?: string;
  trace?: number;
  span?: number;
  start?: bigint;
  name?: string;
  service?: string | null;
  status?: number | null;
  message?: string | null;
  proto?: Uint8Array;
}

function u64(values: bigint[]): Vector {
  return makeVector(
    makeData({ type: new Uint64(), length: values.length, data: BigUint64Array.from(values) }),
  );
}
const id = (fill: number, bytes: number) => new Uint8Array(bytes).fill(fill);

function spanTable(spans: Span[]): ArrowTable {
  return new ArrowTable({
    sink_id: vectorFromArray(spans.map((s) => s.sink ?? SINK), new Utf8()),
    trace_id: vectorFromArray(spans.map((s) => id(s.trace ?? 1, 16)), new Binary()),
    span_id: vectorFromArray(spans.map((s) => id(s.span ?? 2, 8)), new Binary()),
    parent_span_id: vectorFromArray(spans.map(() => new Uint8Array(0)), new Binary()),
    start_time_unix_nano: u64(spans.map((s) => s.start ?? 15n)),
    end_time_unix_nano: u64(spans.map((s) => (s.start ?? 15n) + 1n)),
    ingested_at_unix_nano: u64(spans.map(() => 100n)),
    name: vectorFromArray(spans.map((s) => s.name ?? "GET /"), new Utf8()),
    kind: vectorFromArray(spans.map(() => 2), new Int32()),
    service_name: vectorFromArray(
      spans.map((s) => (s.service === undefined ? "checkout" : s.service)),
      new Utf8(),
    ),
    status_code: vectorFromArray(spans.map((s) => (s.status === undefined ? 1 : s.status)), new Int32()),
    status_message: vectorFromArray(
      spans.map((s) => (s.message === undefined ? "" : s.message)),
      new Utf8(),
    ),
    flags: vectorFromArray(spans.map(() => 1), new Uint32()),
    span_proto: vectorFromArray(spans.map((s) => s.proto ?? Uint8Array.of(1)), new Binary()),
    resource_proto: vectorFromArray(spans.map(() => null), new Binary()),
    scope_proto: vectorFromArray(spans.map(() => null), new Binary()),
    resource_schema_url: vectorFromArray(spans.map(() => ""), new Utf8()),
    scope_schema_url: vectorFromArray(spans.map(() => ""), new Utf8()),
  });
}

const binding = { projectId: "project", branch: "main", path: "o11y/traces" };
function sink(overrides: Partial<Wire.Sink> = {}): Wire.Sink {
  return {
    id: SINK,
    name: "sink",
    revision: "1",
    lifecycle: "active",
    allowedProducerIds: [],
    logsBinding: { ...binding, path: "o11y/logs" },
    logsTableId: "01900000-0000-7000-8000-0000000000ff",
    traces: { binding, tableId: TABLE },
    ...overrides,
  } as Wire.Sink;
}
function fixture(spans: Span[], options: { sink?: Wire.Sink; batchRows?: number } = {}) {
  const scans: ScanLog = [];
  const table = testTable(
    spanTable(spans),
    { resourceId: TABLE, versionId: VERSION, batchRows: options.batchRows },
    scans,
  );
  return { queries: testQueries(table, options.sink ?? sink()), scans };
}

const TRACE = "09".repeat(16);

describe("lookupTrace", () => {
  it("returns every stored span of the trace in this sink, in stored order, duplicates kept", async () => {
    const { queries, scans } = fixture(
      [
        { trace: 9, span: 1, name: "a" },
        { trace: 1, name: "other trace" },
        { trace: 9, sink: "foreign", name: "other sink" },
        { trace: 9, span: 1, name: "duplicate" },
        { trace: 9, span: 3, name: "b", service: null, status: null, message: null },
      ],
      { batchRows: 2 },
    );
    const response = await lookupTrace(queries, SINK, { traceId: TRACE.toUpperCase() });
    expect(response).toMatchObject({ tableId: TABLE, versionId: VERSION, order: "stored" });
    expect(response.truncation).toBeUndefined();
    expect(response.spans.map((s) => s.name)).toEqual(["a", "duplicate", "b"]);
    expect(response.spans[2]).toEqual({
      traceId: TRACE,
      spanId: "0303030303030303",
      parentSpanId: "",
      startTimeUnixNano: "15",
      endTimeUnixNano: "16",
      ingestedAtUnixNano: "100",
      name: "b",
      kind: 2,
      flags: 1,
    });
    expect(response.spans[0]).toMatchObject({ serviceName: "checkout", statusCode: 1, statusMessage: "" });
    // One more than the limit, to tell whether more matched.
    expect(scans[0]).toMatchObject({ limit: 201n, batchRows: 64 });
  });

  it("reports the span limit only when more spans matched", async () => {
    const spans = [{ trace: 9 }, { trace: 9 }, { trace: 9 }];
    const { queries } = fixture(spans);
    expect((await lookupTrace(queries, SINK, { traceId: TRACE, limit: 3 })).truncation).toBeUndefined();
    const limited = await lookupTrace(queries, SINK, { traceId: TRACE, limit: 2 });
    expect(limited.spans).toHaveLength(2);
    expect(limited.truncation).toBe("spans");
  });

  it("stops at the response budget before copying an oversized span", async () => {
    const { queries } = fixture([
      { trace: 9, proto: new Uint8Array(400_000) },
      { trace: 9, proto: new Uint8Array(400_000) },
    ]);
    const response = await lookupTrace(queries, SINK, { traceId: TRACE });
    expect(response.spans).toHaveLength(1);
    expect(response.truncation).toBe("response_bytes");
  });

  it("fails for a status code without its message", async () => {
    const { queries } = fixture([{ trace: 9, message: null }]);
    expect(await status(lookupTrace(queries, SINK, { traceId: TRACE }))).toBe(503);
  });

  it("answers missing for a sink without traces, an inactive sink or another Table", async () => {
    for (const value of [
      sink({ traces: null }),
      sink({ lifecycle: "deleted" }),
      sink({ traces: { binding, tableId: "01900000-0000-7000-8000-0000000000ee" } }),
    ]) {
      const { queries } = fixture([{ trace: 9 }], { sink: value });
      expect(await status(lookupTrace(queries, SINK, { traceId: TRACE }))).toBe(404);
    }
  });

  it("rejects invalid IDs and limits before reading", async () => {
    const { queries, scans } = fixture([{ trace: 9 }]);
    for (const request of [
      { traceId: "00".repeat(16) },
      { traceId: "09".repeat(15) },
      { traceId: "zz".repeat(16) },
      { traceId: TRACE, limit: 0 },
      { traceId: TRACE, limit: 1001 },
      { traceId: TRACE, limit: 1.5 },
    ])
      expect(await status(lookupTrace(queries, SINK, request))).toBe(400);
    expect(scans).toHaveLength(0);
  });
});

describe("searchTraces", () => {
  it("matches span start time in [start, end) and one exact service, before the limit", async () => {
    const { queries } = fixture([
      { start: 9n, name: "before" },
      { start: 10n, name: "first" },
      { start: 15n, name: "other service", service: "billing" },
      { start: 15n, name: "no service", service: null },
      { start: 19n, name: "last" },
      { start: 20n, name: "after" },
    ]);
    const window = { startTimeUnixNano: "10", endTimeUnixNano: "20" };
    const exact = await searchTraces(queries, SINK, { ...window, serviceName: "checkout" });
    expect(exact.spans.map((s) => s.name)).toEqual(["first", "last"]);
    const all = await searchTraces(queries, SINK, window);
    expect(all.spans.map((s) => s.name)).toEqual(["first", "other service", "no service", "last"]);
  });

  it("selects nothing past the largest timestamp instead of wrapping", async () => {
    const { queries } = fixture([{ start: (1n << 64n) - 2n }, { start: 15n }]);
    const response = await searchTraces(queries, SINK, {
      startTimeUnixNano: String((1n << 64n) - 1n - 1n),
      endTimeUnixNano: String((1n << 64n) - 1n),
    });
    expect(response.spans.map((s) => s.startTimeUnixNano)).toEqual([String((1n << 64n) - 2n)]);
  });

  it("rejects empty windows and invalid services before reading", async () => {
    const { queries, scans } = fixture([{}]);
    for (const request of [
      { startTimeUnixNano: "20", endTimeUnixNano: "20" },
      { startTimeUnixNano: "-1", endTimeUnixNano: "20" },
      { startTimeUnixNano: "0", endTimeUnixNano: "20", serviceName: "" },
      { startTimeUnixNano: "0", endTimeUnixNano: "20", serviceName: "é".repeat(513) },
    ])
      expect(await status(searchTraces(queries, SINK, request))).toBe(400);
    expect(scans).toHaveLength(0);
  });
});
