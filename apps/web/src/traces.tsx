import { useId, useRef, useState, type FormEvent } from "react";
import type { Objects } from "@o11y/api";
import {
  Button,
  Callout,
  Field,
  TextField,
  Toolbar,
  ToolbarSpacer,
} from "@spiraldb/react/controls";
import { QueryField, TimeRange, type QueryToken } from "./query-bar.tsx";
import { ExplorerActions } from "./shell.tsx";
import { useSinkQueries } from "./sink-queries.ts";
import type { BrowserRuntime } from "./auth.ts";
import { errorMessage } from "./errors.ts";
import { timestamp } from "./logs.tsx";
import { compactTime } from "./log-table.tsx";
import { explicitQueryPolicy, useScopedQuery } from "./queries.ts";
import { usePendingIndicator } from "./pending.ts";
import { TraceWaterfall } from "./trace-waterfall.tsx";
import {
  logsForSpan,
  logsForTrace,
  type CorrelationCandidate,
  type LogCorrelationSelection,
} from "./log-correlation.ts";
import "./traces.css";

type Lookup = { request: Objects.O11yLookupTraceRequest; invocation: string };
type Search = { request: Objects.O11ySearchTracesRequest; invocation: string };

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
/** Nanosecond duration for geometry only; exact values stay in `duration`. */
function nanos(span: Objects.O11ySpanRow): number | undefined {
  try {
    const delta = BigInt(span.endTimeUnixNano) - BigInt(span.startTimeUnixNano);
    return delta < 0n ? undefined : Number(delta);
  } catch {
    return undefined;
  }
}
function statusLabel(code: number | undefined): string {
  if (code === 2) return "Error";
  if (code === 1) return "OK";
  if (code === 0 || code === undefined) return "Unset";
  return `Unknown (${code})`;
}
function serviceText(service: string | null | undefined) {
  if (service === "") return <span className="muted">Empty string</span>;
  return service ?? <span className="muted">Unknown service</span>;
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
  const queries = useSinkQueries(runtime);
  const formId = useId();
  const filterMenu = useRef<HTMLDetailsElement>(null);
  const [id, setId] = useState(initialTraceId ?? "");
  const [minutes, setMinutes] = useState("60");
  const [service, setService] = useState("");
  const [limit, setLimit] = useState("200");
  const [validation, setValidation] = useState<string>();
  const [search, setSearch] = useState<Search>();
  const [lookup, setLookup] = useState<Lookup | undefined>(() =>
    initialTraceId
      ? {
          request: { traceId: traceId(initialTraceId), limit: 200 },
          invocation: crypto.randomUUID(),
        }
      : undefined,
  );
  // A new search keeps the last one's spans on screen, dimmed, until it lands; each result
  // carries the request that produced it, so the chart's axis always matches its spans.
  const searched = useScopedQuery(
    ["traces", "search", sink.id, search],
    async (signal) => {
      const request = search!.request;
      return { request, response: await queries.searchTraces(sink.id, request, { signal }) };
    },
    search !== undefined && sink.traces !== undefined,
    { ...explicitQueryPolicy, keepPreviousData: true },
  );
  const looked = useScopedQuery(
    ["traces", "lookup", sink.id, lookup],
    (signal) => queries.lookupTrace(sink.id, lookup!.request, { signal }),
    lookup !== undefined && sink.traces !== undefined,
    explicitQueryPolicy,
  );
  const openTrace = (value: string, rows: number) => {
    setId(value);
    setLookup({
      request: { traceId: value, limit: rows },
      invocation: crypto.randomUUID(),
    });
  };
  const findingTrace = id.trim() !== "";
  const submit = (event: FormEvent) => {
    event.preventDefault();
    setValidation(undefined);
    try {
      const rows = Number(limit);
      if (!Number.isInteger(rows) || rows < 1 || rows > 1000)
        throw new Error("Choose a span limit from 1 to 1,000.");
      if (findingTrace) {
        openTrace(traceId(id), rows);
        return;
      }
      const window = Number(minutes);
      if (![15, 60, 360, 1440].includes(window))
        throw new Error("Choose a supported time window.");
      const now = BigInt(Date.now()) * 1_000_000n;
      // A new span search replaces the trace that the previous results opened.
      setLookup(undefined);
      setSearch({
        request: {
          startTimeUnixNano: (now - BigInt(window * 60) * 1_000_000_000n).toString(),
          endTimeUnixNano: now.toString(),
          serviceName: service || undefined,
          limit: rows,
        },
        invocation: crypto.randomUUID(),
      });
    } catch (error) {
      setValidation(
        error instanceof Error ? error.message : "Check the trace filters.",
      );
    }
  };
  const openFilters = () => {
    if (filterMenu.current) filterMenu.current.open = true;
  };
  const tokens: QueryToken[] = [];
  if (service)
    tokens.push({
      id: "service",
      name: "service.name",
      operator: "=",
      value: service,
      clear: () => setService(""),
    });
  if (limit !== "200")
    tokens.push({
      id: "limit",
      name: "limit",
      operator: "",
      value: limit,
      clear: () => setLimit("200"),
    });
  if (!sink.traces) return null;
  return (
    <section
      className="signal-explorer trace-explorer"
      aria-labelledby="traces-heading"
    >
      <h2 id="traces-heading" className="sp-sr-only">
        Explore traces
      </h2>
      <form id={formId} className="query-row" onSubmit={submit} noValidate>
        <QueryField tokens={tokens} onEdit={openFilters}>
          <input
            aria-label="Trace ID"
            aria-description="Leave empty to search spans in the time range"
            value={id}
            onChange={(event) => setId(event.target.value)}
            placeholder="Open a trace by ID (32 hexadecimal characters)"
            spellCheck={false}
          />
        </QueryField>
        <details className="log-menu log-menu-end" ref={filterMenu}>
          <summary>
            <svg viewBox="0 0 16 16" aria-hidden="true" focusable="false">
              <path d="M8 3.5v9M3.5 8h9" />
            </svg>
            Filter
          </summary>
          <div className="log-menu-panel">
            <div className="log-advanced-grid">
              <Field
                label="Trace service name"
                hint="Exact and case sensitive. Applies to span searches."
              >
                <TextField
                  mono
                  value={service}
                  onChange={(event) => setService(event.target.value)}
                  placeholder="All services"
                  spellCheck={false}
                />
              </Field>
              <Field label="Span limit">
                <TextField
                  type="number"
                  min={1}
                  max={1000}
                  step={1}
                  value={limit}
                  onChange={(event) => setLimit(event.target.value)}
                />
              </Field>
            </div>
          </div>
        </details>
        <ExplorerActions>
          <TimeRange>
            <select
              aria-label="Trace time window"
              value={minutes}
              onChange={(event) => setMinutes(event.target.value)}
            >
              <option value="15">Last 15 minutes</option>
              <option value="60">Last hour</option>
              <option value="360">Last 6 hours</option>
              <option value="1440">Last 24 hours</option>
            </select>
          </TimeRange>
          <Button type="submit" form={formId} variant="primary">
            {findingTrace ? "Find trace" : "Search spans"}
          </Button>
        </ExplorerActions>
      </form>
      {validation ? (
        <div className="log-notices">
          <Callout tone="error" title="Check trace filters">
            {validation}
          </Callout>
        </div>
      ) : null}
      <div
        className="trace-workspace"
        data-split={search && lookup ? "true" : undefined}
      >
        {search ? (
          <section className="trace-pane" aria-label="Span search results">
            <SearchResults
              query={searched}
              selectedTrace={lookup?.request.traceId}
              onTrace={(value) => openTrace(value, search.request.limit ?? 200)}
            />
          </section>
        ) : null}
        {lookup ? (
          <section className="trace-pane trace-lookup" aria-label="Selected trace">
            <LookupResults
              query={looked}
              request={lookup.request}
              onLogsSelected={onLogsSelected}
              onTrace={(value) => openTrace(value, lookup.request.limit ?? 200)}
              onClose={search ? () => setLookup(undefined) : undefined}
            />
          </section>
        ) : null}
        {!search && !lookup ? (
          <p className="trace-empty">
            Search spans by service and start time, or open a trace ID from a
            log.
          </p>
        ) : null}
      </div>
    </section>
  );
}

type TraceQuery = ReturnType<
  typeof useScopedQuery<Objects.O11ySearchTracesResponse>
>;

function QueryState({
  query,
  pending,
  failure,
  retry,
}: {
  query: { isPending: boolean; isError: boolean; error: unknown; refetch: () => unknown };
  pending: string;
  failure: string;
  retry: string;
}) {
  const showsWait = usePendingIndicator(query.isPending);
  if (showsWait)
    return (
      <p className="trace-pane-status" role="status">
        {pending}
      </p>
    );
  if (query.isPending) return null;
  if (query.isError)
    return (
      <div className="trace-pane-status">
        <Callout tone="error" title={failure}>
          <p>{errorMessage(query.error)}</p>
          <Button onClick={() => void query.refetch()}>{retry}</Button>
        </Callout>
      </div>
    );
  return null;
}

function Truncation({
  truncation,
}: {
  truncation: Objects.O11yTraceTruncation | null | undefined;
}) {
  if (!truncation) return null;
  return (
    <span
      className="trace-limit-note"
      title="Narrow the search or increase the span limit to inspect more data."
    >
      {truncation === "spans"
        ? "The span limit was reached."
        : "The response size limit was reached."}
    </span>
  );
}

function Snapshot({ data }: { data: Objects.O11ySearchTracesResponse }) {
  return (
    <details className="snapshot">
      <summary>Snapshot details</summary>
      <div className="log-menu-panel log-menu-up log-menu-end">
        <p className="hint">
          Spans committed after this snapshot are not shown. Sampling and
          missing parents can leave gaps. Duplicate spans are retained.
        </p>
        <dl>
          <dt>Table</dt>
          <dd>{data.tableId}</dd>
          <dt>Version</dt>
          <dd>{data.versionId}</dd>
          <dt>Order</dt>
          <dd>{data.order}</dd>
        </dl>
      </div>
    </details>
  );
}

function SearchResults({
  query,
  selectedTrace,
  onTrace,
}: {
  query: ReturnType<
    typeof useScopedQuery<{
      request: Objects.O11ySearchTracesRequest;
      response: Objects.O11ySearchTracesResponse;
    }>
  >;
  selectedTrace?: string;
  onTrace: (id: string) => void;
}) {
  if (!query.data)
    return (
      <QueryState
        query={query}
        pending="Searching committed spans…"
        failure="Could not search traces"
        retry="Retry trace search"
      />
    );
  const { request, response: data } = query.data;
  const isStale = query.isPlaceholderData;
  return (
    <div
      className="trace-results"
      aria-busy={isStale || undefined}
      data-updating={isStale || undefined}
      inert={isStale}
    >
      <div className="log-toolbar">
        <strong role="status">
          {data.spans.length.toLocaleString()} spans
          {query.isFetching ? " · Refreshing…" : ""}
        </strong>
        <Truncation truncation={data.truncation} />
        <span className="spacer" />
        <span>Stored order</span>
      </div>
      {data.spans.length ? (
        <>
          <DurationScatter
            spans={data.spans}
            start={request.startTimeUnixNano}
            end={request.endTimeUnixNano}
            selectedTrace={selectedTrace}
            onTrace={onTrace}
          />
          <div className="trace-table-scroll">
            <SearchTable
              spans={data.spans}
              selectedTrace={selectedTrace}
              onTrace={onTrace}
            />
          </div>
        </>
      ) : (
        <p className="trace-pane-status">
          No committed spans matched. Check the time window, service name and
          Collector traces pipeline.
        </p>
      )}
      <footer className="log-statusbar">
        <span>
          {compactTime(request.startTimeUnixNano)} →{" "}
          {compactTime(request.endTimeUnixNano)} UTC
        </span>
        <span>Table version {data.versionId.slice(0, 8)}</span>
        <span className="spacer" />
        <Snapshot data={data} />
      </footer>
    </div>
  );
}

/** Span duration against start time, log-scaled. Points open their trace. */
function DurationScatter({
  spans,
  start,
  end,
  selectedTrace,
  onTrace,
}: {
  spans: Objects.O11ySpanRow[];
  start: string;
  end: string;
  selectedTrace?: string;
  onTrace: (id: string) => void;
}) {
  const from = BigInt(start);
  const range = Number(BigInt(end) - from) || 1;
  const points = spans.flatMap((span) => {
    const value = nanos(span);
    if (value === undefined) return [];
    let offset: number;
    try {
      offset = Number(BigInt(span.startTimeUnixNano) - from) / range;
    } catch {
      return [];
    }
    if (offset < 0 || offset > 1) return [];
    return [{ span, offset, value: Math.max(1, value) }];
  });
  const values = points.map((point) => point.value);
  const low = Math.log10(Math.min(...values, 1_000));
  const high = Math.log10(Math.max(...values, 1_000_000));
  const height = (value: number) =>
    high === low ? 0.5 : (Math.log10(value) - low) / (high - low);
  const label = (value: number) => duration("0", String(Math.round(value)));
  return (
    <div className="trace-scatter">
      <p className="sp-sr-only">
        Duration scatter of {points.length} positioned spans. Use the table to
        open traces.
      </p>
      <div className="trace-scatter-plot" aria-hidden="true">
        <span className="trace-scatter-y" style={{ top: 0 }}>
          {label(10 ** high)}
        </span>
        <span className="trace-scatter-y" style={{ bottom: 0 }}>
          {label(10 ** low)}
        </span>
        {points.map(({ span, offset, value }, index) => (
          <button
            key={index}
            type="button"
            tabIndex={-1}
            className="trace-point"
            data-error={span.statusCode === 2 || undefined}
            data-selected={span.traceId === selectedTrace || undefined}
            style={{
              left: `${offset * 100}%`,
              bottom: `${height(value) * 100}%`,
            }}
            title={`${span.serviceName ?? "Unknown service"} / ${span.name || "Unnamed span"} · ${duration(span.startTimeUnixNano, span.endTimeUnixNano)}`}
            onClick={() => onTrace(span.traceId)}
          />
        ))}
      </div>
      <div className="trace-scatter-axis" aria-hidden="true">
        <span>{compactTime(start).slice(11, 16)}</span>
        <span>duration (log) by start time · red: error status</span>
        <span>{compactTime(end).slice(11, 16)}</span>
      </div>
    </div>
  );
}

function DurationCell({ span, max }: { span: Objects.O11ySpanRow; max: number }) {
  const value = nanos(span);
  return (
    <span className="trace-duration">
      <span>{duration(span.startTimeUnixNano, span.endTimeUnixNano)}</span>
      {value !== undefined && max > 0 ? (
        <i
          aria-hidden="true"
          style={{ width: `${Math.max(2, (value / max) * 100)}%` }}
        />
      ) : null}
    </span>
  );
}

function SearchTable({
  spans,
  selectedTrace,
  onTrace,
}: {
  spans: Objects.O11ySpanRow[];
  selectedTrace?: string;
  onTrace: (id: string) => void;
}) {
  const max = Math.max(0, ...spans.map((span) => nanos(span) ?? 0));
  return (
    <table className="data-table">
      <caption className="sp-sr-only">
        Matching spans in stored order; this view does not establish trace
        completeness.
      </caption>
      <thead>
        <tr>
          <th scope="col">Start (UTC)</th>
          <th scope="col">Service</th>
          <th scope="col">Operation</th>
          <th scope="col">Duration</th>
          <th scope="col" className="trace-status-column">
            Status
          </th>
          <th scope="col">Trace</th>
        </tr>
      </thead>
      <tbody>
        {spans.map((span, index) => (
          <tr
            key={index}
            aria-current={span.traceId === selectedTrace ? "true" : undefined}
            data-error={span.statusCode === 2 || undefined}
          >
            <td className="trace-mono" title={`${span.startTimeUnixNano} ns`}>
              {compactTime(span.startTimeUnixNano).slice(11)}
            </td>
            <td>{serviceText(span.serviceName)}</td>
            <td className="trace-operation">{span.name || "Unnamed span"}</td>
            <td>
              <DurationCell span={span} max={max} />
            </td>
            <td className="trace-status-column">
              <Status span={span} />
            </td>
            <td>
              <button
                type="button"
                className="trace-id-link"
                onClick={() => onTrace(span.traceId)}
              >
                {span.traceId}
              </button>
            </td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

function Status({ span }: { span: Objects.O11ySpanRow }) {
  return (
    <span
      className="trace-status"
      data-status={span.statusCode === 2 ? "error" : undefined}
      title={span.statusMessage || undefined}
    >
      {statusLabel(span.statusCode ?? undefined)}
      {span.statusMessage ? `: ${span.statusMessage}` : ""}
    </span>
  );
}

function LookupResults({
  query,
  request,
  onTrace,
  onLogsSelected,
  onClose,
}: {
  query: TraceQuery;
  request: Objects.O11yLookupTraceRequest;
  onTrace: (id: string) => void;
  onLogsSelected?: (selection: LogCorrelationSelection) => void;
  onClose?: () => void;
}) {
  const data = query.data;
  const header = (
    <Toolbar className="log-toolbar trace-lookup-head" aria-label="Trace">
      <strong>Trace</strong>
      <code title={request.traceId}>{request.traceId}</code>
      {data ? (
        <span role="status">
          {data.spans.length.toLocaleString()} spans
          {query.isFetching ? " · Refreshing…" : ""}
        </span>
      ) : null}
      <Truncation truncation={data?.truncation} />
      <ToolbarSpacer />
      {data && onLogsSelected ? (
        <CorrelationLink
          candidate={logsForTrace(data.spans, request.traceId, data.truncation)}
          label="Logs for trace"
          onSelect={onLogsSelected}
        />
      ) : null}
      {onClose ? (
        <Button size="sm" variant="ghost" onClick={onClose}>
          Close trace
        </Button>
      ) : null}
    </Toolbar>
  );
  if (!data)
    return (
      <>
        {header}
        <QueryState
          query={query}
          pending="Looking up committed spans…"
          failure="Could not look up the trace"
          retry="Retry trace lookup"
        />
      </>
    );
  return (
    <>
      {header}
      <div className="trace-lookup-body">
        {data.spans.length ? (
          <>
            <TraceWaterfall
              key={`${data.tableId}:${data.versionId}:${request.traceId}:${request.limit}:${query.dataUpdatedAt}`}
              spans={data.spans}
              traceId={request.traceId}
              truncation={data.truncation}
            />
            <SpanTable
              spans={data.spans}
              onLogsSelected={onLogsSelected}
              onTrace={onTrace}
            />
          </>
        ) : (
          <p className="trace-pane-status">
            No committed spans matched this trace ID. Late spans may arrive
            after this snapshot; check the Collector traces pipeline.
          </p>
        )}
      </div>
      <footer className="log-statusbar">
        <span>Late spans may arrive after this snapshot.</span>
        <span>Table version {data.versionId.slice(0, 8)}</span>
        <span className="spacer" />
        <Snapshot data={data} />
      </footer>
    </>
  );
}

function SpanTable({
  spans,
  onTrace,
  onLogsSelected,
}: {
  spans: Objects.O11ySpanRow[];
  onTrace: (id: string) => void;
  onLogsSelected?: (selection: LogCorrelationSelection) => void;
}) {
  const ids = new Set(spans.map((span) => `${span.traceId}:${span.spanId}`));
  const max = Math.max(0, ...spans.map((span) => nanos(span) ?? 0));
  return (
    <table className="data-table trace-span-table">
      <caption>
        Spans for the selected trace in stored order; this view does not
        establish trace completeness.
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
              <span className="trace-service">{serviceText(span.serviceName)}</span>{" "}
              <strong className="trace-operation">
                {span.name || "Unnamed span"}
              </strong>
              <details className="trace-span-ids">
                <summary>Span identifiers</summary>
                <dl>
                  <dt>Trace</dt>
                  <dd>
                    <button
                      type="button"
                      className="trace-id-link"
                      onClick={() => onTrace(span.traceId)}
                    >
                      {span.traceId}
                    </button>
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
            <td className="trace-mono" title={`${span.startTimeUnixNano} ns`}>
              {compactTime(span.startTimeUnixNano)}
            </td>
            <td>
              <DurationCell span={span} max={max} />
            </td>
            <td>
              <Status span={span} />
              <span className="hint trace-relationship">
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
    <span className="trace-correlation">
      <Button
        type="button"
        size="sm"
        variant="ghost"
        aria-label={accessibleLabel}
        disabled={!candidate.selection}
        title={candidate.disabledReason}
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
        <span className="hint">{candidate.disabledReason}</span>
      ) : null}
    </span>
  );
}
