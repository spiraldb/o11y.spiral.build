import {
  O11yDeadlineExceededError,
  O11yInvalidArgumentError,
  O11yQueryBudgetExceededError,
  O11yUnavailableError,
  O11yUnsupportedQueryError,
  type Objects,
} from "@o11y/api";
import {
  formatNumber,
  roundStep,
  type NumberUnit,
} from "@spiraldb/react/charts";
import { errorMessage } from "./errors.ts";

export type TagSource = "resource" | "point";
export type TimeAggregation = "avg" | "min" | "max" | "sum" | "count" | "rate" | "increase";
export type SpaceAggregation = "avg" | "min" | "max" | "sum";

export interface TagRef {
  source: TagSource;
  key: string;
}
export interface TagFilter extends TagRef {
  values: string[];
  negate: boolean;
}

export const RELATIVE_RANGES = [
  { key: "15m", label: "Past 15 minutes", short: "15m", ms: 15 * 60_000 },
  { key: "1h", label: "Past 1 hour", short: "1h", ms: 60 * 60_000 },
  { key: "4h", label: "Past 4 hours", short: "4h", ms: 4 * 60 * 60_000 },
  { key: "1d", label: "Past 1 day", short: "1d", ms: 24 * 60 * 60_000 },
  { key: "2d", label: "Past 2 days", short: "2d", ms: 2 * 24 * 60 * 60_000 },
  { key: "1w", label: "Past 1 week", short: "1w", ms: 7 * 24 * 60 * 60_000 },
] as const;
export type RelativeRange = (typeof RELATIVE_RANGES)[number]["key"];
export type TimeRangeSpec =
  | { kind: "relative"; key: RelativeRange }
  | { kind: "absolute"; startMs: number; endMs: number };

export const MAX_WINDOW_MS = 7 * 24 * 60 * 60_000;
/** The server's request limits; it refuses requests beyond them as invalid arguments. */
export const MAX_FILTERS = 20;
export const MAX_FILTER_VALUES = 100;
export const MAX_GROUP_BY = 10;

/** Fixed rollups offered beside Auto, in seconds. */
export const INTERVALS = [
  { seconds: 10, label: "10s" },
  { seconds: 30, label: "30s" },
  { seconds: 60, label: "1m" },
  { seconds: 300, label: "5m" },
  { seconds: 900, label: "15m" },
  { seconds: 3600, label: "1h" },
  { seconds: 14400, label: "4h" },
  { seconds: 86400, label: "1d" },
] as const;

/** Query letters, in the order rows show them; a row keeps its letter when another is removed. */
export const QUERY_IDS = ["a", "b", "c", "d", "e", "f"] as const;
export type QueryId = (typeof QUERY_IDS)[number];
export const MAX_QUERIES = QUERY_IDS.length;
export const FORMULA_IDS = ["f1", "f2", "f3", "f4"] as const;
export type FormulaId = (typeof FORMULA_IDS)[number];
export const MAX_FORMULAS = FORMULA_IDS.length;

/** One row of the explorer: a metric with its filters, grouping and aggregations. */
export interface MetricQuery {
  id: QueryId;
  metric: string;
  filters: TagFilter[];
  groupBy: TagRef[];
  timeAggregation?: TimeAggregation;
  spaceAggregation?: SpaceAggregation;
}

/** An expression over query letters, drawn as lines of its own. */
export interface Formula {
  id: FormulaId;
  expression: string;
}

/** Everything the explorer shows. Time range and interval are shared by every query. */
export interface ExplorerState {
  queries: MetricQuery[];
  formulas: Formula[];
  /** Query and formula ids that are computed but not drawn. */
  hidden: string[];
  intervalSeconds?: number;
  range: TimeRangeSpec;
}

export function emptyQuery(id: QueryId): MetricQuery {
  return { id, metric: "", filters: [], groupBy: [] };
}

export const DEFAULT_STATE: ExplorerState = {
  queries: [emptyQuery("a")],
  formulas: [],
  hidden: [],
  range: { kind: "relative", key: "1h" },
};

const TIME_AGGREGATIONS: readonly TimeAggregation[] = [
  "avg",
  "min",
  "max",
  "sum",
  "count",
  "rate",
  "increase",
];
const SPACE_AGGREGATIONS: readonly SpaceAggregation[] = ["avg", "min", "max", "sum"];

const SOURCE_CODES: Record<TagSource, string> = { resource: "r", point: "p" };

interface AnyTag {
  source: string;
  key: string;
}

export function tagId(tag: AnyTag): string {
  const code = tag.source === "resource" || tag.source === "point" ? SOURCE_CODES[tag.source] : encodeURIComponent(tag.source);
  return `${code}:${encodeURIComponent(tag.key)}`;
}
export function sameTag(a: AnyTag, b: AnyTag): boolean {
  return a.source === b.source && a.key === b.key;
}

export interface TagChoices {
  tag: TagRef;
  values: string[];
  valuesTruncated: boolean;
}

/** Tag keys a filter or group-by can name. A source this client does not know is left out. */
export function tagChoices(tags: readonly Objects.O11yMetricTagValues[]): TagChoices[] {
  const choices: TagChoices[] = [];
  for (const { tag, values, valuesTruncated } of tags) {
    const source = tag.source === "resource" ? "resource" : tag.source === "point" ? "point" : undefined;
    if (source) choices.push({ tag: { source, key: tag.key }, values, valuesTruncated });
  }
  return choices;
}

function parseTag(text: string): TagRef | undefined {
  const match = /^([rp]):(.+)$/.exec(text);
  if (!match) return undefined;
  try {
    const key = decodeURIComponent(match[2]);
    return key ? { source: match[1] === "r" ? "resource" : "point", key } : undefined;
  } catch {
    return undefined;
  }
}

/** `[!]r|p:key:value,value`, each part percent-encoded so `:` and `,` stay separators. */
export function encodeFilter(filter: TagFilter): string {
  return `${filter.negate ? "!" : ""}${tagId(filter)}:${filter.values
    .map(encodeURIComponent)
    .join(",")}`;
}
export function decodeFilter(text: string): TagFilter | undefined {
  const negate = text.startsWith("!");
  const body = negate ? text.slice(1) : text;
  const split = body.lastIndexOf(":");
  if (split < 0) return undefined;
  const tag = parseTag(body.slice(0, split));
  if (!tag) return undefined;
  try {
    const values = body
      .slice(split + 1)
      .split(",")
      .filter((value) => value !== "")
      .map(decodeURIComponent);
    return values.length ? { ...tag, values, negate } : undefined;
  } catch {
    return undefined;
  }
}

function parseQuery(params: URLSearchParams, id: QueryId, prefix: string): MetricQuery {
  const time = params.get(`${prefix}time`);
  const space = params.get(`${prefix}space`);
  const groupBy: TagRef[] = [];
  for (const text of params.getAll(`${prefix}by`)) {
    const tag = parseTag(text);
    if (tag && !groupBy.some((item) => sameTag(item, tag)) && groupBy.length < MAX_GROUP_BY)
      groupBy.push(tag);
  }
  return {
    id,
    metric: params.get(`${prefix}metric`) ?? "",
    filters: params
      .getAll(`${prefix}filter`)
      .map(decodeFilter)
      .filter((filter): filter is TagFilter => filter !== undefined)
      .slice(0, MAX_FILTERS)
      .map((filter) => ({ ...filter, values: filter.values.slice(0, MAX_FILTER_VALUES) })),
    groupBy,
    timeAggregation: TIME_AGGREGATIONS.find((item) => item === time),
    spaceAggregation: SPACE_AGGREGATIONS.find((item) => item === space),
  };
}

/** Query `a` is unprefixed, so single-query links read as before; later queries are `b.metric`… */
function queryPrefix(id: QueryId) {
  return id === "a" ? "" : `${id}.`;
}

/** Reads the explorer's search params, dropping anything malformed rather than failing. */
export function parseExplorerParams(params: URLSearchParams): ExplorerState {
  const interval = Number(params.get("interval"));
  const relative = RELATIVE_RANGES.find((item) => item.key === params.get("range"));
  const startMs = Number(params.get("from"));
  const endMs = Number(params.get("to"));
  const absolute =
    params.has("from") &&
    params.has("to") &&
    Number.isSafeInteger(startMs) &&
    Number.isSafeInteger(endMs) &&
    startMs >= 0 &&
    startMs < endMs &&
    endMs - startMs <= MAX_WINDOW_MS;
  const later = QUERY_IDS.filter((id) => id !== "a" && params.has(`${id}.metric`));
  const ids: QueryId[] = params.has("metric") || later.length === 0 ? ["a", ...later] : later;
  const formulas = FORMULA_IDS.filter((id) => params.has(id)).map((id) => ({
    id,
    expression: params.get(id) ?? "",
  }));
  const known = new Set<string>([...ids, ...formulas.map((formula) => formula.id)]);
  return {
    queries: ids.map((id) => parseQuery(params, id, queryPrefix(id))),
    formulas,
    hidden: [...new Set((params.get("hide") ?? "").split(","))].filter((id) => known.has(id)),
    intervalSeconds: INTERVALS.some((item) => item.seconds === interval) ? interval : undefined,
    range: absolute
      ? { kind: "absolute", startMs, endMs }
      : { kind: "relative", key: relative?.key ?? "1h" },
  };
}

/**
 * A search string's readable form: separators that are legal in a query string stay literal so a
 * shared link reads like the query; `+`, `&`, `=` and `#` stay escaped.
 */
function readableSearch(params: URLSearchParams): string {
  const readable = (text: string) =>
    encodeURIComponent(text)
      .replace(/%3A/g, ":")
      .replace(/%2C/g, ",")
      .replace(/%21/g, "!")
      .replace(/%2F/g, "/");
  return [...params].map(([name, value]) => `${name}=${readable(value)}`).join("&");
}

export function explorerSearch(state: ExplorerState): string {
  return readableSearch(explorerParams(state));
}

function appendQuery(params: URLSearchParams, query: MetricQuery, prefix: string) {
  params.append(`${prefix}metric`, query.metric);
  for (const filter of query.filters) params.append(`${prefix}filter`, encodeFilter(filter));
  for (const tag of query.groupBy) params.append(`${prefix}by`, tagId(tag));
  if (query.spaceAggregation) params.set(`${prefix}space`, query.spaceAggregation);
  if (query.timeAggregation) params.set(`${prefix}time`, query.timeAggregation);
}

/** One query's own parameters, as the key of its requests. */
export function querySearch(query: MetricQuery): string {
  const params = new URLSearchParams();
  appendQuery(params, query, "");
  return readableSearch(params);
}

export function explorerParams(state: ExplorerState): URLSearchParams {
  const params = new URLSearchParams();
  const isBlank =
    state.queries.length === 1 &&
    state.queries[0].id === "a" &&
    state.queries[0].metric === "" &&
    state.formulas.length === 0;
  if (!isBlank)
    for (const query of state.queries) appendQuery(params, query, queryPrefix(query.id));
  for (const formula of state.formulas) params.set(formula.id, formula.expression);
  if (state.hidden.length) params.set("hide", state.hidden.join(","));
  if (state.intervalSeconds) params.set("interval", String(state.intervalSeconds));
  if (state.range.kind === "relative") {
    if (state.range.key !== "1h") params.set("range", state.range.key);
  } else {
    params.set("from", String(state.range.startMs));
    params.set("to", String(state.range.endMs));
  }
  return params;
}

/** The first unused query letter, or `undefined` when every letter is taken. */
export function nextQueryId(queries: readonly MetricQuery[]): QueryId | undefined {
  return QUERY_IDS.find((id) => !queries.some((query) => query.id === id));
}
export function nextFormulaId(formulas: readonly Formula[]): FormulaId | undefined {
  return FORMULA_IDS.find((id) => !formulas.some((formula) => formula.id === id));
}

export interface NanoWindow {
  startTimeUnixNano: string;
  endTimeUnixNano: string;
}

/** A relative range ends at `anchorMs`; an absolute one ignores it. */
export function resolveWindow(
  range: TimeRangeSpec,
  anchorMs: number,
): { startMs: number; endMs: number } {
  const [startMs, endMs] =
    range.kind === "absolute"
      ? [range.startMs, range.endMs]
      : [anchorMs - RELATIVE_RANGES.find((item) => item.key === range.key)!.ms, anchorMs];
  if (
    !Number.isSafeInteger(startMs) ||
    !Number.isSafeInteger(endMs) ||
    startMs < 0 ||
    startMs >= endMs
  )
    throw new Error("Choose a time range whose start is before its end.");
  if (endMs - startMs > MAX_WINDOW_MS) throw new Error("Choose a time range of at most seven days.");
  return { startMs, endMs };
}

export function timeWindow(range: TimeRangeSpec, anchorMs: number): NanoWindow {
  return nanoWindow(resolveWindow(range, anchorMs));
}

export function nanoWindow(window: { startMs: number; endMs: number }): NanoWindow {
  return {
    startTimeUnixNano: (BigInt(window.startMs) * 1_000_000n).toString(),
    endTimeUnixNano: (BigInt(window.endMs) * 1_000_000n).toString(),
  };
}

/** The server's automatic intervals, smallest first, in seconds (`buckets.rs`). */
const AUTO_INTERVALS = [
  60, 120, 300, 600, 900, 1800, 3600, 7200, 14400, 21600, 43200, 86400,
] as const;
const AUTO_MAX_BUCKETS = 300;
/** The most buckets the server accepts for a requested interval. */
export const MAX_BUCKETS = 1000;

/** Buckets of `intervalSeconds` from the window's start, aligned down to the interval, to its end. */
export function bucketCount(
  window: { startMs: number; endMs: number },
  intervalSeconds: number,
): number {
  const interval = intervalSeconds * 1000;
  const start = window.startMs - (window.startMs % interval);
  return Math.ceil((window.endMs - start) / interval);
}

/**
 * The interval the server would choose: the smallest round interval giving at most 300 buckets.
 * Every query sends it explicitly, so all of them share bucket edges.
 */
export function autoInterval(window: { startMs: number; endMs: number }): number {
  return (
    AUTO_INTERVALS.find((seconds) => bucketCount(window, seconds) <= AUTO_MAX_BUCKETS) ??
    AUTO_INTERVALS[AUTO_INTERVALS.length - 1]
  );
}

function requestFilters(filters: readonly TagFilter[]): Objects.O11yMetricTagFilter[] {
  return filters.map((filter) => ({
    tag: { source: filter.source, key: filter.key },
    values: [...filter.values],
    ...(filter.negate ? { negate: true } : {}),
  }));
}

export function seriesRequest(
  query: Pick<MetricQuery, "metric" | "filters">,
  window: NanoWindow,
): Objects.O11ySearchMetricSeriesRequest {
  if (!query.metric) throw new Error("Choose a metric to graph.");
  return { metricName: query.metric, ...window, filters: requestFilters(query.filters) };
}

export function timeseriesRequest(
  query: MetricQuery,
  window: NanoWindow,
  intervalSeconds: number,
): Objects.O11yQueryMetricTimeseriesRequest {
  if (!query.metric) throw new Error("Choose a metric to graph.");
  return {
    metricName: query.metric,
    ...window,
    filters: requestFilters(query.filters),
    groupBy: query.groupBy.map(({ source, key }) => ({ source, key })),
    intervalNanos: (BigInt(intervalSeconds) * 1_000_000_000n).toString(),
    ...(query.timeAggregation ? { timeAggregation: query.timeAggregation } : {}),
    ...(query.spaceAggregation ? { spaceAggregation: query.spaceAggregation } : {}),
  };
}

/** The parts of a metric definition that decide which time aggregations apply. */
export interface MetricShape {
  family: string;
  isMonotonic?: boolean | null;
  /** OTLP aggregation temporality: 0 unspecified, 1 delta, 2 cumulative. */
  aggregationTemporality?: number | null;
}

function isDistribution(family: string | undefined): boolean {
  return family === "histogram" || family === "exponential_histogram" || family === "summary";
}

/** Whether the shape's points accumulate, so rate and increase have a meaning. */
function isCounter(shape: MetricShape): boolean {
  if (shape.aggregationTemporality === 0) return false;
  return isDistribution(shape.family) || (shape.family === "sum" && shape.isMonotonic === true);
}

/**
 * Time aggregations the server accepts for a metric shape. Rate and increase need a monotonic
 * sum or a distribution with a known temporality; distributions have no min or max, because
 * their points' extremes are not aggregated. An unknown shape offers every aggregation.
 */
export function timeAggregationsFor(shape: MetricShape | undefined): TimeAggregation[] {
  if (!shape) return [...TIME_AGGREGATIONS];
  // A distribution's count is its observation count, the same as its increase.
  if (isDistribution(shape.family)) return isCounter(shape) ? ["rate", "increase", "avg", "sum"] : [];
  const values: TimeAggregation[] = ["avg", "min", "max", "sum", "count"];
  return isCounter(shape) ? ["rate", "increase", ...values] : values;
}

export const TIME_AGGREGATION_LABELS: Record<TimeAggregation, string> = {
  rate: "as rate",
  increase: "as count",
  avg: "avg",
  min: "min",
  max: "max",
  sum: "sum",
  count: "count of points",
};

/**
 * How the selector names an aggregation. A distribution's rate and increase count its
 * observations, and its avg is the mean observation.
 */
export function timeAggregationLabel(aggregation: TimeAggregation, family: string | undefined) {
  if (isDistribution(family)) {
    if (aggregation === "rate") return "observations per second";
    if (aggregation === "increase") return "observation count";
    if (aggregation === "avg") return "mean observation";
    if (aggregation === "sum") return "observation sum";
  }
  return TIME_AGGREGATION_LABELS[aggregation];
}

/** The server's default time aggregation for a shape: rate for counters, avg otherwise. */
export function familyDefault(shape: MetricShape | undefined): TimeAggregation {
  return shape && isCounter(shape) ? "rate" : "avg";
}

/** The server's default space aggregation for a shape: avg for gauges, sum otherwise. */
export function spaceDefault(shape: MetricShape | undefined): SpaceAggregation | undefined {
  if (!shape) return undefined;
  return shape.family === "gauge" ? "avg" : "sum";
}

/** How a chart writes one value of a metric, after its time aggregation. */
export interface ValueFormat {
  /** The unit as a reader sees it, such as `ms`, `MiB/s` or `requests/s`; empty when unitless. */
  label: string;
  format: (value: number, step?: number) => string;
  /** A round tick step at least `raw`, in the metric's own unit. */
  tickStep: (raw: number) => number;
}

interface BaseUnit {
  unit: NumberUnit;
  /** How many `unit`s one of the metric's units holds. */
  scale: number;
  /** Text after the number, for units the chart helpers don't know. */
  suffix: string;
  label: string;
}

const DURATIONS: Record<string, [NumberUnit, number]> = {
  ns: ["nanoseconds", 1],
  us: ["microseconds", 1],
  ms: ["milliseconds", 1],
  s: ["seconds", 1],
  min: ["seconds", 60],
  h: ["seconds", 3600],
  d: ["seconds", 86400],
};
const BINARY_BYTES: Record<string, number> = {
  By: 1,
  KiBy: 1024,
  MiBy: 1024 ** 2,
  GiBy: 1024 ** 3,
  TiBy: 1024 ** 4,
};
const DECIMAL_BYTES: Record<string, number> = {
  kBy: 1,
  KBy: 1,
  MBy: 1e3,
  GBy: 1e6,
  TBy: 1e9,
};

function baseUnit(unit: string): BaseUnit {
  const duration = DURATIONS[unit];
  if (duration) return { unit: duration[0], scale: duration[1], suffix: "", label: unit };
  if (unit in BINARY_BYTES)
    return { unit: "bytes", scale: BINARY_BYTES[unit], suffix: "", label: unit.replace(/By$/, "B") };
  if (unit in DECIMAL_BYTES)
    return {
      unit: "kilobytes",
      scale: DECIMAL_BYTES[unit],
      suffix: "",
      label: unit.replace(/By$/, "B"),
    };
  if (unit === "%") return { unit: "number", scale: 1, suffix: "%", label: "%" };
  if (unit === "" || unit === "1") return { unit: "number", scale: 1, suffix: "", label: "" };
  // UCUM annotations such as {request} name what is counted.
  const annotation = /^\{([^{}]*)\}$/.exec(unit);
  if (annotation) {
    const noun = annotation[1];
    return { unit: "number", scale: 1, suffix: noun ? ` ${noun}` : "", label: noun };
  }
  return { unit: "number", scale: 1, suffix: ` ${unit}`, label: unit };
}

/**
 * The format of values after `aggregation`. Rates are per second. A histogram's rate, increase
 * and count count observations, and a count counts points, so neither keeps the metric's unit.
 */
export function valueFormat(
  unit: string,
  family: string,
  aggregation: string,
): ValueFormat {
  const countsObservations =
    aggregation === "count" ||
    (isDistribution(family) &&
      (aggregation === "rate" || aggregation === "increase"));
  const trimmed = unit.trim();
  const perSecondUnit = /^(.*)\/s$/.exec(trimmed);
  const base = countsObservations
    ? baseUnit("1")
    : baseUnit(perSecondUnit ? perSecondUnit[1] : trimmed);
  const rate =
    (!countsObservations && perSecondUnit ? "/s" : "") + (aggregation === "rate" ? "/s" : "");
  const label = `${base.label}${rate}`;
  return {
    label: label === "/s" ? "per second" : label,
    format: (value, step) =>
      `${formatNumber(value * base.scale, base.unit, step === undefined ? undefined : step * base.scale)}${base.suffix}${rate}`,
    tickStep: (raw) => roundStep(raw * base.scale, base.unit) / base.scale,
  };
}

export interface ChartLine {
  id: string;
  name: string;
  group: Objects.O11yMetricTag[];
  seriesCount: number;
  /** One entry per bucket, null where the bucket has no value. */
  values: (number | null)[];
  avg: number | null;
  min: number | null;
  max: number | null;
  last: number | null;
}

export const MAX_LINES = 50;

export function groupLabel(group: readonly Objects.O11yMetricTag[], metric: string): string {
  return group.length
    ? group.map((tag) => `${tag.key}:${tag.value === "" ? "N/A" : tag.value}`).join(", ")
    : metric;
}

/** Average, extremes and last value of a line's buckets, ignoring gaps. */
export function lineStats(
  values: readonly (number | null)[],
): Pick<ChartLine, "avg" | "min" | "max" | "last"> {
  let sum = 0,
    count = 0,
    min: number | null = null,
    max: number | null = null,
    last: number | null = null;
  for (const value of values) {
    if (value === null) continue;
    sum += value;
    count++;
    min = min === null ? value : Math.min(min, value);
    max = max === null ? value : Math.max(max, value);
    last = value;
  }
  return { avg: count ? sum / count : null, min, max, last };
}

/** The key of a group's tag values, equal for lines of the same group in any query. */
export function groupKey(group: readonly Objects.O11yMetricTag[]): string {
  return group
    .map((tag) => `${tagId(tag)}=${encodeURIComponent(tag.value)}`)
    .sort()
    .join("&");
}

/** Every line of a response, highest average first. Ids start with `prefix`. */
export function responseLines(
  response: Objects.O11yQueryMetricTimeseriesResponse,
  metric: string,
  prefix = "line",
): ChartLine[] {
  const lines = response.series.map((series): ChartLine => {
    const values: (number | null)[] = Array.from({ length: response.bucketCount }, () => null);
    for (const point of series.points)
      if (point.bucket < response.bucketCount && Number.isFinite(point.value))
        values[point.bucket] = point.value;
    return {
      id: `${prefix}:${groupKey(series.group)}`,
      name: groupLabel(series.group, metric),
      group: series.group,
      seriesCount: series.seriesCount,
      values,
      ...lineStats(values),
    };
  });
  return lines.sort((a, b) => (b.avg ?? -Infinity) - (a.avg ?? -Infinity));
}

/** Lines sorted by average, highest first, keeping at most `cap`. */
export function chartLines(
  response: Objects.O11yQueryMetricTimeseriesResponse,
  metric: string,
  cap = MAX_LINES,
): { lines: ChartLine[]; total: number } {
  const lines = responseLines(response, metric);
  return { lines: lines.slice(0, cap), total: lines.length };
}

/**
 * The absolute range a drag across the chart selects, from the bucket under its start to the end
 * of the bucket under its end. Ratios run 0 to 1 across the plot; `undefined` when the selection
 * is the whole chart.
 */
export function brushRange(
  plot: { startMs: number; intervalMs: number; bucketCount: number },
  fromRatio: number,
  toRatio: number,
): { kind: "absolute"; startMs: number; endMs: number } | undefined {
  if (plot.bucketCount < 2) return undefined;
  const last = plot.bucketCount - 1;
  const index = (ratio: number) => Math.max(0, Math.min(1, ratio)) * last;
  const first = Math.floor(index(Math.min(fromRatio, toRatio)));
  const end = Math.min(Math.floor(index(Math.max(fromRatio, toRatio))) + 1, plot.bucketCount);
  if (first === 0 && end === plot.bucketCount) return undefined;
  return {
    kind: "absolute",
    startMs: plot.startMs + first * plot.intervalMs,
    endMs: plot.startMs + end * plot.intervalMs,
  };
}

/** Round, evenly spaced y ticks covering the values, in the metric's own unit. */
export function valueTicks(
  min: number,
  max: number,
  tickStep: (raw: number) => number,
  count = 4,
): { ticks: number[]; domain: [number, number]; step: number } {
  if (!Number.isFinite(min) || !Number.isFinite(max)) return { ticks: [0, 1], domain: [0, 1], step: 1 };
  // Like Datadog's default, the axis includes zero so heights compare across lines.
  min = Math.min(min, 0);
  max = Math.max(max, 0);
  if (min === max) {
    const pad = Math.abs(min) * 0.1 || 1;
    min -= pad;
    max += pad;
  }
  const step = tickStep((max - min) / count);
  const low = Math.floor(min / step) * step;
  const high = Math.ceil(max / step) * step;
  const ticks: number[] = [];
  for (let tick = low, index = 0; tick <= high + step / 2 && index < 50; index++, tick = low + index * step)
    ticks.push(tick);
  return { ticks, domain: [low, high], step };
}

/** Clock steps for the time axis, in seconds. */
const TIME_STEPS = [
  1, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 10800, 21600, 43200, 86400,
  172800,
];

/** Ticks on round UTC times within [startMs, endMs]. */
export function timeTicks(startMs: number, endMs: number, count = 6): number[] {
  const span = (endMs - startMs) / 1000;
  if (!(span > 0)) return [startMs];
  const step = (TIME_STEPS.find((item) => item >= span / count) ?? 172800) * 1000;
  const ticks: number[] = [];
  for (let tick = Math.ceil(startMs / step) * step; tick <= endMs; tick += step) ticks.push(tick);
  return ticks;
}

export function timeLabel(ms: number, spanMs: number): string {
  const iso = new Date(ms).toISOString();
  const clock = spanMs < 60_000 * 5 ? iso.slice(11, 19) : iso.slice(11, 16);
  return spanMs > 24 * 60 * 60_000 ? `${iso.slice(5, 10)} ${clock}` : clock;
}

export interface ErrorGuidance {
  title: string;
  guidance: string;
}

export function explorerError(error: unknown): ErrorGuidance {
  if (error instanceof O11yQueryBudgetExceededError)
    return {
      title: "Too many series or buckets to graph",
      guidance:
        "Add a tag filter, group by fewer tags, choose a larger interval or a shorter time range. No partial result was returned.",
    };
  if (error instanceof O11yUnsupportedQueryError)
    return {
      title: "This aggregation does not apply to this metric",
      guidance:
        "Rate and increase apply to monotonic counters and histograms; histograms and summaries have no min or max. If the metric has several definitions in this window, such as two units, filter to one of them.",
    };
  if (error instanceof O11yInvalidArgumentError)
    return {
      title: "The query was not accepted",
      guidance:
        `Check the metric name, the time range (at most seven days) and the interval. A query takes at most ${MAX_FILTERS} filters of ${MAX_FILTER_VALUES} values each and ${MAX_GROUP_BY} group-by tags.`,
    };
  if (error instanceof O11yDeadlineExceededError)
    return {
      title: "The query took too long",
      guidance: "Shorten the time range, add a filter or choose a larger interval.",
    };
  if (error instanceof O11yUnavailableError)
    return { title: "Metrics are unavailable", guidance: "Try again shortly." };
  return { title: "Could not graph the metric", guidance: errorMessage(error) };
}
