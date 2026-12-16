// Metric points, metric names and a metric's series, read from the sink's metric Table in the
// browser with the signed-in user's delegated authority. PromQL evaluation, metric
// definitions and time-bucketed values stay on the service.
import type { RecordBatch, Vector } from "apache-arrow";
import { aggregate, OTHER_COLUMN, type Emit, type Table } from "@spiraldb/sdk";
import type * as Wire from "./types.ts";

import {
  deadlineExceeded,
  invalidArgument,
  queryBudgetExceeded,
  unavailable,
} from "./errors.ts";
import { and, andFilter, binary, column, eq, gte, like, lt, u64, utf8, type Expression } from "./expression.ts";
import type { QueryOptions } from "./logs.ts";
import { attributeText, compareUtf8, decodeSeriesKey, SeriesKeyError } from "./series-key.ts";
import { withDeadline, type BrowserQueries } from "./session.ts";
import { optionalText, rowLimit } from "./traces.ts";
import { hex, jsonBytes, parseUint64 } from "./wire.ts";

const MAX_SEARCH_BYTES = 4 * 1024 * 1024;
const OVERHEAD = 4096;
const MAX_POINTS = 1000;
const DEFAULT_POINTS = 200;
const MAX_TEXT_BYTES = 1024;
const MAX_WINDOW_NANOS = 7n * 24n * 3600n * 1_000_000_000n;
const SERIES_PREFIX = new TextEncoder().encode("o11y/otel-series/v1\0");
const MAX_SERIES_KEY_BYTES = 64 * 1024;
/** Missing value flag of OTLP data points (`DataPointFlags.NO_RECORDED_VALUE_MASK`). */
const NO_RECORDED_VALUE = 1;

const MAX_DISCOVERY_BYTES = 1024 * 1024;
const MAX_DISCOVERED_NAMES = 200;
const DEFAULT_DISCOVERED_NAMES = 50;
const MAX_NAME_GROUPS = 10_000;

const MAX_SERIES_RESPONSE_BYTES = 8 * 1024 * 1024;
/** ScanDAL's largest group count; past it a series would fold into the other row. */
const MAX_SERIES_GROUPS = 100_000;
const MAX_TAG_FILTERS = 20;
const MAX_FILTER_VALUES = 100;
const MAX_LISTED_TAG_VALUES = 100;

const FAMILIES = ["gauge", "sum", "histogram", "exponential_histogram", "summary"] as const;

export const METRIC_COLUMNS = [
  "metric_name",
  "unit",
  "description",
  "family",
  "aggregation_temporality",
  "is_monotonic",
  "start_time_unix_nano",
  "time_unix_nano",
  "ingested_at_unix_nano",
  "flags",
  "value_int",
  "value_double",
  "count",
  "sum",
  "min",
  "max",
  "series_key",
  "descriptor_key",
  "point_proto",
  "metric_descriptor_proto",
  "resource_proto",
  "scope_proto",
  "resource_schema_url",
  "scope_schema_url",
  "service_name",
];

const encoder = new TextEncoder();
const utf8Length = (value: string) => encoder.encode(value).length;
const validText = (value: string) => value !== "" && utf8Length(value) <= MAX_TEXT_BYTES;

function child(batch: RecordBatch, name: string): Vector {
  const vector = batch.getChild(name);
  if (!vector) throw unavailable();
  return vector;
}
function checkDeadline(deadline: number) {
  if (Date.now() >= deadline) throw deadlineExceeded();
}
const sinkEq = (sinkId: string) => eq(column("sink_id"), utf8(sinkId));
const timeWindow = (start: bigint, end: bigint) =>
  and(gte(column("time_unix_nano"), u64(start)), lt(column("time_unix_nano"), u64(end)));

/** A `[start, end)` window of decimal nanoseconds, nonempty. */
function window(start: string, end: string, maxNanos?: bigint) {
  const startNanos = parseUint64(start);
  const endNanos = parseUint64(end);
  if (startNanos >= endNanos || (maxNanos !== undefined && endNanos - startNanos > maxNanos))
    throw invalidArgument();
  return { start: startNanos, end: endNanos };
}

// ---- Metric points ----

export type MetricSelection = { type: "name"; name: string } | { type: "series"; key: Uint8Array };

export interface MetricPointSearch {
  selection: MetricSelection;
  start: bigint;
  end: bigint;
  serviceName?: string;
  maxPoints: number;
}

/** A lowercase hex series key of a stored point. */
function seriesKey(value: string): Uint8Array {
  if (value.length > 128 * 1024 || value.length % 2 !== 0 || !/^[0-9a-f]*$/.test(value))
    throw invalidArgument();
  const key = Uint8Array.from({ length: value.length / 2 }, (_, i) =>
    Number.parseInt(value.slice(i * 2, i * 2 + 2), 16),
  );
  if (
    key.length > MAX_SERIES_KEY_BYTES ||
    key.length < SERIES_PREFIX.length ||
    SERIES_PREFIX.some((byte, i) => key[i] !== byte)
  )
    throw invalidArgument();
  return key;
}

export function metricPointSearch(request: Wire.SearchMetricPointsRequest): MetricPointSearch {
  const name = request.metricName ?? undefined;
  const key = request.seriesKey ?? undefined;
  let selection: MetricSelection;
  if (name !== undefined && key === undefined) {
    if (!validText(name)) throw invalidArgument();
    selection = { type: "name", name };
  } else if (name === undefined && key !== undefined) {
    selection = { type: "series", key: seriesKey(key) };
  } else throw invalidArgument();
  const maxPoints = rowLimit(request.limit, DEFAULT_POINTS, MAX_POINTS);
  const serviceName = optionalText(request.serviceName);
  const { start, end } = window(request.startTimeUnixNano, request.endTimeUnixNano);
  return { selection, start, end, serviceName, maxPoints };
}

export interface MetricPointScanOptions {
  columns: string[];
  filter: Expression;
  limit: bigint;
  batchRows: number;
}

export function metricPointScanOptions(
  search: MetricPointSearch,
  sinkId: string,
): MetricPointScanOptions {
  let filter = and(sinkEq(sinkId), timeWindow(search.start, search.end));
  const selection =
    search.selection.type === "name"
      ? eq(column("metric_name"), utf8(search.selection.name))
      : eq(column("series_key"), binary(search.selection.key));
  filter = andFilter(filter, selection);
  if (search.serviceName !== undefined)
    filter = andFilter(filter, eq(column("service_name"), utf8(search.serviceName)));
  return {
    columns: METRIC_COLUMNS,
    filter,
    limit: BigInt(search.maxPoints) + 1n,
    batchRows: 64,
  };
}

/** The decimal IEEE-754 bits of row `row` of a float64 column, payloads included. */
function float64Bits(vector: Vector, row: number): string {
  const data = vector.data[0];
  const values = data.values as Float64Array;
  return new BigUint64Array(values.buffer, values.byteOffset, values.length)[row].toString();
}

/** Points of one batch, checked for the invariants ingestion keeps, with their cost. */
function pointReader(batch: RecordBatch) {
  const v = Object.fromEntries(METRIC_COLUMNS.map((name) => [name, child(batch, name)]));
  const required = [
    "metric_name", "unit", "description", "family", "start_time_unix_nano", "time_unix_nano",
    "ingested_at_unix_nano", "flags", "series_key", "descriptor_key", "point_proto",
    "metric_descriptor_proto", "resource_schema_url", "scope_schema_url",
  ].map((name) => v[name]);
  const textColumns = [
    "metric_name", "unit", "description", "resource_schema_url", "scope_schema_url", "service_name",
  ];
  const binaryColumns = [
    "series_key", "descriptor_key", "point_proto", "metric_descriptor_proto", "resource_proto",
    "scope_proto",
  ];
  const valid = (name: string, row: number) => v[name].isValid(row);
  const optional = <T>(name: string, row: number): T | undefined =>
    valid(name, row) ? (v[name].get(row) as T) : undefined;
  return {
    cost(row: number): number {
      if (required.some((vector) => !vector.isValid(row))) throw unavailable();
      const family: number = v.family.get(row);
      const numeric = family === 0 || family === 1;
      const stale = (v.flags.get(row) & NO_RECORDED_VALUE) !== 0;
      const hasTemporality = family >= 1 && family <= 3;
      const temporality = optional<number>("aggregation_temporality", row);
      const start: bigint = v.start_time_unix_nano.get(row);
      const time: bigint = v.time_unix_nano.get(row);
      if (
        family < 0 ||
        family > 4 ||
        time === 0n ||
        (family !== 0 && start > time) ||
        (numeric && !stale && valid("value_int", row) === valid("value_double", row)) ||
        (!numeric && (valid("value_int", row) || valid("value_double", row))) ||
        valid("count", row) === numeric ||
        (hasTemporality && (temporality === undefined || temporality < 1 || temporality > 2)) ||
        (!hasTemporality && temporality !== undefined) ||
        valid("is_monotonic", row) !== (family === 1)
      )
        throw unavailable();
      let bytes = 1024;
      for (const name of textColumns)
        if (valid(name, row)) bytes += 6 * utf8Length(v[name].get(row));
      for (const name of binaryColumns)
        if (valid(name, row)) bytes += 6 * (v[name].get(row) as Uint8Array).length;
      return bytes;
    },
    row(row: number): Wire.MetricPoint {
      const point: Wire.MetricPoint = {
        metricName: v.metric_name.get(row),
        unit: v.unit.get(row),
        description: v.description.get(row),
        family: FAMILIES[v.family.get(row) as number],
        startTimeUnixNano: String(v.start_time_unix_nano.get(row)),
        timeUnixNano: String(v.time_unix_nano.get(row)),
        ingestedAtUnixNano: String(v.ingested_at_unix_nano.get(row)),
        flags: v.flags.get(row),
        seriesKey: hex(v.series_key.get(row)),
      };
      const temporality = optional<number>("aggregation_temporality", row);
      if (temporality !== undefined) point.aggregationTemporality = temporality;
      const monotonic = optional<boolean>("is_monotonic", row);
      if (monotonic !== undefined) point.isMonotonic = monotonic;
      const service = optional<string>("service_name", row);
      if (service !== undefined) point.serviceName = service;
      const valueInt = optional<bigint>("value_int", row);
      if (valueInt !== undefined) point.valueInt = String(valueInt);
      if (valid("value_double", row)) point.valueDoubleBits = float64Bits(v.value_double, row);
      const count = optional<bigint>("count", row);
      if (count !== undefined) point.count = String(count);
      if (valid("sum", row)) point.sumBits = float64Bits(v.sum, row);
      if (valid("min", row)) point.minBits = float64Bits(v.min, row);
      if (valid("max", row)) point.maxBits = float64Bits(v.max, row);
      return point;
    },
  };
}

/**
 * Stored points of one metric name or one exact series in `[start, end)` of point time, at the
 * metric Table's branch head now, in stored order. Filters apply before the point limit.
 */
export async function searchMetricPoints(
  queries: BrowserQueries,
  sinkId: string,
  request: Wire.SearchMetricPointsRequest,
  options: QueryOptions = {},
): Promise<Wire.SearchMetricPointsResponse> {
  const search = metricPointSearch(request);
  return withDeadline(async (signal, deadline) => {
    const binding = await queries.binding(sinkId, "metrics", signal);
    const { table } = await queries.resolve(sinkId, binding, signal);
    const points: Wire.MetricPoint[] = [];
    let truncation: Wire.SearchMetricPointsResponse["truncation"];
    let bytes = OVERHEAD;
    const opened = await table.scan({
      ...metricPointScanOptions(search, queries.rowSinkId(sinkId)),
      signal,
    });
    read: for await (const batch of opened.batches(signal)) {
      const reader = pointReader(batch);
      for (let row = 0; row < batch.numRows; row++) {
        checkDeadline(deadline);
        if (points.length === search.maxPoints) {
          truncation = "points";
          break read;
        }
        const cost = reader.cost(row);
        if (cost > Math.max(0, MAX_SEARCH_BYTES - bytes)) {
          truncation = "response_bytes";
          break read;
        }
        bytes += cost;
        points.push(reader.row(row));
      }
    }
    if (!truncation) checkDeadline(deadline);
    const response: Wire.SearchMetricPointsResponse = {
      tableId: table.identity.resourceId,
      versionId: table.identity.versionId,
      order: "stored",
      points: [],
    };
    if (truncation) response.truncation = truncation;
    let wireBytes = jsonBytes(response);
    for (const point of points) {
      const cost = jsonBytes(point) + (response.points.length > 0 ? 1 : 0);
      if (wireBytes + cost > MAX_SEARCH_BYTES - 256) {
        response.truncation = "response_bytes";
        break;
      }
      wireBytes += cost;
      response.points.push(point);
    }
    if (jsonBytes(response) > MAX_SEARCH_BYTES) throw unavailable();
    return response;
  }, options.signal);
}

// ---- Metric names ----

export interface NameDiscovery {
  start: bigint;
  end: bigint;
  serviceName?: string;
  namePrefix?: string;
  maxNames: number;
}

export function nameDiscovery(request: Wire.DiscoverMetricNamesRequest): NameDiscovery {
  const { start, end } = window(request.startTimeUnixNano, request.endTimeUnixNano, MAX_WINDOW_NANOS);
  return {
    start,
    end,
    serviceName: optionalText(request.serviceName),
    namePrefix: optionalText(request.namePrefix),
    maxNames: rowLimit(request.limit, DEFAULT_DISCOVERED_NAMES, MAX_DISCOVERED_NAMES),
  };
}

/** A `LIKE` pattern matching names that start with `prefix` literally. */
function prefixPattern(prefix: string): string {
  return `${prefix.replace(/[%_\\]/g, (c) => `\\${c}`)}%`;
}

export interface AggregateScanOptions {
  columns: string[];
  filter: Expression;
  emit: Emit;
}

export function nameScanOptions(discovery: NameDiscovery, sinkId: string): AggregateScanOptions {
  let filter = and(sinkEq(sinkId), timeWindow(discovery.start, discovery.end));
  if (discovery.serviceName !== undefined)
    filter = and(filter, eq(column("service_name"), utf8(discovery.serviceName)));
  if (discovery.namePrefix !== undefined)
    filter = and(filter, like(column("metric_name"), utf8(prefixPattern(discovery.namePrefix))));
  return {
    columns: ["metric_name"],
    filter,
    emit: aggregate(["metric_name"], [], MAX_NAME_GROUPS),
  };
}

async function aggregateBatches(
  table: Table,
  options: AggregateScanOptions,
  signal: AbortSignal,
): Promise<RecordBatch[]> {
  const batches: RecordBatch[] = [];
  for await (const batch of (await table.scan({ ...options, signal })).batches(signal))
    batches.push(batch);
  return batches;
}

/** Whether row `row` is the aggregate's folded row; a null marker is corrupt. */
function folded(other: Vector, row: number): boolean {
  if (!other.isValid(row)) throw unavailable();
  return other.get(row);
}

/**
 * The distinct metric names with a point in the window, sorted. Names past ScanDAL's group cap
 * fold away, and the result says it was truncated.
 */
export async function discoverMetricNames(
  queries: BrowserQueries,
  sinkId: string,
  request: Wire.DiscoverMetricNamesRequest,
  options: QueryOptions = {},
): Promise<Wire.DiscoverMetricNamesResponse> {
  const discovery = nameDiscovery(request);
  return withDeadline(async (signal, deadline) => {
    const binding = await queries.binding(sinkId, "metrics", signal);
    const { table } = await queries.resolve(sinkId, binding, signal);
    const names: string[] = [];
    let isFolded = false;
    for (const batch of await aggregateBatches(table, nameScanOptions(discovery, queries.rowSinkId(sinkId)), signal)) {
      const values = child(batch, "metric_name");
      const other = child(batch, OTHER_COLUMN);
      for (let row = 0; row < batch.numRows; row++) {
        if (folded(other, row)) {
          isFolded = true;
          continue;
        }
        const name = values.isValid(row) ? (values.get(row) as string) : undefined;
        if (name === undefined || !validText(name)) throw unavailable();
        names.push(name);
      }
    }
    checkDeadline(deadline);
    names.sort(compareUtf8);
    let truncation: Wire.DiscoverMetricNamesResponse["truncation"] = isFolded ? "names" : undefined;
    const kept: string[] = [];
    let bytes = OVERHEAD;
    for (const name of names) {
      if (kept.length === discovery.maxNames) {
        truncation = "names";
        break;
      }
      const cost = utf8Length(name) * 6 + 8;
      if (cost > Math.max(0, MAX_DISCOVERY_BYTES - bytes)) {
        truncation = "response_bytes";
        break;
      }
      bytes += cost;
      kept.push(name);
    }
    const response: Wire.DiscoverMetricNamesResponse = {
      tableId: table.identity.resourceId,
      versionId: table.identity.versionId,
      names: [],
    };
    if (truncation) response.truncation = truncation;
    let wireBytes = jsonBytes(response);
    for (const name of kept) {
      wireBytes += jsonBytes(name) + 1;
      if (wireBytes > MAX_DISCOVERY_BYTES - 256) {
        response.truncation = "response_bytes";
        break;
      }
      response.names.push(name);
    }
    return response;
  }, options.signal);
}

// ---- Metric series ----

type TagSource = "resource" | "point";
interface TagFilter {
  source: TagSource;
  key: string;
  values: string[];
  negate: boolean;
}

export interface SeriesSearch {
  metricName: string;
  start: bigint;
  end: bigint;
  serviceName?: string;
  filters: TagFilter[];
}

export function seriesSearch(request: Wire.SearchMetricSeriesRequest): SeriesSearch {
  const filters = request.filters.map((filter): TagFilter => {
    const source = filter.tag.source;
    if (source !== "resource" && source !== "point") throw invalidArgument();
    return {
      source: source as TagSource,
      key: filter.tag.key,
      values: filter.values,
      negate: filter.negate ?? false,
    };
  });
  const { start, end } = window(request.startTimeUnixNano, request.endTimeUnixNano, MAX_WINDOW_NANOS);
  const serviceName = request.serviceName ?? undefined;
  if (
    !validText(request.metricName) ||
    (serviceName !== undefined && !validText(serviceName)) ||
    filters.length > MAX_TAG_FILTERS ||
    filters.some(
      (f) =>
        !validText(f.key) ||
        f.values.length > MAX_FILTER_VALUES ||
        f.values.some((value) => utf8Length(value) > MAX_TEXT_BYTES),
    )
  )
    throw invalidArgument();
  return { metricName: request.metricName, start, end, serviceName, filters };
}

export function seriesScanOptions(search: SeriesSearch, sinkId: string): AggregateScanOptions {
  let filter = and(
    and(sinkEq(sinkId), eq(column("metric_name"), utf8(search.metricName))),
    timeWindow(search.start, search.end),
  );
  if (search.serviceName !== undefined)
    filter = and(filter, eq(column("service_name"), utf8(search.serviceName)));
  return {
    columns: ["series_key"],
    filter,
    emit: aggregate(["series_key"], [], MAX_SERIES_GROUPS),
  };
}

export interface SeriesInfo {
  definition: Wire.MetricNameDescriptor;
  /** `source\0key` to display text. */
  tags: Map<string, string>;
}

const tagId = (source: TagSource, key: string) => `${source}\0${key}`;

/** One stored series key of `metricName`; a key that does not decode is corrupt. */
export function seriesInfo(key: Uint8Array, metricName: string): SeriesInfo {
  let decoded;
  try {
    decoded = decodeSeriesKey(key);
  } catch (error) {
    if (error instanceof SeriesKeyError) throw unavailable();
    throw error;
  }
  if (decoded.metricName !== metricName) throw unavailable();
  const family = decoded.family;
  const definition: Wire.MetricNameDescriptor = {
    metricName: decoded.metricName,
    unit: decoded.unit,
    family: FAMILIES[family.family],
  };
  if (family.family === 1) {
    definition.aggregationTemporality = family.temporality;
    definition.isMonotonic = family.isMonotonic;
  } else if (family.family === 2 || family.family === 3) {
    definition.aggregationTemporality = family.temporality;
  }
  const tags = new Map<string, string>();
  for (const [source, attributes] of [
    ["resource", decoded.resourceAttributes],
    ["point", decoded.pointAttributes],
  ] as const)
    for (const kv of attributes) tags.set(tagId(source, kv.key), attributeText(kv.value));
  return { definition, tags };
}

const compareOptional = <T>(a: T | undefined, b: T | undefined, cmp: (a: T, b: T) => number) =>
  a === undefined ? (b === undefined ? 0 : -1) : b === undefined ? 1 : cmp(a, b);

function compareDefinitions(a: Wire.MetricNameDescriptor, b: Wire.MetricNameDescriptor): number {
  return (
    compareUtf8(a.unit, b.unit) ||
    FAMILIES.indexOf(a.family as never) - FAMILIES.indexOf(b.family as never) ||
    compareOptional(a.aggregationTemporality ?? undefined, b.aggregationTemporality ?? undefined, (x, y) => x - y) ||
    compareOptional(a.isMonotonic ?? undefined, b.isMonotonic ?? undefined, (x, y) => Number(x) - Number(y))
  );
}

/** Counts before and after tag filters, the matched descriptors and matched tag values. */
export function summarizeSeries(series: SeriesInfo[], filters: TagFilter[]) {
  const matched = series.filter((info) =>
    filters.every((filter) => {
      const value = info.tags.get(tagId(filter.source, filter.key));
      return (value !== undefined && filter.values.includes(value)) !== filter.negate;
    }),
  );
  const definitions: Wire.MetricNameDescriptor[] = [];
  const tags = new Map<string, Set<string>>();
  for (const info of matched) {
    if (!definitions.some((d) => compareDefinitions(d, info.definition) === 0))
      definitions.push(info.definition);
    for (const [tag, value] of info.tags) {
      let values = tags.get(tag);
      if (!values) tags.set(tag, (values = new Set()));
      values.add(value);
    }
  }
  definitions.sort(compareDefinitions);
  const tagValues: Wire.MetricTagValues[] = [...tags]
    .map(([id, values]) => {
      const [source, key] = [id.slice(0, id.indexOf("\0")), id.slice(id.indexOf("\0") + 1)];
      const sorted = [...values].sort(compareUtf8);
      return {
        tag: { source, key },
        values: sorted.slice(0, MAX_LISTED_TAG_VALUES),
        valuesTruncated: sorted.length > MAX_LISTED_TAG_VALUES,
      };
    })
    // Resource tags first, then by key.
    .sort(
      (a, b) =>
        Number(a.tag.source === "point") - Number(b.tag.source === "point") ||
        compareUtf8(a.tag.key, b.tag.key),
    );
  return { definitions, totalSeries: series.length, matchedSeries: matched.length, tags: tagValues };
}

/**
 * The series of one metric with a point in the window: their descriptors and tag values, with
 * counts before and after the tag filters. More series than one aggregate keeps fails the
 * request rather than answering for some of them.
 */
export async function searchMetricSeries(
  queries: BrowserQueries,
  sinkId: string,
  request: Wire.SearchMetricSeriesRequest,
  options: QueryOptions = {},
): Promise<Wire.SearchMetricSeriesResponse> {
  const search = seriesSearch(request);
  return withDeadline(async (signal, deadline) => {
    const binding = await queries.binding(sinkId, "metrics", signal);
    const { table } = await queries.resolve(sinkId, binding, signal);
    const series = new Map<string, SeriesInfo>();
    for (const batch of await aggregateBatches(table, seriesScanOptions(search, queries.rowSinkId(sinkId)), signal)) {
      const keys = child(batch, "series_key");
      const other = child(batch, OTHER_COLUMN);
      for (let row = 0; row < batch.numRows; row++) {
        if (folded(other, row)) throw queryBudgetExceeded();
        if (!keys.isValid(row)) throw unavailable();
        const key: Uint8Array = keys.get(row);
        series.set(hex(key), seriesInfo(key, search.metricName));
      }
    }
    checkDeadline(deadline);
    const response: Wire.SearchMetricSeriesResponse = {
      tableId: table.identity.resourceId,
      versionId: table.identity.versionId,
      ...summarizeSeries([...series.values()], search.filters),
    };
    if (jsonBytes(response) > MAX_SERIES_RESPONSE_BYTES) throw queryBudgetExceeded();
    return response;
  }, options.signal);
}
