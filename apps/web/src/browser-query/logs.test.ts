import { describe, expect, it } from "vitest";
import { BinaryWriter } from "@bufbuild/protobuf/wire";
import {
  Binary,
  Int32,
  makeData,
  makeVector,
  Table as ArrowTable,
  Timestamp,
  TimeUnit,
  Uint32,
  Uint64,
  Utf8,
  vectorFromArray,
  type Vector,
} from "apache-arrow";
import type { Table } from "@spiraldb/sdk";

import { getLogOtlp, rustDouble, searchLogs, summarizeLogs } from "./logs.ts";
import { sinkBinding, type BrowserQueries, type SignalName, type TableBinding } from "./session.ts";
import type * as Wire from "./types.ts";
import { testTable, type ScanLog } from "./testing.ts";

const SINK = "01900000-0000-7000-8000-000000000001";
const TABLE = "01900000-0000-7000-8000-0000000000aa";
const VERSION = "01900000-0000-7000-8000-0000000000bb";
const COMMIT = "01900000-0000-7000-8000-0000000000cc";

/** A stored log record. Unset fields take ordinary values. */
interface Log {
  timestamp?: bigint | null;
  sink?: string;
  service?: string | null;
  severity?: number;
  severityText?: string | null;
  body?: string | null;
  trace?: Uint8Array;
  span?: Uint8Array;
  resources?: Record<string, string | null>;
  attributes?: [string, Uint8Array][];
}

function u64(values: (bigint | null)[], type = new Uint64()): Vector {
  const bitmap = new Uint8Array(Math.ceil(values.length / 8));
  values.forEach((value, i) => {
    if (value !== null) bitmap[i >> 3] |= 1 << (i & 7);
  });
  const data =
    type instanceof Uint64
      ? BigUint64Array.from(values, (v) => v ?? 0n)
      : BigInt64Array.from(values, (v) => v ?? 0n);
  return makeVector(
    makeData({
      type,
      length: values.length,
      nullCount: values.filter((v) => v === null).length,
      data,
      nullBitmap: bitmap,
    } as never),
  );
}

const kv = (key: string, value: Uint8Array) =>
  new BinaryWriter().uint32(10).string(key).uint32(18).bytes(value).finish();
const anyString = (value: string) => new BinaryWriter().uint32(10).string(value).finish();
const anyInt = (value: bigint) => new BinaryWriter().uint32(24).int64(value).finish();
const anyDouble = (value: number) => new BinaryWriter().uint32(33).double(value).finish();
const anyArray = () => new BinaryWriter().uint32(42).bytes(new Uint8Array(0)).finish();
function record(attributes: [string, Uint8Array][]): Uint8Array {
  const writer = new BinaryWriter();
  for (const [key, value] of attributes) writer.uint32(50).bytes(kv(key, value));
  return writer.finish();
}

function logTable(logs: Log[], resourceColumns: string[] = []): ArrowTable {
  const n = logs.length;
  const columns: Record<string, Vector> = {
    time_unix_nano: u64(logs.map((log) => log.timestamp ?? 0n)),
    observed_time_unix_nano: u64(logs.map(() => 0n)),
    ingested_at_unix_nano: u64(logs.map(() => 1n)),
    severity_number: vectorFromArray(logs.map((log) => log.severity ?? 9), new Int32()),
    severity_text: vectorFromArray(
      logs.map((log) => (log.severityText === undefined ? "INFO" : log.severityText)),
      new Utf8(),
    ),
    service_name: vectorFromArray(
      logs.map((log) => (log.service === undefined ? "checkout" : log.service)),
      new Utf8(),
    ),
    body_text: vectorFromArray(
      logs.map((log) => (log.body === undefined ? "body" : log.body)),
      new Utf8(),
    ),
    trace_id: vectorFromArray(
      logs.map((log) => log.trace ?? new Uint8Array(16).fill(1)),
      new Binary(),
    ),
    span_id: vectorFromArray(logs.map((log) => log.span ?? new Uint8Array(8).fill(2)), new Binary()),
    flags: vectorFromArray(logs.map(() => 1), new Uint32()),
    event_name: vectorFromArray(logs.map(() => "event"), new Utf8()),
    sink_revision: u64(logs.map(() => 3n)),
    timestamp: u64(
      logs.map((log) => (log.timestamp === undefined ? 15n : log.timestamp)),
      new Timestamp(TimeUnit.NANOSECOND, "UTC") as never,
    ),
    sink_id: vectorFromArray(logs.map((log) => log.sink ?? SINK), new Utf8()),
    log_record_proto: vectorFromArray(
      logs.map((log) => record(log.attributes ?? [])),
      new Binary(),
    ),
    resource_proto: vectorFromArray(Array.from({ length: n }, () => null), new Binary()),
    scope_proto: vectorFromArray(Array.from({ length: n }, () => null), new Binary()),
    resource_schema_url: vectorFromArray(logs.map(() => ""), new Utf8()),
    scope_schema_url: vectorFromArray(logs.map(() => "urn:scope"), new Utf8()),
  };
  for (const name of resourceColumns)
    columns[name] = vectorFromArray(
      logs.map((log) => log.resources?.[name] ?? null),
      new Utf8(),
    );
  return new ArrowTable(columns);
}

interface Fixture {
  queries: BrowserQueries;
  scans: ScanLog;
}

function fixture(
  logs: Log[] | Table,
  resourceColumns: string[] = [],
  options: {
    tableId?: string;
    rowIds?: bigint[];
    batchRows?: number;
    rowSinkId?: (sinkId: string) => string;
  } = {},
): Fixture {
  const scans: ScanLog = [];
  const table =
    logs instanceof Array
      ? testTable(
          logTable(logs, resourceColumns),
          {
            resourceId: options.tableId ?? TABLE,
            versionId: VERSION,
            rowIds: options.rowIds,
            batchRows: options.batchRows,
          },
          scans,
        )
      : logs;
  const binding = { projectId: "project", branch: "main", path: "o11y/logs" };
  const queries = {
    rowSinkId: options.rowSinkId ?? ((sinkId: string) => sinkId),
    async logSink() {
      return {
        binding: { ...binding, tableId: TABLE },
        revision: "7",
        resourceColumns: resourceColumns.map((columnName) => ({
          columnName,
          attributeKey: `key.${columnName}`,
        })),
      };
    },
    async binding(_sinkId: string, signal: SignalName) {
      return sinkBinding(
        { lifecycle: "active", logsBinding: binding, logsTableId: TABLE } as Wire.Sink,
        signal,
      );
    },
    async resolve(_sink: string, target: TableBinding) {
      expect(target).toEqual({ ...binding, tableId: TABLE });
      if (table.identity.resourceId !== target.tableId) throw notFoundError();
      return { table, commitId: COMMIT };
    },
    async resolveAt(_sink: string, _target: TableBinding, commitId: string) {
      if (commitId !== COMMIT) throw notFoundError();
      return table;
    },
  } as unknown as BrowserQueries;
  return { queries, scans };
}
function notFoundError() {
  return Object.assign(new Error("not found"), { errorName: "O11Y:NotFound", status: 404 });
}

const window = { startTimeUnixNano: "10", endTimeUnixNano: "20" };

async function status(promise: Promise<unknown>) {
  try {
    await promise;
    return 200;
  } catch (error) {
    return (error as { status?: number }).status;
  }
}

describe("searchLogs", () => {
  it("applies time, sink, service and severity filters before the row limit", async () => {
    const { queries, scans } = fixture([
      { timestamp: 9n },
      { timestamp: 10n, body: "first" },
      { timestamp: 19n, severity: 10, body: "second" },
      { timestamp: 20n },
      { timestamp: 11n, severity: 8 },
      { timestamp: 11n, service: "other" },
      { timestamp: 11n, sink: "foreign-sink" },
      { timestamp: null },
    ]);
    const response = await searchLogs(queries, SINK, {
      ...window,
      serviceName: "checkout",
      minimumSeverity: 9,
      limit: 2,
    });
    expect(response.rows.map((row) => row.bodyText)).toEqual(["second", "first"]);
    expect(response.truncation).toBeUndefined();
    expect(response).toMatchObject({
      sinkRevision: "7",
      tableId: TABLE,
      versionId: VERSION,
      commitId: COMMIT,
      order: "newest_first",
    });
    // The top-k keeps one more row than the limit to report whether more matched.
    expect(scans[0].emit).toEqual({
      type: "topK",
      topK: { keys: [{ column: "timestamp", descending: true, nullsFirst: false }], k: 3 },
    });
  });

  it("filters on the sink_id the directory says the sink's rows carry", async () => {
    // A Project sink is named by its Project and tag; its rows carry only the Project ID.
    const { queries } = fixture(
      [{ sink: "observability-12", body: "ours" }, { sink: "observability-12/k3x9" }],
      [],
      { rowSinkId: (key) => key.slice(0, key.lastIndexOf("/")) },
    );
    const response = await searchLogs(queries, "observability-12/k3x9", window);
    expect(response.rows.map((row) => row.bodyText)).toEqual(["ours"]);
  });

  it("finds sparse matches behind many newer rows and reports truncation honestly", async () => {
    const logs: Log[] = Array.from({ length: 40 }, (_, i) => ({
      timestamp: 1000n - BigInt(i),
      trace: new Uint8Array(16).fill(i === 35 ? 9 : 1),
    }));
    const { queries } = fixture(
      [{ timestamp: 10n, body: "first" }, ...logs.map((log) => ({ ...log }))],
      [],
      { batchRows: 7 },
    );
    const request = { startTimeUnixNano: "0", endTimeUnixNano: "2000" };
    const sparse = await searchLogs(queries, SINK, {
      ...request,
      traceId: "09".repeat(16),
      limit: 1,
    });
    expect(sparse.rows.map((row) => row.timeUnixNano)).toEqual(["965"]);
    expect(sparse.rows[0].traceId).toBe("09".repeat(16));
    expect(sparse.truncation).toBeUndefined();
    const limited = await searchLogs(queries, SINK, { ...request, limit: 5 });
    expect(limited.rows).toHaveLength(5);
    expect(limited.truncation).toBe("rows");
  });

  it("matches the body as a literal substring, never as a pattern", async () => {
    const { queries } = fixture([
      { body: "plain" },
      { body: "x .*' OR true -- y" },
      { body: null },
    ]);
    const response = await searchLogs(queries, SINK, {
      ...window,
      bodyContains: ".*' OR true --",
    });
    expect(response.rows.map((row) => row.bodyText)).toEqual(["x .*' OR true -- y"]);
  });

  it("matches trace and span IDs exactly, in either case", async () => {
    const trace = Uint8Array.from({ length: 16 }, (_, i) => i + 0xa0);
    const span = Uint8Array.of(1, 2, 3, 4, 5, 6, 7, 8);
    const { queries } = fixture([
      { trace, span, body: "hit" },
      { trace, body: "other span" },
      { span, body: "other trace" },
    ]);
    const response = await searchLogs(queries, SINK, {
      ...window,
      traceId: "A0A1A2A3A4A5A6A7A8A9AAABACADAEAF",
      spanId: "0102030405060708",
    });
    expect(response.rows.map((row) => row.bodyText)).toEqual(["hit"]);
    expect(response.rows[0].spanId).toBe("0102030405060708");
  });

  it("keeps windows at the top of the uint64 range empty rather than wrapping", async () => {
    const { queries } = fixture([{ timestamp: (1n << 63n) - 1n }, { timestamp: 15n }]);
    const response = await searchLogs(queries, SINK, {
      startTimeUnixNano: String(1n << 63n),
      endTimeUnixNano: "18446744073709551615",
    });
    expect(response.rows).toEqual([]);
  });

  it("filters configured resource columns natively; an empty value excludes nulls", async () => {
    const { queries } = fixture(
      [
        { body: "empty", resources: { attr_host: "" } },
        { body: "null", resources: { attr_host: null } },
        { body: "web", resources: { attr_host: "web-1", attr_zone: "z" } },
      ],
      ["attr_zone", "attr_host"],
    );
    const empty = await searchLogs(queries, SINK, {
      ...window,
      resourceFilters: [{ columnName: "attr_host", value: "" }],
    });
    expect(empty.rows.map((row) => row.bodyText)).toEqual(["empty"]);
    const web = await searchLogs(queries, SINK, {
      ...window,
      resourceFilters: [{ columnName: "attr_host", value: "web-1" }],
    });
    expect(web.rows[0].resourceValues).toEqual({ attr_host: "web-1", attr_zone: "z" });
    expect(Object.keys(web.rows[0].resourceValues)).toEqual(["attr_host", "attr_zone"]);
    expect(web.resourceColumns).toEqual([
      { columnName: "attr_zone", attributeKey: "key.attr_zone" },
      { columnName: "attr_host", attributeKey: "key.attr_host" },
    ]);
    // A well-formed name that is not configured is refused after the Table read is authorized.
    expect(
      await status(
        searchLogs(queries, SINK, {
          ...window,
          resourceFilters: [{ columnName: "attr_rack", value: "a" }],
        }),
      ),
    ).toBe(400);
  });

  it("filters and returns resource columns named after their attribute key", async () => {
    const column = "resource.k8s.namespace.name";
    const { queries } = fixture(
      [
        { body: "checkout", resources: { [column]: "checkout" } },
        { body: "other", resources: { [column]: "other" } },
      ],
      [column],
    );
    const result = await searchLogs(queries, SINK, {
      ...window,
      resourceFilters: [{ columnName: column, value: "checkout" }],
    });
    expect(result.rows.map((row) => row.bodyText)).toEqual(["checkout"]);
    expect(result.rows[0].resourceValues).toEqual({ [column]: "checkout" });
  });

  it("requires configured resource columns to be nullable strings, even for empty results", async () => {
    const rows = logTable([{ timestamp: 100n }], []).assign(
      new ArrowTable({ attr_host: vectorFromArray([1], new Int32()) }),
    );
    const table = testTable(rows, { resourceId: TABLE, versionId: VERSION });
    const { queries } = fixture(table, ["attr_host"]);
    expect(await status(searchLogs(queries, SINK, window))).toBe(503);
  });

  it("decodes requested attributes with their types and tells absent from non-scalar", async () => {
    const { queries, scans } = fixture([
      { timestamp: 15n, attributes: [["k", anyString("200")], ["ms", anyDouble(300)]] },
      { timestamp: 14n, attributes: [["k", anyInt(-(1n << 63n))], ["ms", anyDouble(251)]] },
      { timestamp: 13n, attributes: [["ms", anyDouble(260)]] },
      { timestamp: 12n, attributes: [["k", anyArray()], ["ms", anyDouble(1e300)]] },
      { timestamp: 11n, attributes: [["k", anyString("slow")], ["ms", anyDouble(250.5)]] },
      { timestamp: 10n, attributes: [["k", anyString("fast")], ["ms", anyDouble(10)]] },
    ]);
    const response = await searchLogs(queries, SINK, {
      ...window,
      attributeColumns: [
        { source: "record", key: "k" },
        { source: "resource", key: "host.name" },
        { source: "record", key: "ms" },
      ],
      attributeFilters: [
        {
          attribute: { source: "record", key: "ms" },
          operator: "gte",
          value: { type: "double", double: "250.5" },
        },
      ],
    });
    expect(response.rows.map((row) => row.attributeValues)).toEqual([
      [{ type: "string", string: "200" }, { type: "gap", gap: "absent" }, { type: "double", double: "300" }],
      [{ type: "int", int: "-9223372036854775808" }, { type: "gap", gap: "absent" }, { type: "double", double: "251" }],
      [{ type: "gap", gap: "absent" }, { type: "gap", gap: "absent" }, { type: "double", double: "260" }],
      [
        { type: "gap", gap: "non_scalar" },
        { type: "gap", gap: "absent" },
        { type: "double", double: `1${"0".repeat(300)}` },
      ],
      [{ type: "string", string: "slow" }, { type: "gap", gap: "absent" }, { type: "double", double: "250.5" }],
    ]);
    // One decode per payload column, after the plain columns.
    expect(scans[0].projection!.map(({ name }) => name).slice(-3)).toEqual([
      "timestamp",
      "__o11y_record_attributes",
      "__o11y_resource_attributes",
    ]);
    // A typed literal matches only its own type: the integer 200 is not the string "200".
    const typed = await searchLogs(queries, SINK, {
      ...window,
      attributeFilters: [
        { attribute: { source: "record", key: "k" }, operator: "eq", value: { type: "int", int: "200" } },
      ],
    });
    expect(typed.rows).toEqual([]);
    const notEqual = await searchLogs(queries, SINK, {
      ...window,
      attributeFilters: [
        { attribute: { source: "record", key: "k" }, operator: "neq", value: { type: "string", string: "200" } },
      ],
    });
    // A missing or non-string value never matches, even `neq`.
    expect(notEqual.rows.map((row) => row.timeUnixNano)).toEqual(["11", "10"]);
  });

  it("stops at the response budget before copying an oversized row", async () => {
    const { queries } = fixture([
      { timestamp: 15n, body: "x".repeat(400_000) },
      { timestamp: 14n, body: "x".repeat(400_000) },
    ]);
    const response = await searchLogs(queries, SINK, window);
    // Each row costs six bytes per body byte; the second exceeds the 4 MiB budget.
    expect(response.rows).toHaveLength(1);
    expect(response.truncation).toBe("response_bytes");
  });

  it("fails instead of inventing defaults for null required fields", async () => {
    const { queries } = fixture([{ severityText: null }]);
    expect(await status(searchLogs(queries, SINK, window))).toBe(503);
  });

  it("answers an empty window for a Table that predates the timestamp column", async () => {
    const rows = logTable([{}]);
    const legacy = rows.select(rows.schema.fields.map((f) => f.name).filter((n) => n !== "timestamp"));
    const table = testTable(legacy, { resourceId: TABLE, versionId: VERSION });
    const { queries } = fixture(table);
    const response = await searchLogs(queries, SINK, window);
    expect(response.rows).toEqual([]);
  });

  it("answers a Table other than the configured one as missing", async () => {
    const { queries } = fixture([{}], [], { tableId: "01900000-0000-7000-8000-0000000000ff" });
    expect(await status(searchLogs(queries, SINK, window))).toBe(404);
  });

  it("returns row IDs beyond 2^53 exactly", async () => {
    const { queries } = fixture([{ timestamp: 15n }, { timestamp: 14n }], [], {
      rowIds: [(1n << 53n) + 1n, (1n << 53n) + 2n],
    });
    const response = await searchLogs(queries, SINK, window);
    expect(response.rows.map((row) => row.rowId)).toEqual(["9007199254740993", "9007199254740994"]);
  });

  it("rejects invalid requests before reading", async () => {
    const { queries, scans } = fixture([{}]);
    for (const request of [
      { startTimeUnixNano: "20", endTimeUnixNano: "20" },
      { ...window, limit: 0 },
      { ...window, limit: 2001 },
      { ...window, bodyContains: "" },
      { ...window, minimumSeverity: 25 },
      { ...window, serviceName: "é".repeat(513) },
      { ...window, traceId: "00".repeat(16) },
      { ...window, spanId: "01".repeat(8) },
      { ...window, traceId: "01".repeat(16), spanId: "00".repeat(8) },
      { ...window, traceId: "zz".repeat(16) },
      { ...window, startTimeUnixNano: "-1" },
      { ...window, endTimeUnixNano: "18446744073709551616" },
      { ...window, resourceFilters: [{ columnName: "host", value: "a" }] },
      {
        ...window,
        attributeFilters: [
          { attribute: { source: "record", key: "k" }, operator: "gt", value: { type: "string", string: "a" } },
        ],
      },
      {
        ...window,
        attributeFilters: [
          { attribute: { source: "record", key: "k" }, operator: "eq", value: { type: "double", double: "NaN" } },
        ],
      },
      { ...window, attributeColumns: [{ source: "span", key: "k" }] },
      {
        ...window,
        attributeColumns: [
          { source: "record", key: "k" },
          { source: "record", key: "k" },
        ],
      },
    ])
      expect(await status(searchLogs(queries, SINK, request as never))).toBe(400);
    expect(await status(searchLogs(queries, SINK, { ...window, serviceName: "" }))).toBe(200);
    expect(scans).toHaveLength(1);
  });
});

describe("summarizeLogs", () => {
  const SEVERITIES = [0, 1, 5, 9, 13, 17, 21, 24, 25];

  it("counts every matching record by bucket and severity band", async () => {
    const { queries } = fixture([
      ...SEVERITIES.map((severity) => ({ timestamp: 10n, severity })),
      { timestamp: 14n, severity: 9 },
      { timestamp: 19n, severity: 9 },
      { timestamp: 20n, severity: 9 },
      { timestamp: 9n, severity: 9 },
    ]);
    const summary = await summarizeLogs(queries, SINK, {
      startTimeUnixNano: "10",
      endTimeUnixNano: "20",
      bucketCount: 3,
    });
    expect(summary.bucketWidthNanos).toBe("4");
    expect(summary.buckets.map((bucket) => bucket.startTimeUnixNano)).toEqual(["10", "14", "18"]);
    expect(summary.buckets.map((bucket) => bucket.counts.info)).toEqual(["1", "1", "1"]);
    expect(summary.severities).toEqual({
      unspecified: "2",
      trace: "1",
      debug: "1",
      info: "3",
      warn: "1",
      error: "1",
      fatal: "2",
    });
    expect(summary.matchedRows).toBe("11");
    expect(summary.services).toEqual({
      values: [{ value: "checkout", count: "11" }],
      otherCount: "0",
      complete: true,
    });
  });

  it("lists the ten most frequent values and counts the rest as other", async () => {
    const logs: Log[] = [];
    for (let i = 0; i < 12; i++)
      for (let j = 0; j <= i; j++) logs.push({ service: `s${String(i).padStart(2, "0")}` });
    logs.push({ service: null }, { service: null });
    const { queries } = fixture(logs);
    const summary = await summarizeLogs(queries, SINK, window);
    expect(summary.services.values.map((value) => value.value)).toEqual([
      "s11", "s10", "s09", "s08", "s07", "s06", "s05", "s04", "s03", "s02",
    ]);
    // s01 (2), the two nulls and s00 (1) fold into other.
    expect(summary.services.otherCount).toBe("5");
    expect(summary.services.complete).toBe(true);
  });

  it("can leave each facet's own filter out of its counts", async () => {
    const { queries } = fixture(
      [
        { service: "a", severity: 9, resources: { attr_host: "h1" } },
        { service: "b", severity: 9, resources: { attr_host: "h1" } },
        { service: "a", severity: 1, resources: { attr_host: "h1" } },
        { service: "a", severity: 9, resources: { attr_host: "h2" } },
      ],
      ["attr_host"],
    );
    const request = {
      ...window,
      serviceName: "a",
      minimumSeverity: 9,
      resourceFilters: [{ columnName: "attr_host", value: "h1" }],
    };
    const own = await summarizeLogs(queries, SINK, request);
    expect(own.matchedRows).toBe("1");
    expect(own.services.values).toEqual([{ value: "a", count: "1" }]);
    const excluding = await summarizeLogs(queries, SINK, { ...request, excludeOwnFacetFilter: true });
    expect(excluding.matchedRows).toBe("2");
    expect(excluding.services.values).toEqual([
      { value: "a", count: "1" },
      { value: "b", count: "1" },
    ]);
    expect(excluding.resourceFacets).toEqual([
      {
        columnName: "attr_host",
        facet: {
          values: [
            { value: "h1", count: "1" },
            { value: "h2", count: "1" },
          ],
          otherCount: "0",
          complete: true,
        },
      },
    ]);
  });

  it("answers zero counts for a Table that predates the timestamp column", async () => {
    const rows = logTable([{}], ["attr_host"]);
    const legacy = rows.select(rows.schema.fields.map((f) => f.name).filter((n) => n !== "timestamp"));
    const { queries } = fixture(testTable(legacy, { resourceId: TABLE, versionId: VERSION }), [
      "attr_host",
    ]);
    const summary = await summarizeLogs(queries, SINK, { ...window, bucketCount: 2 });
    expect(summary.matchedRows).toBe("0");
    expect(summary.buckets).toHaveLength(2);
    expect(summary.resourceFacets.map((facet) => facet.columnName)).toEqual(["attr_host"]);
  });

  it("rejects invalid bucket counts", async () => {
    const { queries } = fixture([{}]);
    for (const bucketCount of [0, 241, 1.5])
      expect(await status(summarizeLogs(queries, SINK, { ...window, bucketCount }))).toBe(400);
  });
});

describe("getLogOtlp", () => {
  const request = { commitId: COMMIT, versionId: VERSION, rowId: "1" };

  it("reads the exact row of the exact version a search reported", async () => {
    const { queries, scans } = fixture([
      { attributes: [["a", anyString("first")]] },
      { attributes: [["a", anyString("second")]] },
    ]);
    const detail = await getLogOtlp(queries, SINK, request);
    expect(detail.record).toMatchObject({
      attributes: [{ key: "a", value: { stringValue: "second" } }],
    });
    expect(detail.resource).toBeUndefined();
    expect(detail.scopeSchemaUrl).toBe("urn:scope");
    expect(scans[0]).toMatchObject({ rowIds: [{ start: 1n, end: 2n }], limit: 2 });
  });

  it("answers missing for another version, commit, sink or row", async () => {
    const { queries } = fixture([{}, { sink: "foreign-sink" }]);
    for (const value of [
      { ...request, versionId: "01900000-0000-7000-8000-0000000000dd" },
      { ...request, commitId: "01900000-0000-7000-8000-0000000000dd" },
      { ...request, rowId: "5" },
      { ...request, rowId: "18446744073709551615" },
    ])
      expect([value, await status(getLogOtlp(queries, SINK, value))]).toEqual([value, 404]);
    expect(await status(getLogOtlp(queries, SINK, { ...request, commitId: "nope" }))).toBe(400);
  });

  it("refuses stored records past the detail budget", async () => {
    const { queries } = fixture([{}, { attributes: [["a", anyString("x".repeat(1024 * 1024))]] }]);
    expect(await status(getLogOtlp(queries, SINK, request))).toBe(412);
  });
});

it("prints doubles as Rust's Display does", () => {
  expect(rustDouble(1.5)).toBe("1.5");
  expect(rustDouble(-0)).toBe("-0");
  expect(rustDouble(300)).toBe("300");
  expect(rustDouble(1e21)).toBe("1000000000000000000000");
  expect(rustDouble(1.25e-7)).toBe("0.000000125");
  expect(rustDouble(-123.456)).toBe("-123.456");
});
