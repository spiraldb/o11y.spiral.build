// Log search and summary requests: validation and the ScanDAL scans that answer them. Both
// select records with one shared filter, so a summary counts exactly what a search can list.
import { aggregate, topK, type Emit, type Expression } from "@spiraldb/sdk";
import type * as Wire from "./types.ts";

import {
  and,
  andFilter,
  binary,
  bool,
  caseWhen,
  column,
  eq,
  extStorage,
  f64,
  gte,
  i32,
  i64,
  isNotNull,
  lt,
  lte,
  numeric,
  saturatingI64,
  spql,
  timestampNanos,
  u8,
  utf8,
  utf8Struct,
} from "./expression.ts";
import { invalidArgument } from "./errors.ts";
import { OTLP_LOGS_DESCRIPTOR_BASE64 } from "./otlp-logs-descriptor.ts";
import { parseHexId, parseUint64 } from "./wire.ts";

/** The stored log timestamp: event time, else observed time, else ingestion time. */
export const LOG_TIMESTAMP_COLUMN = "timestamp";
export const ROW_ID_COLUMN = "__o11y_log_row_id";
export const MAX_ROWS = 2000;
export const MAX_SUMMARY_BUCKETS = 240;
/** Distinct values a facet counts exactly before it folds the rest into its other row. */
export const MAX_TRACKED_VALUES = 1024;
export const LISTED_VALUES = 10;
export const SEVERITY_BANDS = 7;
export const MAX_ATTRIBUTE_COLUMNS = 16;
export const MAX_ATTRIBUTE_FILTERS = 8;
const MAX_ATTRIBUTE_KEY_BYTES = 1024;
const MAX_ATTRIBUTE_VALUE_BYTES = 1024;
export const MAX_RESOURCE_FILTERS = 16;
export const BUCKET = "summary_bucket";
export const BAND = "summary_band";
const DEFAULT_LIMIT = 200;
const DEFAULT_BUCKETS = 60;

export const LOG_COLUMNS = [
  "time_unix_nano",
  "observed_time_unix_nano",
  "ingested_at_unix_nano",
  "severity_number",
  "severity_text",
  "service_name",
  "body_text",
  "trace_id",
  "span_id",
  "flags",
  "event_name",
  "sink_revision",
] as const;

export type AttributeSource = "record" | "resource" | "scope";
export interface AttributeRef {
  source: AttributeSource;
  key: string;
}
export type AttributeLiteral =
  | { type: "string"; value: string }
  | { type: "int"; value: bigint }
  | { type: "double"; value: number }
  | { type: "bool"; value: boolean };
export type AttributeOperator = "eq" | "neq" | "lt" | "lte" | "gt" | "gte";
export interface AttributeFilter {
  attribute: AttributeRef;
  operator: AttributeOperator;
  value: AttributeLiteral;
}
export interface ResourceFilter {
  columnName: string;
  value: string;
}

/** The filter shared by search and summary. The window is `[start, end)` in exact nanoseconds. */
export interface LogFilter {
  startTimeUnixNano: bigint;
  endTimeUnixNano: bigint;
  /** `""` matches an explicitly empty service name, never a missing one. */
  serviceName?: string;
  traceId?: Uint8Array;
  spanId?: Uint8Array;
  resourceFilters: ResourceFilter[];
  minimumSeverity?: number;
  /** Literal, case-sensitive substring. */
  bodyContains?: string;
  attributeFilters: AttributeFilter[];
}
export interface LogSearch extends LogFilter {
  attributeColumns: AttributeRef[];
  maxRows: number;
}
export interface LogSummaryRequest extends LogFilter {
  excludeOwnFacetFilter: boolean;
  bucketCount: number;
}

const SOURCES: Record<AttributeSource, { column: string; message: string; output: string }> = {
  record: {
    column: "log_record_proto",
    message: "opentelemetry.proto.logs.v1.LogRecord",
    output: "__o11y_record_attributes",
  },
  resource: {
    column: "resource_proto",
    message: "opentelemetry.proto.resource.v1.Resource",
    output: "__o11y_resource_attributes",
  },
  scope: {
    column: "scope_proto",
    message: "opentelemetry.proto.common.v1.InstrumentationScope",
    output: "__o11y_scope_attributes",
  },
};
const SOURCE_ORDER: AttributeSource[] = ["record", "resource", "scope"];

const encoder = new TextEncoder();
const byteLength = (value: string) => encoder.encode(value).length;

function sourceOf(value: string): AttributeSource {
  if (value === "record" || value === "resource" || value === "scope") return value;
  throw invalidArgument();
}

function attributeRefs(values: Wire.LogAttributeRef[] | null | undefined): AttributeRef[] {
  return (values ?? []).map((value) => ({ source: sourceOf(value.source), key: value.key }));
}

/** A finite decimal double literal; NaN, infinities and hexadecimal are rejected. */
function finiteDouble(text: string): number {
  const value = Number(text);
  if (!text || text.length > 64 || !/^[0-9+\-.eE]+$/.test(text) || !Number.isFinite(value))
    throw invalidArgument();
  return value;
}

function attributeFilters(
  values: Wire.LogAttributeFilter[] | null | undefined,
): AttributeFilter[] {
  return (values ?? []).map((filter) => {
    const literal = filter.value as { type: string; [key: string]: unknown };
    let value: AttributeLiteral;
    switch (literal.type) {
      case "string":
        value = { type: "string", value: String(literal.string) };
        break;
      case "int": {
        const int = BigInt.asIntN(64, BigInt(String(literal.int)));
        if (String(int) !== String(literal.int)) throw invalidArgument();
        value = { type: "int", value: int };
        break;
      }
      case "double":
        value = { type: "double", value: finiteDouble(String(literal.double)) };
        break;
      case "bool":
        value = { type: "bool", value: Boolean(literal.bool) };
        break;
      default:
        throw invalidArgument();
    }
    const operator = filter.operator;
    if (!["eq", "neq", "lt", "lte", "gt", "gte"].includes(operator)) throw invalidArgument();
    return {
      attribute: { source: sourceOf(filter.attribute.source), key: filter.attribute.key },
      operator: operator as AttributeOperator,
      value,
    };
  });
}

function validateAttributes(columns: AttributeRef[], filters: AttributeFilter[]) {
  const validKey = (attribute: AttributeRef) =>
    attribute.key.length > 0 && byteLength(attribute.key) <= MAX_ATTRIBUTE_KEY_BYTES;
  const unique = new Set(columns.map((column) => `${column.source}\u0000${column.key}`));
  if (
    columns.length > MAX_ATTRIBUTE_COLUMNS ||
    filters.length > MAX_ATTRIBUTE_FILTERS ||
    unique.size !== columns.length ||
    columns.some((column) => !validKey(column)) ||
    filters.some((filter) => {
      const ordered = filter.operator !== "eq" && filter.operator !== "neq";
      if (!validKey(filter.attribute)) return true;
      switch (filter.value.type) {
        case "string":
          return ordered || byteLength(filter.value.value) > MAX_ATTRIBUTE_VALUE_BYTES;
        case "bool":
          return ordered;
        case "double":
          return !Number.isFinite(filter.value.value);
        case "int":
          return false;
      }
    })
  )
    throw invalidArgument();
}

/**
 * A resource column name. An app sink names its columns `attr_` then a lowercase letter, at
 * most 64 bytes. A sink on the hosted collector names them `resource.<attribute key>`, the key
 * nonempty, at most 1,024 bytes and free of control characters, as the collector reads them.
 */
export function isResourceColumnName(name: string): boolean {
  if (name.startsWith("resource.")) {
    const key = name.slice("resource.".length);
    return key.length > 0 && byteLength(key) <= 1024 && !CONTROL.test(key);
  }
  return name.length <= 64 && /^attr_[a-z][a-z0-9_]*$/.test(name);
}

const CONTROL = /[\u0000-\u001f\u007f-\u009f]/;

function validateFilter(filter: LogFilter) {
  validateAttributes([], filter.attributeFilters);
  const names = new Set(filter.resourceFilters.map((value) => value.columnName));
  if (
    filter.resourceFilters.length > MAX_RESOURCE_FILTERS ||
    names.size !== filter.resourceFilters.length ||
    filter.resourceFilters.some(
      (value) => !isResourceColumnName(value.columnName) || byteLength(value.value) > 1024,
    ) ||
    filter.startTimeUnixNano >= filter.endTimeUnixNano ||
    (filter.traceId && filter.traceId.every((byte) => byte === 0)) ||
    (filter.spanId && filter.spanId.every((byte) => byte === 0)) ||
    (filter.spanId && !filter.traceId) ||
    (filter.minimumSeverity !== undefined &&
      !(filter.minimumSeverity >= 0 && filter.minimumSeverity <= 24)) ||
    (filter.serviceName !== undefined && byteLength(filter.serviceName) > 1024) ||
    (filter.bodyContains !== undefined &&
      (filter.bodyContains.length === 0 || byteLength(filter.bodyContains) > 1024))
  )
    throw invalidArgument();
}

function filterOf(request: Wire.SearchLogsRequest | Wire.SummarizeLogsRequest): LogFilter {
  const traceId = request.traceId == null ? undefined : parseHexId(request.traceId, 16);
  const spanId = request.spanId == null ? undefined : parseHexId(request.spanId, 8);
  return {
    startTimeUnixNano: parseUint64(request.startTimeUnixNano),
    endTimeUnixNano: parseUint64(request.endTimeUnixNano),
    serviceName: request.serviceName ?? undefined,
    traceId,
    spanId,
    resourceFilters: (request.resourceFilters ?? []).map(({ columnName, value }) => ({
      columnName,
      value,
    })),
    minimumSeverity: request.minimumSeverity ?? undefined,
    bodyContains: request.bodyContains ?? undefined,
    attributeFilters: attributeFilters(request.attributeFilters),
  };
}

/** The validated domain form of a wire search request. */
export function logSearch(request: Wire.SearchLogsRequest): LogSearch {
  const search: LogSearch = {
    ...filterOf(request),
    attributeColumns: attributeRefs(request.attributeColumns),
    maxRows: request.limit ?? DEFAULT_LIMIT,
  };
  validateFilter(search);
  validateAttributes(search.attributeColumns, search.attributeFilters);
  if (!Number.isInteger(search.maxRows) || search.maxRows <= 0 || search.maxRows > MAX_ROWS)
    throw invalidArgument();
  return search;
}

/** The validated domain form of a wire summary request. */
export function logSummaryRequest(request: Wire.SummarizeLogsRequest): LogSummaryRequest {
  const summary: LogSummaryRequest = {
    ...filterOf(request),
    excludeOwnFacetFilter: request.excludeOwnFacetFilter ?? false,
    bucketCount: request.bucketCount ?? DEFAULT_BUCKETS,
  };
  if (
    !Number.isInteger(summary.bucketCount) ||
    summary.bucketCount <= 0 ||
    summary.bucketCount > MAX_SUMMARY_BUCKETS
  )
    throw invalidArgument();
  validateFilter(summary);
  return summary;
}

/** Width of each bucket. The last bucket can be narrower, ending at the exclusive end. */
export function bucketWidth(request: LogSummaryRequest): bigint {
  const range = request.endTimeUnixNano - request.startTimeUnixNano;
  const count = BigInt(request.bucketCount);
  return (range + count - 1n) / count;
}
/** Buckets that cover the window at {@link bucketWidth}; can be fewer than requested. */
export function bucketCount(request: LogSummaryRequest): number {
  const range = request.endTimeUnixNano - request.startTimeUnixNano;
  const width = bucketWidth(request);
  return Number((range + width - 1n) / width);
}

/** The selector compares against a JSON string literal. */
function selector(key: string): string {
  return `attributes[key=${JSON.stringify(key)}]`;
}

let descriptor: Uint8Array | undefined;
function otlpDescriptor(): Uint8Array {
  descriptor ??= Uint8Array.from(atob(OTLP_LOGS_DESCRIPTOR_BASE64), (c) => c.charCodeAt(0));
  return descriptor;
}

function protoCall(fn: string, source: AttributeSource, selection: Expression): Expression {
  const { column: name, message } = SOURCES[source];
  return spql(fn, column(name), binary(otlpDescriptor()), utf8(message), selection);
}

/** The scalar arms of OTLP `AnyValue`, plus the matched `key` to tell present from absent. */
const ARMS = [
  ["key", "key"],
  ["string", "value.string_value"],
  ["int", "value.int_value"],
  ["double", "value.double_value"],
  ["bool", "value.bool_value"],
  ["bytes", "value.bytes_value"],
] as const;
export type AttributeArm = (typeof ARMS)[number][0];

/** The decode output field holding one arm of the request's `index`th attribute column. */
export function attributeField(index: number, arm: AttributeArm): string {
  return `c${index}_${arm}`;
}
export function attributeOutput(source: AttributeSource): string {
  return SOURCES[source].output;
}

/** One `spql.proto.decode` per payload column that has requested attributes. */
function attributeProjections(columns: AttributeRef[]) {
  const outputs: { name: string; expression: Expression }[] = [];
  for (const source of SOURCE_ORDER) {
    const fields: [string, string][] = [];
    columns.forEach((attribute, index) => {
      if (attribute.source !== source) return;
      const prefix = selector(attribute.key);
      for (const [arm, suffix] of ARMS)
        fields.push([attributeField(index, arm), `${prefix}.${suffix}`]);
    });
    if (fields.length === 0) continue;
    outputs.push({
      name: SOURCES[source].output,
      expression: protoCall("spql.proto.decode", source, utf8Struct(fields)),
    });
  }
  return outputs;
}

const OPERATOR_FUNCTIONS: Record<AttributeOperator, string> = {
  eq: "spql.eq",
  neq: "spql.neq",
  lt: "spql.lt",
  lte: "spql.lte",
  gt: "spql.gt",
  gte: "spql.gte",
};

/** Comparison on the attribute's typed `AnyValue` arm; nulls do not match, even for `neq`. */
function attributeFilter(filter: AttributeFilter): Expression {
  const [arm, value] = {
    string: () => ["string_value", utf8(filter.value.value as string)] as const,
    int: () => ["int_value", i64(filter.value.value as bigint)] as const,
    double: () => ["double_value", f64(filter.value.value as number)] as const,
    bool: () => ["bool_value", bool(filter.value.value as boolean)] as const,
  }[filter.value.type]();
  const path = `${selector(filter.attribute.key)}.value.${arm}`;
  const extracted = protoCall("spql.proto.get", filter.attribute.source, utf8(path));
  return spql(OPERATOR_FUNCTIONS[filter.operator], extracted, value);
}

export function sinkFilter(sinkId: string): Expression {
  return eq(column("sink_id"), utf8(sinkId));
}

/** Native predicates shared by search and summary, so both select exactly the same records. */
export function logFilter(filter: LogFilter, sinkId: string): Expression {
  const time = () => column(LOG_TIMESTAMP_COLUMN);
  // Rows without a timestamp are outside every window. The comparisons alone exclude them;
  // stating it lets planning rule out fragments written before the column, which read as null.
  let result = andFilter(
    and(
      isNotNull(time()),
      and(
        gte(time(), timestampNanos(filter.startTimeUnixNano)),
        lt(time(), timestampNanos(filter.endTimeUnixNano)),
      ),
    ),
    sinkFilter(sinkId),
  );
  const add = (predicate: Expression) => (result = andFilter(result, predicate));
  if (filter.serviceName !== undefined)
    add(eq(column("service_name"), utf8(filter.serviceName)));
  if (filter.minimumSeverity !== undefined)
    add(gte(column("severity_number"), i32(filter.minimumSeverity)));
  if (filter.bodyContains !== undefined)
    add(spql("spql.str.contains", column("body_text"), utf8(filter.bodyContains)));
  if (filter.traceId) add(eq(column("trace_id"), binary(filter.traceId)));
  if (filter.spanId) add(eq(column("span_id"), binary(filter.spanId)));
  for (const resource of filter.resourceFilters)
    add(eq(column(resource.columnName), utf8(resource.value)));
  for (const attribute of filter.attributeFilters) add(attributeFilter(attribute));
  return result;
}

export interface LogScanOptions {
  projection?: { name: string; expression: Expression }[];
  columns?: string[];
  filter: Expression;
  emit: Emit;
  rowIdColumn?: string;
}

/** Newest-first top-k of matching records, with the requested attributes decoded. */
export function searchScanOptions(
  search: LogSearch,
  sinkId: string,
  resourceColumns: readonly string[],
): LogScanOptions {
  const columns = [...LOG_COLUMNS, ...resourceColumns, LOG_TIMESTAMP_COLUMN];
  // Attribute outputs are computed, so every output is a projection. The stored timestamp
  // passes through unchanged, which lets the top-k skip splits that cannot hold a winner.
  const projection = [
    ...columns.map((name) => ({ name, expression: column(name) })),
    ...attributeProjections(search.attributeColumns),
  ];
  return {
    projection,
    filter: logFilter(search, sinkId),
    // `k` is one more than the rows returned, so a full result shows whether more matched.
    emit: topK(
      [{ column: LOG_TIMESTAMP_COLUMN, descending: true, nullsFirst: false }],
      search.maxRows + 1,
    ),
    rowIdColumn: ROW_ID_COLUMN,
  };
}

/** The record's bucket: its log timestamp as whole bucket widths from the window start. */
function bucketIndex(request: LogSummaryRequest): Expression {
  const start = saturatingI64(request.startTimeUnixNano);
  const time = () => extStorage(column(LOG_TIMESTAMP_COLUMN));
  // The filter admits only records in the window. Clamping keeps the subtraction defined for
  // any row the projection might see before the filter applies.
  const fromStart = caseWhen([[lt(time(), i64(start)), i64(start)]], time());
  return numeric(
    "div",
    numeric("sub", fromStart, i64(start)),
    i64(checkedI64(bucketWidth(request))),
  );
}

function checkedI64(value: bigint): bigint {
  if (value !== saturatingI64(value)) throw invalidArgument();
  return value;
}

/** 0 for severity number 0 or outside 1 to 24, then 1 to 6 for TRACE to FATAL. */
function severityBand(): Expression {
  const severity = () => column("severity_number");
  const branches = [1, 2, 3, 4, 5, 6].map((band) => {
    const low = band * 4 - 3;
    return [and(gte(severity(), i32(low)), lte(severity(), i32(low + 3))), u8(band)] as const;
  });
  return caseWhen(branches, u8(0));
}

/** Counts by bucket and severity band. */
export function volumeScanOptions(request: LogSummaryRequest, sinkId: string): LogScanOptions {
  const filter = request.excludeOwnFacetFilter
    ? { ...request, minimumSeverity: undefined }
    : request;
  return {
    projection: [
      { name: BUCKET, expression: bucketIndex(request) },
      { name: BAND, expression: severityBand() },
    ],
    filter: logFilter(filter, sinkId),
    // Every possible group, so none fold into the other row.
    emit: aggregate([BUCKET, BAND], [], bucketCount(request) * SEVERITY_BANDS),
  };
}

/** The most frequent values of one string column among matching records. */
export function facetScanOptions(
  request: LogSummaryRequest,
  sinkId: string,
  columnName: string,
): LogScanOptions {
  let filter: LogFilter = request;
  if (request.excludeOwnFacetFilter) {
    filter =
      columnName === "service_name"
        ? { ...request, serviceName: undefined }
        : {
            ...request,
            resourceFilters: request.resourceFilters.filter((f) => f.columnName !== columnName),
          };
  }
  return {
    columns: [columnName],
    filter: logFilter(filter, sinkId),
    emit: aggregate([columnName], [], MAX_TRACKED_VALUES),
  };
}
