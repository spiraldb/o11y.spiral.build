import type { Objects } from "@o11y/api";
import type { LogFilters } from "./logs.tsx";
import { validateResourceFilters } from "./log-resource-filters.ts";
import { parseAttributes } from "./log-attributes.ts";
import { MAX_LOG_SEARCH_ROWS } from "./log-search-limits.ts";
import { correlationIds, type LogTimeWindow } from "./log-correlation.ts";

export const MAX_LOG_VIEW_BYTES = 128 * 1024;
export const MAX_LEGACY_LOG_VIEW_BYTES = 16 * 1024;
type ViewTime =
  | { kind: "relative"; minutes: 15 | 60 | 360 | 1440 }
  | ({ kind: "fixed" } & LogTimeWindow);
export interface LogView {
  /** Version 4 adds HTTP filters; earlier views retain their original schema. */
  schemaVersion: 1 | 2 | 3 | 4;
  sinkId: string;
  filters: {
    serviceName?: string;
    httpMethod?: string;
    httpStatusCode?: string;
    traceId?: string;
    spanId?: string;
    minimumSeverity: number;
    bodyContains?: string;
    limit: number;
    resourceFilters?: Objects.O11yLogResourceFilter[];
    attributeFilters?: Objects.O11yLogAttributeFilter[];
    attributeColumns?: Objects.O11yLogAttributeRef[];
  };
  time: ViewTime;
}
const severities = [0, 1, 5, 9, 13, 17, 21];
const presets = [15, 60, 360, 1440];
function invalid(): never {
  throw new Error(
    "This file is not a supported log view. Check its version, fields and filter values.",
  );
}
function object(value: unknown, allowed: string[]): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) invalid();
  const record = value as Record<string, unknown>;
  if (Object.keys(record).some((key) => !allowed.includes(key))) invalid();
  return record;
}
function text(value: unknown, allowEmpty = false): string | undefined {
  if (value === undefined) return;
  if (
    typeof value !== "string" ||
    (!allowEmpty && value === "") ||
    new TextEncoder().encode(value).length > 1024
  )
    invalid();
  return value;
}
function nano(value: unknown): string {
  if (
    typeof value !== "string" ||
    !/^(0|[1-9][0-9]{0,19})$/.test(value) ||
    BigInt(value) > (1n << 64n) - 1n
  )
    invalid();
  return value;
}
function validate(value: unknown, selectedSinkId: string): LogView {
  const view = object(value, ["schemaVersion", "sinkId", "filters", "time"]);
  if (
    (view.schemaVersion !== 1 && view.schemaVersion !== 2 && view.schemaVersion !== 3 && view.schemaVersion !== 4) ||
    typeof view.sinkId !== "string" ||
    !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(
      view.sinkId,
    ) ||
    /^0{8}-0{4}-0{4}-0{4}-0{12}$/.test(view.sinkId)
  )
    invalid();
  if (view.sinkId !== selectedSinkId)
    throw new Error(
      "This view belongs to a different sink. Select that sink before importing it.",
    );
  const filters = object(view.filters, [
    "serviceName",
    "traceId",
    "spanId",
    "minimumSeverity",
    "bodyContains",
    "limit",
    ...(view.schemaVersion !== 1 ? ["resourceFilters"] : []),
    ...(Number(view.schemaVersion) >= 3 ? ["attributeFilters", "attributeColumns"] : []),
    ...(view.schemaVersion === 4 ? ["httpMethod", "httpStatusCode"] : []),
  ]);
  let attributes: ReturnType<typeof parseAttributes>;
  try {
    attributes = parseAttributes(filters.attributeColumns, filters.attributeFilters);
  } catch {
    invalid();
  }
  const { attributeColumns, attributeFilters } = attributes;
  let resourceFilters: Objects.O11yLogResourceFilter[] = [];
  if (filters.resourceFilters !== undefined) {
    if (
      !Array.isArray(filters.resourceFilters) ||
      filters.resourceFilters.length > 16
    )
      invalid();
    resourceFilters = filters.resourceFilters.map((value) => {
      const filter = object(value, ["columnName", "value"]);
      if (
        typeof filter.columnName !== "string" ||
        typeof filter.value !== "string"
      )
        invalid();
      return { columnName: filter.columnName, value: filter.value };
    });
    validateResourceFilters(resourceFilters);
  }
  const httpMethod = text(filters.httpMethod, true);
  const httpStatusCode = text(filters.httpStatusCode);
  if (httpStatusCode && (!/^-?(0|[1-9][0-9]*)$/.test(httpStatusCode) || BigInt(httpStatusCode) < -(1n << 63n) || BigInt(httpStatusCode) >= (1n << 63n))) invalid();
  const serviceName = text(filters.serviceName, true),
    bodyContains = text(filters.bodyContains);
  const rawTrace = text(filters.traceId),
    rawSpan = text(filters.spanId);
  const ids = correlationIds(rawTrace ?? "", rawSpan ?? "");
  // File values are exact IDs, not editable strings with surrounding whitespace.
  if (
    (rawTrace && rawTrace !== ids.traceId) ||
    (rawSpan && rawSpan !== ids.spanId)
  )
    invalid();
  if (
    typeof filters.minimumSeverity !== "number" ||
    !severities.includes(filters.minimumSeverity) ||
    typeof filters.limit !== "number" ||
    !Number.isInteger(filters.limit) ||
    filters.limit < 1 ||
    filters.limit > MAX_LOG_SEARCH_ROWS
  )
    invalid();
  const time = object(view.time, [
    "kind",
    "minutes",
    "startTimeUnixNano",
    "endTimeUnixNano",
  ]);
  let checkedTime: ViewTime;
  if (time.kind === "relative") {
    if (
      Object.keys(time).some((key) => !["kind", "minutes"].includes(key)) ||
      typeof time.minutes !== "number" ||
      !presets.includes(time.minutes)
    )
      invalid();
    checkedTime = {
      kind: "relative",
      minutes: time.minutes as 15 | 60 | 360 | 1440,
    };
  } else if (time.kind === "fixed") {
    if (
      Object.keys(time).some(
        (key) =>
          !["kind", "startTimeUnixNano", "endTimeUnixNano"].includes(key),
      )
    )
      invalid();
    const startTimeUnixNano = nano(time.startTimeUnixNano),
      endTimeUnixNano = nano(time.endTimeUnixNano);
    if (BigInt(startTimeUnixNano) >= BigInt(endTimeUnixNano)) invalid();
    checkedTime = { kind: "fixed", startTimeUnixNano, endTimeUnixNano };
  } else invalid();
  return {
    schemaVersion: view.schemaVersion,
    sinkId: view.sinkId,
    filters: {
      ...(serviceName !== undefined ? { serviceName } : {}),
      ...(httpMethod !== undefined ? { httpMethod } : {}),
      ...(httpStatusCode ? { httpStatusCode } : {}),
      ...(ids.traceId ? { traceId: ids.traceId } : {}),
      ...(ids.spanId ? { spanId: ids.spanId } : {}),
      minimumSeverity: filters.minimumSeverity,
      ...(bodyContains !== undefined ? { bodyContains } : {}),
      limit: filters.limit,
      ...(resourceFilters.length ? { resourceFilters } : {}),
      ...(attributeFilters.length ? { attributeFilters } : {}),
      ...(attributeColumns.length ? { attributeColumns } : {}),
    },
    time: checkedTime,
  };
}
export function importLogView(json: string, selectedSinkId: string): LogView {
  if (new TextEncoder().encode(json).length > MAX_LOG_VIEW_BYTES)
    throw new Error("Log view files must be 128 KiB or smaller.");
  let value: unknown;
  try {
    value = JSON.parse(json);
  } catch {
    invalid();
  }
  const view = validate(value, selectedSinkId);
  if (
    view.schemaVersion === 1 &&
    new TextEncoder().encode(json).length > MAX_LEGACY_LOG_VIEW_BYTES
  )
    throw new Error("Version 1 log view files must be 16 KiB or smaller.");
  return view;
}
export function exportLogView(
  sinkId: string,
  filters: LogFilters,
  timeWindow?: LogTimeWindow,
): string {
  const ids = correlationIds(filters.traceId ?? "", filters.spanId ?? "");
  const usesAttributes = Boolean(
    filters.attributeFilters?.length || filters.attributeColumns?.length,
  );
  const view = validate(
    {
      schemaVersion: filters.httpMethod !== undefined || filters.httpStatusCode ? 4 : usesAttributes ? 3 : 2,
      sinkId,
      filters: {
        ...(filters.service !== undefined
          ? { serviceName: filters.service }
          : {}),
        ...(ids.traceId ? { traceId: ids.traceId } : {}),
        ...(ids.spanId ? { spanId: ids.spanId } : {}),
        ...(filters.httpMethod !== undefined ? { httpMethod: filters.httpMethod } : {}),
        ...(filters.httpStatusCode ? { httpStatusCode: filters.httpStatusCode } : {}),
        minimumSeverity: Number(filters.severity),
        ...(filters.body ? { bodyContains: filters.body } : {}),
        limit: Number(filters.limit),
        ...(filters.resourceFilters?.length
          ? { resourceFilters: filters.resourceFilters }
          : {}),
        ...(filters.attributeFilters?.length
          ? { attributeFilters: filters.attributeFilters }
          : {}),
        ...(filters.attributeColumns?.length
          ? { attributeColumns: filters.attributeColumns }
          : {}),
      },
      time: timeWindow
        ? { kind: "fixed", ...timeWindow }
        : { kind: "relative", minutes: Number(filters.minutes) },
    },
    sinkId,
  );
  const json = JSON.stringify(view, null, 2) + "\n";
  if (new TextEncoder().encode(json).length > MAX_LOG_VIEW_BYTES)
    throw new Error("Log view files must be 128 KiB or smaller.");
  return json;
}
export function logViewDraft(view: LogView): {
  filters: LogFilters;
  timeWindow?: LogTimeWindow;
} {
  return {
    filters: {
      minutes: view.time.kind === "relative" ? String(view.time.minutes) : "60",
      service: view.filters.serviceName,
      httpMethod: view.filters.httpMethod,
      httpStatusCode: view.filters.httpStatusCode,
      traceId: view.filters.traceId ?? "",
      spanId: view.filters.spanId ?? "",
      severity: String(view.filters.minimumSeverity),
      body: view.filters.bodyContains ?? "",
      limit: String(view.filters.limit),
      ...(view.filters.resourceFilters?.length
        ? { resourceFilters: view.filters.resourceFilters }
        : {}),
      ...(view.filters.attributeFilters?.length
        ? { attributeFilters: view.filters.attributeFilters }
        : {}),
      ...(view.filters.attributeColumns?.length
        ? { attributeColumns: view.filters.attributeColumns }
        : {}),
    },
    ...(view.time.kind === "fixed"
      ? {
          timeWindow: {
            startTimeUnixNano: view.time.startTimeUnixNano,
            endTimeUnixNano: view.time.endTimeUnixNano,
          },
        }
      : {}),
  };
}
