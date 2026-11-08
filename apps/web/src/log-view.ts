import type { LogFilters } from "./logs.tsx";
import { correlationIds, type LogTimeWindow } from "./log-correlation.ts";

export const MAX_LOG_VIEW_BYTES = 16 * 1024;
type ViewTime =
  | { kind: "relative"; minutes: 15 | 60 | 360 | 1440 }
  | ({ kind: "fixed" } & LogTimeWindow);
export interface LogView {
  schemaVersion: 1;
  sinkId: string;
  filters: {
    serviceName?: string;
    traceId?: string;
    spanId?: string;
    minimumSeverity: number;
    bodyContains?: string;
    limit: number;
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
    view.schemaVersion !== 1 ||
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
  ]);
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
    filters.limit > 1000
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
    schemaVersion: 1,
    sinkId: view.sinkId,
    filters: {
      ...(serviceName !== undefined ? { serviceName } : {}),
      ...(ids.traceId ? { traceId: ids.traceId } : {}),
      ...(ids.spanId ? { spanId: ids.spanId } : {}),
      minimumSeverity: filters.minimumSeverity,
      ...(bodyContains !== undefined ? { bodyContains } : {}),
      limit: filters.limit,
    },
    time: checkedTime,
  };
}
export function importLogView(json: string, selectedSinkId: string): LogView {
  if (new TextEncoder().encode(json).length > MAX_LOG_VIEW_BYTES)
    throw new Error("Log view files must be 16 KiB or smaller.");
  let value: unknown;
  try {
    value = JSON.parse(json);
  } catch {
    invalid();
  }
  return validate(value, selectedSinkId);
}
export function exportLogView(
  sinkId: string,
  filters: LogFilters,
  timeWindow?: LogTimeWindow,
): string {
  const ids = correlationIds(filters.traceId ?? "", filters.spanId ?? "");
  const view = validate(
    {
      schemaVersion: 1,
      sinkId,
      filters: {
        ...(filters.service !== undefined
          ? { serviceName: filters.service }
          : {}),
        ...(ids.traceId ? { traceId: ids.traceId } : {}),
        ...(ids.spanId ? { spanId: ids.spanId } : {}),
        minimumSeverity: Number(filters.severity),
        ...(filters.body ? { bodyContains: filters.body } : {}),
        limit: Number(filters.limit),
      },
      time: timeWindow
        ? { kind: "fixed", ...timeWindow }
        : { kind: "relative", minutes: Number(filters.minutes) },
    },
    sinkId,
  );
  return JSON.stringify(view, null, 2) + "\n";
}
export function logViewDraft(view: LogView): {
  filters: LogFilters;
  timeWindow?: LogTimeWindow;
} {
  return {
    filters: {
      minutes: view.time.kind === "relative" ? String(view.time.minutes) : "60",
      service: view.filters.serviceName,
      traceId: view.filters.traceId ?? "",
      spanId: view.filters.spanId ?? "",
      severity: String(view.filters.minimumSeverity),
      body: view.filters.bodyContains ?? "",
      limit: String(view.filters.limit),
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
