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
import { useScopedQuery } from "./queries.ts";

export interface LogFilters {
  minutes: string;
  service: string;
  severity: string;
  body: string;
  limit: string;
}
export const initialFilters: LogFilters = {
  minutes: "60",
  service: "",
  severity: "0",
  body: "",
  limit: "100",
};

export function searchRequest(
  filters: LogFilters,
  now = Date.now(),
): Objects.O11ySearchLogsRequest {
  const limit = Number(filters.limit);
  if (!Number.isInteger(limit) || limit < 1 || limit > 1000)
    throw new Error("Choose a row limit from 1 to 1,000.");
  const minutes = Number(filters.minutes);
  if (![15, 60, 360, 1440].includes(minutes))
    throw new Error("Choose a supported time window.");
  const minimumSeverity = Number(filters.severity);
  if (![0, 1, 5, 9, 13, 17, 21].includes(minimumSeverity))
    throw new Error("Choose a supported minimum severity.");
  return {
    startTimeUnixNano: (BigInt(now - minutes * 60_000) * 1_000_000n).toString(),
    endTimeUnixNano: (BigInt(now) * 1_000_000n).toString(),
    serviceName: filters.service.trim() || undefined,
    minimumSeverity: minimumSeverity || undefined,
    bodyContains: filters.body || undefined,
    limit,
  };
}

/** Preserve the nanosecond fraction instead of converting the full timestamp to a Number. */
export function timestamp(value: string): string {
  try {
    const nanos = BigInt(value);
    if (nanos === 0n) return "Unknown time";
    return `${new Date(Number(nanos / 1_000_000n)).toISOString().split(".")[0]}.${(nanos % 1_000_000_000n).toString().padStart(9, "0")}Z`;
  } catch {
    return "Invalid time";
  }
}

export function LogsExplorer({
  sink,
  runtime,
  onTraceSelected,
}: {
  onTraceSelected?: (id: string) => void;
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
}) {
  const [filters, setFilters] = useState<LogFilters>(initialFilters);
  const [request, setRequest] = useState(() => searchRequest(initialFilters));
  const [validation, setValidation] = useState<string>();
  const results = useScopedQuery(["logs", sink.id, request], (signal) =>
    runtime.api.searchLogs(sink.id, request, { signal }),
  );
  const change = (field: keyof LogFilters, value: string) =>
    setFilters((previous) => ({ ...previous, [field]: value }));
  const submit = (event: FormEvent) => {
    event.preventDefault();
    setValidation(undefined);
    try {
      const next = searchRequest(filters);
      setRequest(next);
      // A repeat within the same millisecond can have the same cache key.
      if (JSON.stringify(next) === JSON.stringify(request))
        void results.refetch();
    } catch (error) {
      setValidation(
        error instanceof Error ? error.message : "Check the search filters.",
      );
    }
  };
  const data = results.data;
  return (
    <section className="panel log-explorer" aria-labelledby="logs-heading">
      <div className="section-heading">
        <h2 id="logs-heading">Explore logs</h2>
        <span className="hint">Committed logs · stored order</span>
      </div>
      <form className="log-filters" onSubmit={submit}>
        <Field label="Time window">
          <NativeSelect
            value={filters.minutes}
            onChange={(event) => change("minutes", event.target.value)}
          >
            <option value="15">Last 15 minutes</option>
            <option value="60">Last hour</option>
            <option value="360">Last 6 hours</option>
            <option value="1440">Last 24 hours</option>
          </NativeSelect>
        </Field>
        <Field label="Service name">
          <TextField
            value={filters.service}
            onChange={(event) => change("service", event.target.value)}
            placeholder="All services"
          />
        </Field>
        <Field label="Minimum severity">
          <NativeSelect
            value={filters.severity}
            onChange={(event) => change("severity", event.target.value)}
          >
            <option value="0">Any severity</option>
            <option value="1">Trace</option>
            <option value="5">Debug</option>
            <option value="9">Info</option>
            <option value="13">Warn</option>
            <option value="17">Error</option>
            <option value="21">Fatal</option>
          </NativeSelect>
        </Field>
        <Field label="Body contains">
          <TextField
            value={filters.body}
            onChange={(event) => change("body", event.target.value)}
            placeholder="Literal, case-sensitive text"
          />
        </Field>
        <Field label="Row limit">
          <TextField
            type="number"
            min={1}
            max={1000}
            step={1}
            value={filters.limit}
            onChange={(event) => change("limit", event.target.value)}
            required
          />
        </Field>
        <Button type="submit" variant="primary">
          Search logs
        </Button>
      </form>
      {validation ? (
        <Callout tone="error" title="Check search filters">
          {validation}
        </Callout>
      ) : null}
      <p className="query-window">
        Event time from {timestamp(request.startTimeUnixNano)} to{" "}
        {timestamp(request.endTimeUnixNano)} (exclusive). Service and body
        matching is case sensitive.
      </p>
      {results.isPending ? (
        <p role="status">Searching committed logs…</p>
      ) : results.isError ? (
        <Callout tone="error" title="Could not search logs">
          <p>{errorMessage(results.error)}</p>
          <Button onClick={() => void results.refetch()}>Retry search</Button>
        </Callout>
      ) : data ? (
        <>
          <div className="results-summary" role="status">
            {data.rows.length.toLocaleString()}{" "}
            {data.rows.length === 1 ? "row" : "rows"}
            {results.isFetching ? " · Refreshing…" : ""}
          </div>
          {data.truncation ? (
            <Callout title="Results are limited">
              {data.truncation === "rows"
                ? "The row limit was reached."
                : data.truncation === "response_bytes"
                  ? "The response size limit was reached."
                  : "A result bound was reached."}{" "}
              Narrow the time window or filters to inspect more of the matching
              logs.
            </Callout>
          ) : null}
          {data.order !== "stored" ? (
            <Callout title="Result ordering">
              The server reported an unrecognized ordering. No newest-first
              order is implied.
            </Callout>
          ) : null}
          {data.rows.length === 0 ? (
            <div className="empty-logs">
              <h3>No logs matched</h3>
              <p>
                Broaden the time window or filters, or check that your Collector
                is sending logs to this sink.
              </p>
            </div>
          ) : (
            <div className="log-table-scroll">
              <table className="log-table">
                <caption>
                  Rows use stored order from one committed snapshot. This is a
                  bounded search, not a live tail.
                </caption>
                <thead>
                  <tr>
                    <th scope="col">Event time (UTC)</th>
                    <th scope="col">Severity</th>
                    <th scope="col">Service</th>
                    <th scope="col">Body</th>
                  </tr>
                </thead>
                <tbody>
                  {data.rows.map((row, index) => (
                    <LogRow
                      key={`${data.versionId}:${index}`}
                      row={row}
                      onTraceSelected={onTraceSelected}
                    />
                  ))}
                </tbody>
              </table>
            </div>
          )}
          <details className="snapshot">
            <summary>Snapshot details</summary>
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
    </section>
  );
}
function LogRow({
  row,
  onTraceSelected,
}: {
  row: Objects.O11yLogRow;
  onTraceSelected?: (id: string) => void;
}) {
  return (
    <tr>
      <td className="log-time">{timestamp(row.timeUnixNano)}</td>
      <td>
        <span
          className={`severity ${row.severityNumber >= 17 ? "severity-error" : row.severityNumber >= 13 ? "severity-warn" : ""}`}
        >
          {row.severityText ||
            (row.severityNumber === 0
              ? "Unspecified"
              : String(row.severityNumber))}
        </span>
      </td>
      <td>{row.serviceName ?? <span className="muted">—</span>}</td>
      <td className="log-body">
        <div>
          {row.bodyText ?? <span className="muted">No string body</span>}
        </div>
        <details>
          <summary>Record details</summary>
          <dl>
            <dt>Observed</dt>
            <dd>{timestamp(row.observedTimeUnixNano)}</dd>
            <dt>Ingested</dt>
            <dd>{timestamp(row.ingestedAtUnixNano)}</dd>
            <dt>Severity number</dt>
            <dd>{row.severityNumber}</dd>
            {row.eventName ? (
              <>
                <dt>Event</dt>
                <dd>{row.eventName}</dd>
              </>
            ) : null}
            {row.traceId ? (
              <>
                <dt>Trace ID</dt>
                <dd>
                  {onTraceSelected &&
                  /^[0-9a-f]{32}$/i.test(row.traceId) &&
                  !/^0+$/.test(row.traceId) ? (
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() => onTraceSelected(row.traceId)}
                    >
                      Open trace {row.traceId}
                    </Button>
                  ) : (
                    row.traceId
                  )}
                </dd>
              </>
            ) : null}
            {row.spanId ? (
              <>
                <dt>Span ID</dt>
                <dd>{row.spanId}</dd>
              </>
            ) : null}
            <dt>Flags</dt>
            <dd>{row.flags}</dd>
          </dl>
        </details>
      </td>
    </tr>
  );
}
