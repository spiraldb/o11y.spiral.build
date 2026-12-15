// Log search, summary and exact-row OTLP detail, read from the sink's log Table in the browser
// with the signed-in user's delegated authority.
import { DataType, type RecordBatch, type Schema, type Vector } from "apache-arrow";
import { OTHER_COLUMN, ROWS_COLUMN, type Table } from "@spiraldb/sdk";
import type * as Wire from "./types.ts";

import {
  deadlineExceeded,
  invalidArgument,
  notFound,
  queryBudgetExceeded,
  unavailable,
} from "./errors.ts";
import {
  BAND,
  BUCKET,
  LISTED_VALUES,
  LOG_TIMESTAMP_COLUMN,
  ROW_ID_COLUMN,
  attributeField,
  attributeOutput,
  bucketCount,
  bucketWidth,
  facetScanOptions,
  logSearch,
  logSummaryRequest,
  searchScanOptions,
  sinkFilter,
  volumeScanOptions,
  type AttributeArm,
  type AttributeRef,
  type LogScanOptions,
  type LogSearch,
  type LogSummaryRequest,
  type ResourceFilter,
} from "./log-scan.ts";
import { decodeLogPayloadJson, OtlpJsonError } from "./otlp-json.ts";
import { withDeadline, type BrowserQueries, type TableBinding } from "./session.ts";
import { base64, hex, jsonBytes, parseUint64 } from "./wire.ts";

const MAX_SEARCH_BYTES = 4 * 1024 * 1024;
/** Bytes the storage budget reserves for result metadata. */
const RESPONSE_OVERHEAD = 4096;
const MAX_LOG_OTLP_BYTES = 4 * 1024 * 1024;
const MAX_STORED_DETAIL_BYTES = 1024 * 1024;
const DETAIL_COLUMNS = [
  "log_record_proto",
  "resource_proto",
  "scope_proto",
  "resource_schema_url",
  "scope_schema_url",
];

export interface QueryOptions {
  signal?: AbortSignal;
}

interface LogSink {
  binding: TableBinding;
  revision: string;
  resourceColumns: Wire.LogResourceColumn[];
}

/** The sink's log Table binding and its resource columns at one sink revision. */
async function logSink(queries: BrowserQueries, sinkId: string, signal: AbortSignal) {
  const [sink, columns] = await Promise.all([
    queries.api.getSink(sinkId, { signal }),
    queries.api.listLogResourceColumns(sinkId, { signal }),
  ]);
  return {
    binding: { ...sink.logsBinding, tableId: sink.logsTableId },
    revision: columns.sinkRevision,
    resourceColumns: columns.columns.map(({ columnName, attributeKey }) => ({
      columnName,
      attributeKey,
    })),
  } satisfies LogSink;
}

function checkDeadline(deadline: number) {
  if (Date.now() >= deadline) throw deadlineExceeded();
}

/** Filters may name only configured resource columns; checked after the Table read is authorized. */
function checkMembership(filters: ResourceFilter[], resourceColumns: readonly string[]) {
  if (filters.some((filter) => !resourceColumns.includes(filter.columnName)))
    throw invalidArgument();
}

/** Whether `table` predates the log timestamp column; no row has one, so every window is empty. */
async function lacksLogTimestamp(table: Table, signal: AbortSignal): Promise<boolean> {
  try {
    const schema = await table.schema(signal);
    return !schema.fields.some((field) => field.name === LOG_TIMESTAMP_COLUMN);
  } catch {
    return false;
  }
}

/** Configured resource columns are nullable strings. */
function checkResourceSchema(schema: Schema, resourceColumns: readonly string[]) {
  for (const name of resourceColumns) {
    const field = schema.fields.find((value) => value.name === name);
    if (!field || !isString(field.type) || !field.nullable) throw unavailable();
  }
}
function isString(type: DataType): boolean {
  return DataType.isUtf8(type) || DataType.isUtf8View(type);
}

function scan(table: Table, options: LogScanOptions, signal: AbortSignal) {
  return table.scan({ ...options, signal });
}

function child(batch: RecordBatch, name: string): Vector {
  const vector = batch.getChild(name);
  if (!vector) throw unavailable();
  return vector;
}

/** UTF-8 byte length without encoding. */
function utf8Length(value: string): number {
  let bytes = 0;
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i);
    if (code < 0x80) bytes += 1;
    else if (code < 0x800) bytes += 2;
    else if (code >= 0xd800 && code <= 0xdbff && i + 1 < value.length) {
      bytes += 4;
      i += 1;
    } else bytes += 3;
  }
  return bytes;
}

/** Six bytes cover JSON escaping of each UTF-8 byte and hex IDs. */
const escaped = (base: number, sizes: number[]) => sizes.reduce((sum, size) => sum + size * 6, base);

type AttributeValue =
  | { type: "absent" }
  | { type: "other" }
  | { type: "string"; value: string }
  | { type: "int"; value: bigint }
  | { type: "double"; value: number }
  | { type: "bool"; value: boolean }
  | { type: "bytes"; value: Uint8Array };

/** Bytes a value can occupy in the JSON response, before escaping. */
function attributeValueLength(value: AttributeValue): number {
  switch (value.type) {
    case "string":
      return utf8Length(value.value);
    case "bytes":
      return value.value.length * 2;
    case "int":
    case "double":
      return 24;
    default:
      return 8;
  }
}

/** Decimal digits of a finite double as Rust's `Display` prints them: never in exponent form. */
export function rustDouble(value: number): string {
  if (Object.is(value, -0)) return "-0";
  const [mantissa, exponentText] = Math.abs(value).toExponential().split("e");
  const exponent = Number(exponentText);
  const digits = mantissa.replace(".", "");
  const sign = value < 0 ? "-" : "";
  const point = exponent + 1;
  if (point <= 0) return `${sign}0.${"0".repeat(-point)}${digits}`;
  if (point >= digits.length) return `${sign}${digits}${"0".repeat(point - digits.length)}`;
  return `${sign}${digits.slice(0, point)}.${digits.slice(point)}`;
}

/** OTLP JSON spells non-finite doubles as strings; keep that spelling for every double. */
function doubleText(value: number): string {
  if (Number.isNaN(value)) return "NaN";
  if (value === Infinity) return "Infinity";
  if (value === -Infinity) return "-Infinity";
  return rustDouble(value);
}

function attributeWire(value: AttributeValue): Wire.LogAttributeValue {
  switch (value.type) {
    case "absent":
      return { type: "gap", gap: "absent" };
    case "other":
      return { type: "gap", gap: "non_scalar" };
    case "string":
      return { type: "string", string: value.value };
    case "int":
      return { type: "int", int: value.value.toString() };
    case "double":
      return { type: "double", double: doubleText(value.value) };
    case "bool":
      return { type: "bool", bool: value.value };
    case "bytes":
      return { type: "bytes", bytes: base64(value.value) };
  }
}

/** Typed views over the decode outputs of one batch, in request column order. */
function attributeReader(batch: RecordBatch, columns: AttributeRef[]) {
  const views = columns.map((column, index) => {
    const present = child(batch, attributeOutput(column.source));
    const arm = (name: AttributeArm) => {
      const vector = present.getChild(attributeField(index, name));
      if (!vector) throw unavailable();
      return vector;
    };
    return {
      present,
      key: arm("key"),
      string: arm("string"),
      int: arm("int"),
      double: arm("double"),
      bool: arm("bool"),
      bytes: arm("bytes"),
    };
  });
  return (row: number): AttributeValue[] =>
    views.map((view) => {
      if (!view.present.isValid(row) || !view.key.isValid(row)) return { type: "absent" };
      if (view.string.isValid(row)) return { type: "string", value: view.string.get(row) };
      if (view.int.isValid(row)) return { type: "int", value: BigInt(view.int.get(row)) };
      if (view.double.isValid(row)) return { type: "double", value: view.double.get(row) };
      if (view.bool.isValid(row)) return { type: "bool", value: view.bool.get(row) };
      if (view.bytes.isValid(row)) return { type: "bytes", value: view.bytes.get(row) };
      return { type: "other" };
    });
}

/** Rows of one batch, with their conservative JSON cost. */
function logReader(batch: RecordBatch, resourceColumns: readonly string[]) {
  checkResourceSchema(batch.schema, resourceColumns);
  const v = {
    rowId: child(batch, ROW_ID_COLUMN),
    time: child(batch, "time_unix_nano"),
    observed: child(batch, "observed_time_unix_nano"),
    ingested: child(batch, "ingested_at_unix_nano"),
    severity: child(batch, "severity_number"),
    severityText: child(batch, "severity_text"),
    service: child(batch, "service_name"),
    body: child(batch, "body_text"),
    trace: child(batch, "trace_id"),
    span: child(batch, "span_id"),
    flags: child(batch, "flags"),
    event: child(batch, "event_name"),
    revision: child(batch, "sink_revision"),
  };
  const required = [
    v.rowId, v.time, v.observed, v.ingested, v.severity, v.severityText,
    v.trace, v.span, v.flags, v.event, v.revision,
  ];
  const resources = [...resourceColumns]
    .sort()
    .map((name) => [name, child(batch, name)] as const);
  const optional = (vector: Vector, row: number): string | undefined =>
    vector.isValid(row) ? vector.get(row) : undefined;
  return {
    cost(row: number): number {
      if (required.some((vector) => !vector.isValid(row))) throw unavailable();
      let bytes = escaped(1056, [
        utf8Length(v.severityText.get(row)),
        utf8Length(v.event.get(row)),
        utf8Length(optional(v.service, row) ?? ""),
        utf8Length(optional(v.body, row) ?? ""),
        v.trace.get(row).length,
        v.span.get(row).length,
      ]);
      for (const [name, values] of resources)
        bytes += escaped(16, [utf8Length(name), utf8Length(optional(values, row) ?? "")]);
      return bytes;
    },
    row(row: number, attributeValues: AttributeValue[]): Wire.LogRow {
      const wire: Wire.LogRow = {
        rowId: String(v.rowId.get(row)),
        sinkRevision: String(v.revision.get(row)),
        resourceValues: Object.fromEntries(
          resources.map(([name, values]) => [name, optional(values, row) ?? null]),
        ),
        attributeValues: attributeValues.map(attributeWire),
        timeUnixNano: String(v.time.get(row)),
        observedTimeUnixNano: String(v.observed.get(row)),
        ingestedAtUnixNano: String(v.ingested.get(row)),
        severityNumber: v.severity.get(row),
        severityText: v.severityText.get(row),
        traceId: hex(v.trace.get(row)),
        spanId: hex(v.span.get(row)),
        flags: v.flags.get(row),
        eventName: v.event.get(row),
      };
      const body = optional(v.body, row);
      if (body !== undefined) wire.bodyText = body;
      const service = optional(v.service, row);
      if (service !== undefined) wire.serviceName = service;
      return wire;
    },
  };
}

interface SearchResult {
  rows: Wire.LogRow[];
  truncation?: Wire.LogTruncation;
}

/** Newest-first rows until the row limit or the response budget, whichever comes first. */
async function readRows(
  table: Table,
  search: LogSearch,
  sinkId: string,
  resourceColumns: readonly string[],
  maxResponseBytes: number,
  signal: AbortSignal,
  deadline: number,
): Promise<SearchResult> {
  const result: SearchResult = { rows: [] };
  let opened;
  try {
    opened = await scan(table, searchScanOptions(search, sinkId, resourceColumns), signal);
  } catch (error) {
    if (await lacksLogTimestamp(table, signal)) return result;
    throw error;
  }
  checkResourceSchema(opened.schema, resourceColumns);
  let bytes = RESPONSE_OVERHEAD;
  for await (const batch of opened.batches(signal)) {
    const logs = logReader(batch, resourceColumns);
    const attributes = attributeReader(batch, search.attributeColumns);
    for (let row = 0; row < batch.numRows; row++) {
      checkDeadline(deadline);
      if (result.rows.length === search.maxRows) {
        result.truncation = "rows";
        return result;
      }
      const values = attributes(row);
      const cost =
        logs.cost(row) + escaped(0, values.map((value) => 16 + attributeValueLength(value)));
      if (cost > Math.max(0, maxResponseBytes - bytes)) {
        result.truncation = "response_bytes";
        return result;
      }
      bytes += cost;
      result.rows.push(logs.row(row, values));
    }
  }
  checkDeadline(deadline);
  return result;
}

/**
 * Newest-first log records in the window, by each record's log timestamp, at the log Table's
 * branch head now. Filters apply in the scan before the row limit, so sparse matches far
 * behind earlier rows are found.
 */
export async function searchLogs(
  queries: BrowserQueries,
  sinkId: string,
  request: Wire.SearchLogsRequest,
  options: QueryOptions = {},
): Promise<Wire.SearchLogsResponse> {
  const search = logSearch(request);
  return withDeadline(async (signal, deadline) => {
    const sink = await logSink(queries, sinkId, signal);
    // Definitions can hold sixteen escaped 1 KiB keys; reserve their JSON size first.
    const maxResponseBytes = MAX_SEARCH_BYTES - jsonBytes(sink.resourceColumns);
    const { table, commitId } = await queries.resolve(sinkId, sink.binding, signal);
    const names = sink.resourceColumns.map((column) => column.columnName);
    checkMembership(search.resourceFilters, names);
    const result = await readRows(table, search, sinkId, names, maxResponseBytes, signal, deadline);
    const response: Wire.SearchLogsResponse = {
      sinkRevision: sink.revision,
      resourceColumns: sink.resourceColumns,
      tableId: table.identity.resourceId,
      versionId: table.identity.versionId,
      commitId,
      order: "newest_first",
      rows: [],
    };
    if (result.truncation) response.truncation = result.truncation;
    // Rebudget with the exact JSON the service would have sent.
    let bytes = jsonBytes(response);
    for (const row of result.rows) {
      const cost = jsonBytes(row) + (response.rows.length > 0 ? 1 : 0);
      if (bytes + cost > MAX_SEARCH_BYTES - 256) {
        response.truncation = "response_bytes";
        break;
      }
      bytes += cost;
      response.rows.push(row);
    }
    if (jsonBytes(response) > MAX_SEARCH_BYTES) throw unavailable();
    return response;
  }, options.signal);
}

/** The scan's single merged aggregate result. */
async function aggregateResult(
  table: Table,
  options: LogScanOptions,
  signal: AbortSignal,
): Promise<RecordBatch> {
  const batches: RecordBatch[] = [];
  for await (const batch of (await scan(table, options, signal)).batches(signal))
    batches.push(batch);
  if (batches.length !== 1) throw unavailable();
  return batches[0];
}

type SeverityCounts = Wire.LogSeverityCounts;
const BANDS = ["unspecified", "trace", "debug", "info", "warn", "error", "fatal"] as const;
type BandCounts = Record<(typeof BANDS)[number], bigint>;
const emptyBands = (): BandCounts =>
  Object.fromEntries(BANDS.map((band) => [band, 0n])) as BandCounts;
const bandsWire = (counts: BandCounts): SeverityCounts =>
  Object.fromEntries(BANDS.map((band) => [band, String(counts[band])])) as SeverityCounts;

const U64_MAX = (1n << 64n) - 1n;
function addChecked(left: bigint, right: bigint): bigint {
  const sum = left + right;
  if (sum > U64_MAX) throw unavailable();
  return sum;
}

async function volume(
  table: Table,
  request: LogSummaryRequest,
  sinkId: string,
  signal: AbortSignal,
) {
  const result = await aggregateResult(table, volumeScanOptions(request, sinkId), signal);
  const bucket = child(result, BUCKET);
  const band = child(result, BAND);
  const rows = child(result, ROWS_COLUMN);
  const other = child(result, OTHER_COLUMN);
  const buckets = Array.from({ length: bucketCount(request) }, emptyBands);
  const severities = emptyBands();
  let matched = 0n;
  for (let row = 0; row < result.numRows; row++) {
    // Every group fits under the cap, and the filter admits only in-window clocks: a folded,
    // null or out-of-range group means the counts cannot be trusted.
    if (!other.isValid(row) || other.get(row) || !bucket.isValid(row) || !band.isValid(row))
      throw unavailable();
    const n = BigInt(rows.get(row));
    const index = BigInt(bucket.get(row));
    const name = BANDS[band.get(row)];
    if (index < 0n || index >= BigInt(buckets.length) || name === undefined) throw unavailable();
    const counts = buckets[Number(index)];
    counts[name] = addChecked(counts[name], n);
    severities[name] = addChecked(severities[name], n);
    matched = addChecked(matched, n);
  }
  return { buckets, severities, matched };
}

interface FacetCounts {
  values: [string | null, bigint][];
  other: bigint;
  complete: boolean;
}

async function facet(
  table: Table,
  request: LogSummaryRequest,
  sinkId: string,
  columnName: string,
  requireNullable: boolean,
  signal: AbortSignal,
): Promise<FacetCounts> {
  const result = await aggregateResult(
    table,
    facetScanOptions(request, sinkId, columnName),
    signal,
  );
  const field = result.schema.fields.find((value) => value.name === columnName);
  // A promoted resource column is a nullable string, as search requires.
  if (!field || (requireNullable && !field.nullable) || !isString(field.type)) throw unavailable();
  const values = child(result, columnName);
  const rows = child(result, ROWS_COLUMN);
  const other = child(result, OTHER_COLUMN);
  const counts: FacetCounts = { values: [], other: 0n, complete: true };
  for (let row = 0; row < result.numRows; row++) {
    const n = BigInt(rows.get(row));
    if (!other.isValid(row)) throw unavailable();
    if (other.get(row)) {
      counts.complete = false;
      counts.other = addChecked(counts.other, n);
    } else counts.values.push([values.isValid(row) ? values.get(row) : null, n]);
  }
  // Most frequent first; ties by value, null first, as Rust orders `Option<String>`.
  counts.values.sort(([a, x], [b, y]) => {
    if (x !== y) return x > y ? -1 : 1;
    if (a === b) return 0;
    if (a === null) return -1;
    if (b === null) return 1;
    return compareUtf8(a, b);
  });
  for (const [, n] of counts.values.slice(LISTED_VALUES)) counts.other = addChecked(counts.other, n);
  counts.values = counts.values.slice(0, LISTED_VALUES);
  return counts;
}

/** Byte order of the UTF-8 encodings, as Rust compares strings. */
function compareUtf8(a: string, b: string): number {
  const left = new TextEncoder().encode(a);
  const right = new TextEncoder().encode(b);
  for (let i = 0; i < Math.min(left.length, right.length); i++)
    if (left[i] !== right[i]) return left[i] - right[i];
  return left.length - right.length;
}

const facetWire = (counts: FacetCounts): Wire.LogFacet => ({
  values: counts.values.map(([value, count]) => ({ value, count: String(count) })),
  otherCount: String(counts.other),
  complete: counts.complete,
});
const emptyFacet = (): FacetCounts => ({ values: [], other: 0n, complete: false });

/**
 * Exact counts of matching records by time bucket and severity, and their most frequent
 * services and resource values, over the window at the log Table's branch head now.
 */
export async function summarizeLogs(
  queries: BrowserQueries,
  sinkId: string,
  request: Wire.SummarizeLogsRequest,
  options: QueryOptions = {},
): Promise<Wire.SummarizeLogsResponse> {
  const summary = logSummaryRequest(request);
  return withDeadline(async (signal) => {
    const sink = await logSink(queries, sinkId, signal);
    const { table } = await queries.resolve(sinkId, sink.binding, signal);
    const names = sink.resourceColumns.map((column) => column.columnName);
    checkMembership(summary.resourceFilters, names);
    let counted;
    try {
      counted = await Promise.all([
        volume(table, summary, sinkId, signal),
        facet(table, summary, sinkId, "service_name", false, signal),
        Promise.all(names.map((name) => facet(table, summary, sinkId, name, true, signal))),
      ]);
    } catch (error) {
      if (!(await lacksLogTimestamp(table, signal))) throw error;
      counted = [
        {
          buckets: Array.from({ length: bucketCount(summary) }, emptyBands),
          severities: emptyBands(),
          matched: 0n,
        },
        emptyFacet(),
        names.map(emptyFacet),
      ] as const;
    }
    const [{ buckets, severities, matched }, services, resources] = counted;
    const width = bucketWidth(summary);
    return {
      sinkRevision: sink.revision,
      tableId: table.identity.resourceId,
      versionId: table.identity.versionId,
      bucketWidthNanos: String(width),
      buckets: buckets.map((counts, index) => ({
        startTimeUnixNano: String(summary.startTimeUnixNano + BigInt(index) * width),
        counts: bandsWire(counts),
      })),
      severities: bandsWire(severities),
      services: facetWire(services),
      resourceFacets: names.map((columnName, index) => ({
        columnName,
        facet: facetWire(resources[index]),
      })),
      matchedRows: String(matched),
    };
  }, options.signal);
}

/**
 * The OTLP JSON of one stored record: the exact row a search returned, in the exact Table
 * version it read, resolved through the Project commit the search reported.
 */
export async function getLogOtlp(
  queries: BrowserQueries,
  sinkId: string,
  request: Wire.GetLogOtlpRequest,
  options: QueryOptions = {},
): Promise<Wire.GetLogOtlpResponse> {
  if (!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(request.commitId))
    throw invalidArgument();
  const rowId = parseUint64(request.rowId);
  return withDeadline(async (signal, deadline) => {
    const sink = await queries.api.getSink(sinkId, { signal });
    const binding = { ...sink.logsBinding, tableId: sink.logsTableId };
    // Resolve the configured path through Catalog; Arbor may know a prepared version even
    // if the writer never published it.
    const table = await queries.resolveAt(sinkId, binding, request.commitId, signal);
    if (table.identity.versionId !== request.versionId) throw notFound();
    // Spiral assigns row IDs from half-open ranges, so the largest u64 is never a row ID.
    if (rowId === U64_MAX) throw notFound();
    const opened = await table.scan({
      columns: DETAIL_COLUMNS,
      filter: sinkFilter(sinkId),
      rowIdColumn: ROW_ID_COLUMN,
      rowIds: [{ start: rowId, end: rowId + 1n }],
      // A second hit signals an invariant violation.
      limit: 2,
      batchRows: 2,
      signal,
    });
    let detail: Wire.GetLogOtlpResponse | undefined;
    for await (const batch of opened.batches(signal)) {
      checkDeadline(deadline);
      if (batch.numRows === 0) continue;
      if (batch.numRows !== 1 || detail) throw unavailable();
      detail = decodeDetail(batch, rowId);
    }
    checkDeadline(deadline);
    if (!detail) throw notFound();
    if (jsonBytes(detail) > MAX_LOG_OTLP_BYTES) throw queryBudgetExceeded();
    return detail;
  }, options.signal);
}

function decodeDetail(batch: RecordBatch, rowId: bigint): Wire.GetLogOtlpResponse {
  const id = child(batch, ROW_ID_COLUMN);
  const [record, resource, scope, resourceSchemaUrl, scopeSchemaUrl] = DETAIL_COLUMNS.map(
    (name) => child(batch, name),
  );
  if (
    !id.isValid(0) ||
    BigInt(id.get(0)) !== rowId ||
    !record.isValid(0) ||
    !resourceSchemaUrl.isValid(0) ||
    !scopeSchemaUrl.isValid(0)
  )
    throw unavailable();
  const recordBytes: Uint8Array = record.get(0);
  const resourceBytes: Uint8Array | null = resource.isValid(0) ? resource.get(0) : null;
  const scopeBytes: Uint8Array | null = scope.isValid(0) ? scope.get(0) : null;
  const resourceUrl: string = resourceSchemaUrl.get(0);
  const scopeUrl: string = scopeSchemaUrl.get(0);
  const stored =
    recordBytes.length +
    (resourceBytes?.length ?? 0) +
    (scopeBytes?.length ?? 0) +
    utf8Length(resourceUrl) +
    utf8Length(scopeUrl);
  if (stored > MAX_STORED_DETAIL_BYTES) throw queryBudgetExceeded();
  let payload;
  try {
    payload = decodeLogPayloadJson(recordBytes, resourceBytes, scopeBytes);
  } catch (error) {
    if (error instanceof OtlpJsonError && error.kind === "structure_limit")
      throw queryBudgetExceeded();
    throw unavailable();
  }
  const detail: Wire.GetLogOtlpResponse = {
    record: payload.record,
    resourceSchemaUrl: resourceUrl,
    scopeSchemaUrl: scopeUrl,
  };
  if (payload.resource !== undefined) detail.resource = payload.resource;
  if (payload.scope !== undefined) detail.scope = payload.scope;
  return detail;
}
