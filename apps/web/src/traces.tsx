import { useState, type FormEvent } from "react";
import type { Objects } from "@o11y/api";
import {
  Button,
  Callout,
  Field,
  NativeSelect,
  TextField,
} from "@spiraldb/react/controls";
import type { BrowserRuntime } from "./auth.ts";
import { errorMessage } from "./errors.ts";
import { timestamp } from "./logs.tsx";
import { explicitQueryPolicy, useScopedQuery } from "./queries.ts";
import { TraceWaterfall } from "./trace-waterfall.tsx";
import {
  logsForSpan,
  logsForTrace,
  type CorrelationCandidate,
  type LogCorrelationSelection,
} from "./log-correlation.ts";

type Request =
  | { mode: "id"; request: Objects.O11yLookupTraceRequest }
  | { mode: "window"; request: Objects.O11ySearchTracesRequest };
export function traceId(value: string): string {
  const normalized = value.trim().toLowerCase();
  if (!/^[0-9a-f]{32}$/.test(normalized) || /^0+$/.test(normalized))
    throw new Error("Enter a nonzero trace ID with 32 hexadecimal characters.");
  return normalized;
}
export function duration(start: string, end: string): string {
  try {
    const delta = BigInt(end) - BigInt(start);
    if (delta < 0n) return "Invalid duration";
    const fraction = (delta % 1_000_000n)
      .toString()
      .padStart(6, "0")
      .replace(/0+$/, "");
    return `${delta / 1_000_000n}${fraction ? `.${fraction}` : ""} ms`;
  } catch {
    return "Invalid duration";
  }
}
export function TracesExplorer({
  sink,
  runtime,
  initialTraceId,
  onLogsSelected,
}: {
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
  initialTraceId?: string;
  onLogsSelected?: (selection: LogCorrelationSelection) => void;
}) {
  const [mode, setMode] = useState<"id" | "window">(
    initialTraceId ? "id" : "window",
  );
  const [id, setId] = useState(initialTraceId ?? "");
  const [minutes, setMinutes] = useState("60");
  const [service, setService] = useState("");
  const [limit, setLimit] = useState("200");
  const [validation, setValidation] = useState<string>();
  const [request, setRequest] = useState<Request | undefined>(() =>
    initialTraceId
      ? {
          mode: "id",
          request: { traceId: traceId(initialTraceId), limit: 200 },
        }
      : undefined,
  );
  const [invocation, setInvocation] = useState(() => crypto.randomUUID());
  const results = useScopedQuery(
    ["traces", sink.id, request, invocation],
    (signal) =>
      request?.mode === "id"
        ? runtime.api.lookupTrace(sink.id, request.request, { signal })
        : runtime.api.searchTraces(
            sink.id,
            request!.request as Objects.O11ySearchTracesRequest,
            { signal },
          ),
    request !== undefined && sink.traces !== undefined,
    explicitQueryPolicy,
  );
  const submit = (event: FormEvent) => {
    event.preventDefault();
    setValidation(undefined);
    try {
      const rows = Number(limit);
      if (!Number.isInteger(rows) || rows < 1 || rows > 1000)
        throw new Error("Choose a span limit from 1 to 1,000.");
      const now = BigInt(Date.now()) * 1_000_000n;
      const window = Number(minutes);
      if (![15, 60, 360, 1440].includes(window))
        throw new Error("Choose a supported time window.");
      const next: Request =
        mode === "id"
          ? { mode: "id", request: { traceId: traceId(id), limit: rows } }
          : {
              mode: "window",
              request: {
                startTimeUnixNano: (
                  now -
                  BigInt(window * 60) * 1_000_000_000n
                ).toString(),
                endTimeUnixNano: now.toString(),
                serviceName: service || undefined,
                limit: rows,
              },
            };
      setInvocation(crypto.randomUUID());
      setRequest(next);
    } catch (error) {
      setValidation(
        error instanceof Error ? error.message : "Check the trace filters.",
      );
    }
  };
  if (!sink.traces) return null;
  const data = results.data;
  return (
    <section className="signal-explorer panel" aria-labelledby="traces-heading">
      <div className="section-heading">
        <h2 id="traces-heading">Explore traces</h2>
        <span className="hint">Committed spans · stored order</span>
      </div>
      <form className="explorer-filters log-filters" onSubmit={submit}>
        <Field label="Trace search">
          <NativeSelect
            value={mode}
            onChange={(event) => setMode(event.target.value as "id" | "window")}
          >
            <option value="window">Service and time</option>
            <option value="id">Trace ID</option>
          </NativeSelect>
        </Field>
        {mode === "id" ? (
          <Field label="Trace ID">
            <TextField
              mono
              value={id}
              onChange={(event) => setId(event.target.value)}
              placeholder="32 hexadecimal characters"
              required
            />
          </Field>
        ) : (
          <>
            <Field label="Trace time window">
              <NativeSelect
                value={minutes}
                onChange={(event) => setMinutes(event.target.value)}
              >
                <option value="15">Last 15 minutes</option>
                <option value="60">Last hour</option>
                <option value="360">Last 6 hours</option>
                <option value="1440">Last 24 hours</option>
              </NativeSelect>
            </Field>
            <Field label="Trace service name">
              <TextField
                value={service}
                onChange={(event) => setService(event.target.value)}
                placeholder="All services"
              />
            </Field>
          </>
        )}
        <Field label="Span limit">
          <TextField
            type="number"
            min={1}
            max={1000}
            step={1}
            value={limit}
            onChange={(event) => setLimit(event.target.value)}
            required
          />
        </Field>
        <Button type="submit" variant="primary">
          {mode === "id" ? "Find trace" : "Search spans"}
        </Button>
      </form>
      <div
        className="explorer-results"
        role="region"
        aria-label="Trace search results"
        tabIndex={0}
      >
        {validation ? (
          <Callout tone="error" title="Check trace filters">
            {validation}
          </Callout>
        ) : null}
        {!request ? (
          <p>
            Search by service and span start time, or open a trace ID from a log.
          </p>
        ) : results.isPending ? (
          <p role="status">Searching committed spans…</p>
        ) : results.isError ? (
          <Callout tone="error" title="Could not search traces">
            <p>{errorMessage(results.error)}</p>
            <Button onClick={() => void results.refetch()}>
              Retry trace search
            </Button>
          </Callout>
        ) : data ? (
          <>
            <p role="status">
              {data.spans.length.toLocaleString()} spans
              {results.isFetching ? " · Refreshing…" : ""}
            </p>
            {request.mode === "window" ? (
              <p className="hint">
                Span start time from{" "}
                {timestamp(request.request.startTimeUnixNano)} to{" "}
                {timestamp(request.request.endTimeUnixNano)} (exclusive).
              </p>
            ) : null}
            {data.truncation ? (
              <Callout title="Span results are limited">
                {data.truncation === "spans"
                  ? "The span limit was reached."
                  : "The response size limit was reached."}{" "}
                Narrow the search or increase the span limit to inspect more data.
              </Callout>
            ) : null}
            <p className="hint">
              Late spans may arrive after this snapshot. Sampling and missing
              parents can leave gaps. Duplicate spans are retained.
            </p>
            {request.mode === "id" && onLogsSelected ? (
              <CorrelationLink
                candidate={logsForTrace(
                  data.spans,
                  request.request.traceId,
                  data.truncation,
                )}
                label="Logs for trace"
                onSelect={onLogsSelected}
              />
            ) : null}
            {request.mode === "id" && data.spans.length ? (
              <TraceWaterfall
                key={`${data.tableId}:${data.versionId}:${request.request.traceId}:${request.request.limit}:${results.dataUpdatedAt}`}
                spans={data.spans}
                traceId={request.request.traceId}
                truncation={data.truncation}
              />
            ) : null}
            {data.spans.length ? (
              <SpanTable
                spans={data.spans}
                lookup={request.mode === "id"}
                onLogsSelected={onLogsSelected}
                onTrace={(value) => {
                  setId(value);
                  setMode("id");
                  setInvocation(crypto.randomUUID());
                  setRequest({
                    mode: "id",
                    request: { traceId: value, limit: request.request.limit },
                  });
                }}
              />
            ) : (
              <p>
                No committed spans matched. Check the time window, trace ID and
                Collector traces pipeline.
              </p>
            )}
            <details className="snapshot">
              <summary>Trace snapshot details</summary>
              <dl>
                <dt>Table</dt>
                <dd>{data.tableId}</dd>
                <dt>Version</dt>
                <dd>{data.versionId}</dd>
                <dt>Order</dt>
                <dd>{data.order}</dd>
              </dl>
            </details>
          </>
        ) : null}
      </div>
    </section>
  );
}
function SpanTable({
  spans,
  lookup,
  onTrace,
  onLogsSelected,
}: {
  spans: Objects.O11ySpanRow[];
  lookup: boolean;
  onTrace: (id: string) => void;
  onLogsSelected?: (selection: LogCorrelationSelection) => void;
}) {
  const ids = new Set(spans.map((span) => `${span.traceId}:${span.spanId}`));
  return (
    <div className="log-table-scroll">
      <table className="log-table">
        <caption>
          {lookup ? "Spans for the selected trace" : "Matching spans"} in stored
          order; this view does not establish trace completeness.
        </caption>
        <thead>
          <tr>
            <th scope="col">Service / operation</th>
            <th scope="col">Start (UTC)</th>
            <th scope="col">Duration</th>
            <th scope="col">Status / relationship</th>
          </tr>
        </thead>
        <tbody>
          {spans.map((span, index) => (
            <tr key={index}>
              <td>
                <div>{span.serviceName ?? "Unknown service"}</div>
                <strong>{span.name || "Unnamed span"}</strong>
                <details>
                  <summary>Span identifiers</summary>
                  <dl>
                    <dt>Trace</dt>
                    <dd>
                      <Button
                        size="sm"
                        variant="ghost"
                        onClick={() => onTrace(span.traceId)}
                      >
                        {span.traceId}
                      </Button>
                    </dd>
                    <dt>Span</dt>
                    <dd>{span.spanId}</dd>
                    <dt>Parent</dt>
                    <dd>{span.parentSpanId || "No parent ID"}</dd>
                    <dt>Kind</dt>
                    <dd>{span.kind}</dd>
                    <dt>Flags</dt>
                    <dd>{span.flags}</dd>
                    <dt>Start Unix nanoseconds</dt>
                    <dd>{span.startTimeUnixNano}</dd>
                    <dt>End Unix nanoseconds</dt>
                    <dd>{span.endTimeUnixNano}</dd>
                    <dt>Ingested</dt>
                    <dd>{timestamp(span.ingestedAtUnixNano)}</dd>
                  </dl>
                  {onLogsSelected ? (
                    <CorrelationLink
                      candidate={logsForSpan(span)}
                      label="Logs for span"
                      accessibleLabel={`Logs for span ${span.spanId}`}
                      onSelect={onLogsSelected}
                    />
                  ) : null}
                </details>
              </td>
              <td className="log-time">{timestamp(span.startTimeUnixNano)}</td>
              <td>{duration(span.startTimeUnixNano, span.endTimeUnixNano)}</td>
              <td>
                <div>
                  {span.statusCode === 2
                    ? "Error"
                    : span.statusCode === 1
                      ? "OK"
                      : span.statusCode === 0 || span.statusCode === undefined
                        ? "Unset"
                        : `Unknown (${span.statusCode})`}
                  {span.statusMessage ? `: ${span.statusMessage}` : ""}
                </div>
                <span className="hint">
                  {!span.parentSpanId
                    ? "No parent ID"
                    : ids.has(`${span.traceId}:${span.parentSpanId}`)
                      ? "Parent in results"
                      : "Parent outside these results"}
                </span>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function CorrelationLink({
  candidate,
  label,
  accessibleLabel,
  onSelect,
}: {
  candidate: CorrelationCandidate;
  label: string;
  accessibleLabel?: string;
  onSelect: (selection: LogCorrelationSelection) => void;
}) {
  return (
    <div>
      <Button
        type="button"
        size="sm"
        variant="ghost"
        aria-label={accessibleLabel}
        disabled={!candidate.selection}
        onClick={() => {
          if (candidate.selection)
            onSelect({
              ...candidate.selection,
              invocation: crypto.randomUUID(),
            });
        }}
      >
        {label}
      </Button>
      {candidate.disabledReason ? (
        <p className="hint">{candidate.disabledReason}</p>
      ) : null}
    </div>
  );
}
