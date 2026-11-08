import type { Objects } from "@o11y/api";

export type LogTimeWindow = Pick<
  Objects.O11ySearchLogsRequest,
  "startTimeUnixNano" | "endTimeUnixNano"
>;
export type LogCorrelationSelection = LogTimeWindow & {
  invocation: string;
  kind: "trace" | "span";
  traceId: string;
  spanId?: string;
  serviceName?: string;
  notes: string[];
};
export type CorrelationCandidate =
  | {
      selection: Omit<LogCorrelationSelection, "invocation">;
      disabledReason?: never;
    }
  | { selection?: never; disabledReason: string };
const MAX = (1n << 64n) - 1n;
const PADDING = 60_000_000_000n;

export function optionalCorrelationId(
  value: string,
  bytes: 16 | 8,
): string | undefined {
  const normalized = value.trim().toLowerCase();
  if (!normalized) return;
  if (
    normalized.length !== bytes * 2 ||
    !/^[0-9a-f]+$/.test(normalized) ||
    /^0+$/.test(normalized)
  )
    throw new Error(
      `Enter a nonzero ${bytes === 16 ? "trace" : "span"} ID with ${bytes * 2} hexadecimal characters.`,
    );
  return normalized;
}
export function correlationIds(trace: string, span: string) {
  const traceId = optionalCorrelationId(trace, 16),
    spanId = optionalCorrelationId(span, 8);
  if (spanId && !traceId) throw new Error("A span ID requires a trace ID.");
  return { traceId, spanId };
}
function timestamp(value: string): bigint | undefined {
  if (!value || value.length > 20 || !/^\d+$/.test(value)) return;
  const result = BigInt(value);
  return result <= MAX ? result : undefined;
}
function interval(
  span: Objects.O11ySpanRow,
): { start: bigint; end: bigint } | undefined {
  const start = timestamp(span.startTimeUnixNano),
    end = timestamp(span.endTimeUnixNano);
  return start !== undefined &&
    end !== undefined &&
    start > 0n &&
    end > 0n &&
    start <= end
    ? { start, end }
    : undefined;
}
function window(
  start: bigint,
  end: bigint,
  notes: string[],
): LogTimeWindow | undefined {
  if (end === MAX) return;
  const first = start >= PADDING ? start - PADDING : 0n;
  const last = end + PADDING <= MAX ? end + PADDING : MAX;
  if (start < PADDING)
    notes.push("Earlier padding was clipped at the Unix epoch.");
  if (end + PADDING > MAX)
    notes.push(
      "Later padding was clipped to the supported timestamp range; logs at the maximum uint64 timestamp cannot be included.",
    );
  return {
    startTimeUnixNano: first.toString(),
    endTimeUnixNano: last.toString(),
  };
}
const MAX_REASON =
  "This selection reaches the maximum uint64 timestamp, which an exclusive log-search end cannot include. Choose another span or a supported time window.";

export function logsForTrace(
  spans: readonly Objects.O11ySpanRow[],
  trace: string,
  truncation?: Objects.O11yTraceTruncation | null,
): CorrelationCandidate {
  let traceId: string | undefined;
  try {
    traceId = optionalCorrelationId(trace, 16);
  } catch (error) {
    return { disabledReason: (error as Error).message };
  }
  if (!traceId)
    return { disabledReason: "A valid trace ID is required to find its logs." };
  let start: bigint | undefined,
    end: bigint | undefined,
    invalid = 0;
  for (const span of spans.slice(0, 1000)) {
    if (span.traceId.toLowerCase() !== traceId) continue;
    const bounds = interval(span);
    if (!bounds) {
      invalid++;
      continue;
    }
    if (start === undefined || bounds.start < start) start = bounds.start;
    if (end === undefined || bounds.end > end) end = bounds.end;
  }
  if (start === undefined || end === undefined)
    return {
      disabledReason:
        "No returned span has a valid nonzero time interval for this trace.",
    };
  const notes = [
    "The window follows returned spans only. Sampling, late spans or result limits can leave other logs outside it.",
  ];
  if (truncation)
    notes.push(
      "Trace results were limited; this window does not cover an established complete trace.",
    );
  if (invalid)
    notes.push(
      `${invalid} returned spans with invalid or missing timing were excluded from the window.`,
    );
  if (spans.length > 1000)
    notes.push(
      "Only the first 1,000 returned spans were used to prepare this window.",
    );
  const bounds = window(start, end, notes);
  return bounds
    ? { selection: { ...bounds, kind: "trace", traceId, notes } }
    : { disabledReason: MAX_REASON };
}
export function logsForSpan(span: Objects.O11ySpanRow): CorrelationCandidate {
  let ids: ReturnType<typeof correlationIds>;
  try {
    ids = correlationIds(span.traceId, span.spanId);
  } catch (error) {
    return { disabledReason: (error as Error).message };
  }
  if (!ids.traceId || !ids.spanId)
    return {
      disabledReason:
        "Valid trace and span IDs are required to find this span's logs.",
    };
  const time = interval(span);
  if (!time)
    return {
      disabledReason:
        "This span has no valid nonzero time interval for log navigation.",
    };
  if (
    span.serviceName !== null &&
    span.serviceName !== undefined &&
    new TextEncoder().encode(span.serviceName).length > 1024
  )
    return {
      disabledReason:
        "This span's exact service name exceeds the log-search limit.",
    };
  const notes: string[] = [];
  const bounds = window(time.start, time.end, notes);
  return bounds
    ? {
        selection: {
          ...bounds,
          kind: "span",
          traceId: ids.traceId,
          spanId: ids.spanId,
          ...(span.serviceName !== null && span.serviceName !== undefined
            ? { serviceName: span.serviceName }
            : {}),
          notes,
        },
      }
    : { disabledReason: MAX_REASON };
}
