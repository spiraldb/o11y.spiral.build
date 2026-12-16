// Span reads from the sink's trace Table in the browser, with the signed-in user's delegated
// authority: every stored span of one trace, or spans starting in a window. Spans keep stored
// order, duplicates and orphans; a result never claims a trace is complete.
import type { RecordBatch, Vector } from "apache-arrow";
import type { Table } from "@spiraldb/sdk";
import type * as Wire from "./types.ts";

import { deadlineExceeded, invalidArgument, unavailable } from "./errors.ts";
import { andFilter, and, binary, column, eq, gte, lt, u64, utf8, type Expression } from "./expression.ts";
import { withDeadline, type BrowserQueries } from "./session.ts";
import { hex, jsonBytes, parseHexId, parseUint64 } from "./wire.ts";
import type { QueryOptions } from "./logs.ts";

const MAX_SPANS = 1000;
const DEFAULT_SPANS = 200;
const MAX_SEARCH_BYTES = 4 * 1024 * 1024;
const OVERHEAD = 4096;
const MAX_TEXT_BYTES = 1024;
export const TRACE_COLUMNS = [
  "trace_id",
  "span_id",
  "parent_span_id",
  "start_time_unix_nano",
  "end_time_unix_nano",
  "ingested_at_unix_nano",
  "name",
  "kind",
  "service_name",
  "status_code",
  "status_message",
  "flags",
  "span_proto",
  "resource_proto",
  "scope_proto",
  "resource_schema_url",
  "scope_schema_url",
];

export type TraceSelection =
  | { type: "trace"; traceId: Uint8Array }
  | { type: "window"; start: bigint; end: bigint; serviceName?: string };

export interface TraceScanOptions {
  columns: string[];
  filter: Expression;
  limit: bigint;
  batchRows: number;
}

/** A row limit given on the wire: absent means `fallback`; otherwise an integer in `1..=max`. */
export function rowLimit(value: number | null | undefined, fallback: number, max: number): number {
  const limit = value ?? fallback;
  if (!Number.isInteger(limit) || limit < 1 || limit > max) throw invalidArgument();
  return limit;
}

/** Nonempty text of at most 1 KiB of UTF-8, or absent. */
export function optionalText(value: string | null | undefined): string | undefined {
  if (value === null || value === undefined) return undefined;
  if (value === "" || new TextEncoder().encode(value).length > MAX_TEXT_BYTES)
    throw invalidArgument();
  return value;
}

/** A nonzero hex ID of `bytes` bytes. */
export function nonzeroId(value: string, bytes: number): Uint8Array {
  const id = parseHexId(value, bytes);
  if (id.every((byte) => byte === 0)) throw invalidArgument();
  return id;
}

export function traceScanOptions(
  selection: TraceSelection,
  maxSpans: number,
  sinkId: string,
): TraceScanOptions {
  let filter = eq(column("sink_id"), utf8(sinkId));
  if (selection.type === "trace") {
    filter = andFilter(filter, eq(column("trace_id"), binary(selection.traceId)));
  } else {
    const start = column("start_time_unix_nano");
    filter = andFilter(
      filter,
      and(
        gte(start, u64(selection.start)),
        lt(start, u64(selection.end)),
      ),
    );
    if (selection.serviceName !== undefined)
      filter = andFilter(filter, eq(column("service_name"), utf8(selection.serviceName)));
  }
  return { columns: TRACE_COLUMNS, filter, limit: BigInt(maxSpans) + 1n, batchRows: 64 };
}

function child(batch: RecordBatch, name: string): Vector {
  const vector = batch.getChild(name);
  if (!vector) throw unavailable();
  return vector;
}

const encoder = new TextEncoder();
const utf8Length = (value: string) => encoder.encode(value).length;

/** Spans of one batch, with the storage layer's conservative cost of each. */
function spanReader(batch: RecordBatch) {
  const v = Object.fromEntries(TRACE_COLUMNS.map((name) => [name, child(batch, name)]));
  const required = [
    "trace_id", "span_id", "parent_span_id", "start_time_unix_nano", "end_time_unix_nano",
    "ingested_at_unix_nano", "name", "kind", "flags", "span_proto", "resource_schema_url",
    "scope_schema_url",
  ].map((name) => v[name]);
  const optional = <T>(name: string, row: number): T | undefined =>
    v[name].isValid(row) ? (v[name].get(row) as T) : undefined;
  return {
    cost(row: number): number {
      if (
        required.some((vector) => !vector.isValid(row)) ||
        v.status_code.isValid(row) !== v.status_message.isValid(row)
      )
        throw unavailable();
      const strings =
        utf8Length(v.name.get(row)) +
        utf8Length(v.resource_schema_url.get(row)) +
        utf8Length(v.scope_schema_url.get(row)) +
        utf8Length(optional<string>("service_name", row) ?? "") +
        utf8Length(optional<string>("status_message", row) ?? "");
      const bytes = ["trace_id", "span_id", "parent_span_id", "span_proto"].reduce(
        (sum, name) => sum + (v[name].get(row) as Uint8Array).length,
        (optional<Uint8Array>("resource_proto", row)?.length ?? 0) +
          (optional<Uint8Array>("scope_proto", row)?.length ?? 0),
      );
      return 1024 + 6 * (strings + bytes);
    },
    row(row: number): Wire.SpanRow {
      const span: Wire.SpanRow = {
        traceId: hex(v.trace_id.get(row)),
        spanId: hex(v.span_id.get(row)),
        parentSpanId: hex(v.parent_span_id.get(row)),
        startTimeUnixNano: String(v.start_time_unix_nano.get(row)),
        endTimeUnixNano: String(v.end_time_unix_nano.get(row)),
        ingestedAtUnixNano: String(v.ingested_at_unix_nano.get(row)),
        name: v.name.get(row),
        kind: v.kind.get(row),
        flags: v.flags.get(row),
      };
      const service = optional<string>("service_name", row);
      if (service !== undefined) span.serviceName = service;
      const status = optional<number>("status_code", row);
      if (status !== undefined) span.statusCode = status;
      const message = optional<string>("status_message", row);
      if (message !== undefined) span.statusMessage = message;
      return span;
    },
  };
}

interface Spans {
  spans: Wire.SpanRow[];
  truncation?: Wire.SearchTracesResponse["truncation"];
}

async function readSpans(
  table: Table,
  options: TraceScanOptions,
  maxSpans: number,
  signal: AbortSignal,
  deadline: number,
): Promise<Spans> {
  const result: Spans = { spans: [] };
  let bytes = OVERHEAD;
  for await (const batch of (await table.scan({ ...options, signal })).batches(signal)) {
    const spans = spanReader(batch);
    for (let row = 0; row < batch.numRows; row++) {
      if (Date.now() >= deadline) throw deadlineExceeded();
      if (result.spans.length === maxSpans) return { ...result, truncation: "spans" };
      const cost = spans.cost(row);
      if (cost > Math.max(0, MAX_SEARCH_BYTES - bytes)) return { ...result, truncation: "response_bytes" };
      bytes += cost;
      result.spans.push(spans.row(row));
    }
  }
  if (Date.now() >= deadline) throw deadlineExceeded();
  return result;
}

async function searchSpans(
  queries: BrowserQueries,
  sinkId: string,
  selection: TraceSelection,
  maxSpans: number,
  options: QueryOptions,
): Promise<Wire.SearchTracesResponse> {
  return withDeadline(async (signal, deadline) => {
    const binding = await queries.binding(sinkId, "traces", signal);
    const { table } = await queries.resolve(sinkId, binding, signal);
    const result = await readSpans(
      table,
      traceScanOptions(selection, maxSpans, queries.rowSinkId(sinkId)),
      maxSpans,
      signal,
      deadline,
    );
    const response: Wire.SearchTracesResponse = {
      tableId: table.identity.resourceId,
      versionId: table.identity.versionId,
      order: "stored",
      spans: [],
    };
    if (result.truncation) response.truncation = result.truncation;
    let bytes = jsonBytes(response);
    for (const span of result.spans) {
      const cost = jsonBytes(span) + (response.spans.length > 0 ? 1 : 0);
      if (bytes + cost > MAX_SEARCH_BYTES - 256) {
        response.truncation = "response_bytes";
        break;
      }
      bytes += cost;
      response.spans.push(span);
    }
    if (jsonBytes(response) > MAX_SEARCH_BYTES) throw unavailable();
    return response;
  }, options.signal);
}

/** Every stored span of one trace at the trace Table's branch head now, in stored order. */
export async function lookupTrace(
  queries: BrowserQueries,
  sinkId: string,
  request: Wire.LookupTraceRequest,
  options: QueryOptions = {},
): Promise<Wire.SearchTracesResponse> {
  const traceId = nonzeroId(request.traceId, 16);
  const maxSpans = rowLimit(request.limit, DEFAULT_SPANS, MAX_SPANS);
  return searchSpans(queries, sinkId, { type: "trace", traceId }, maxSpans, options);
}

/**
 * Spans whose start time is in `[start, end)`, optionally of one exact service. This is not an
 * overlap query: a span that started before the window is not returned.
 */
export async function searchTraces(
  queries: BrowserQueries,
  sinkId: string,
  request: Wire.SearchTracesRequest,
  options: QueryOptions = {},
): Promise<Wire.SearchTracesResponse> {
  const start = parseUint64(request.startTimeUnixNano);
  const end = parseUint64(request.endTimeUnixNano);
  const serviceName = optionalText(request.serviceName);
  const maxSpans = rowLimit(request.limit, DEFAULT_SPANS, MAX_SPANS);
  if (start >= end) throw invalidArgument();
  return searchSpans(queries, sinkId, { type: "window", start, end, serviceName }, maxSpans, options);
}
