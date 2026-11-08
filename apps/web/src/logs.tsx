import { useEffect, useRef, useState, type FormEvent } from "react";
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
import { bestLogTime } from "./log-time.ts";
import { validateResourceFilters } from "./log-resource-filters.ts";
import {
  exportLogView,
  importLogView,
  logViewDraft,
  MAX_LOG_VIEW_BYTES,
} from "./log-view.ts";
import { explicitQueryPolicy, useScopedQuery } from "./queries.ts";
import {
  correlationIds,
  type LogCorrelationSelection,
  type LogTimeWindow,
} from "./log-correlation.ts";

export interface LogFilters {
  minutes: string;
  service: string | undefined;
  traceId?: string;
  spanId?: string;
  severity: string;
  body: string;
  limit: string;
  resourceFilters?: Objects.O11yLogResourceFilter[];
}
export const initialFilters: LogFilters = {
  minutes: "60",
  service: undefined,
  traceId: "",
  spanId: "",
  severity: "0",
  body: "",
  limit: "100",
};

export function searchRequest(
  filters: LogFilters,
  now = Date.now(),
  timeWindow?: LogTimeWindow,
): Objects.O11ySearchLogsRequest {
  const limit = Number(filters.limit);
  if (!Number.isInteger(limit) || limit < 1 || limit > 1000)
    throw new Error("Choose a row limit from 1 to 1,000.");
  const minutes = Number(filters.minutes);
  if (
    !timeWindow &&
    (![15, 60, 360, 1440].includes(minutes) ||
      !Number.isSafeInteger(now) ||
      now < minutes * 60_000)
  )
    throw new Error("Choose a supported time window.");
  const minimumSeverity = Number(filters.severity);
  if (![0, 1, 5, 9, 13, 17, 21].includes(minimumSeverity))
    throw new Error("Choose a supported minimum severity.");
  const ids = correlationIds(filters.traceId ?? "", filters.spanId ?? "");
  validateResourceFilters(filters.resourceFilters ?? []);
  for (const value of [filters.service, filters.body]) {
    if (value !== undefined && new TextEncoder().encode(value).length > 1024)
      throw new Error("Service and body filters must fit 1,024 UTF-8 bytes.");
  }
  const bounds = timeWindow ?? {
    startTimeUnixNano: (BigInt(now - minutes * 60_000) * 1_000_000n).toString(),
    endTimeUnixNano: (BigInt(now) * 1_000_000n).toString(),
  };
  const max = (1n << 64n) - 1n;
  if (
    ![bounds.startTimeUnixNano, bounds.endTimeUnixNano].every(
      (value) => value.length <= 20 && /^\d+$/.test(value),
    ) ||
    BigInt(bounds.startTimeUnixNano) >= BigInt(bounds.endTimeUnixNano) ||
    BigInt(bounds.endTimeUnixNano) > max
  )
    throw new Error(
      "The correlation window must be a nonempty supported uint64 time range.",
    );
  return {
    ...bounds,
    serviceName: filters.service,
    minimumSeverity: minimumSeverity || undefined,
    bodyContains: filters.body || undefined,
    ...(ids.traceId ? { traceId: ids.traceId } : {}),
    ...(ids.spanId ? { spanId: ids.spanId } : {}),
    limit,
    ...(filters.resourceFilters?.length
      ? { resourceFilters: filters.resourceFilters }
      : {}),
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
  initialCorrelation,
  onCorrelationRetired,
}: {
  onTraceSelected?: (id: string) => void;
  initialCorrelation?: LogCorrelationSelection;
  onCorrelationRetired?: () => void;
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
}) {
  const [filters, setFilters] = useState<LogFilters>(() =>
    initialCorrelation
      ? {
          ...initialFilters,
          traceId: initialCorrelation.traceId,
          spanId: initialCorrelation.spanId ?? "",
          service: initialCorrelation.serviceName,
        }
      : initialFilters,
  );
  const [timeWindow, setTimeWindow] = useState<LogTimeWindow | undefined>(() =>
    initialCorrelation
      ? {
          startTimeUnixNano: initialCorrelation.startTimeUnixNano,
          endTimeUnixNano: initialCorrelation.endTimeUnixNano,
        }
      : undefined,
  );
  const [selection, setSelection] = useState<
    { request: Objects.O11ySearchLogsRequest; invocation: string } | undefined
  >(() => ({
    request: searchRequest(filters, Date.now(), timeWindow),
    invocation: initialCorrelation?.invocation ?? crypto.randomUUID(),
  }));
  const [correlationNotes, setCorrelationNotes] = useState(
    initialCorrelation?.notes ?? [],
  );
  const [windowContext, setWindowContext] = useState<"correlation" | "import">(
    "correlation",
  );
  const [viewMessage, setViewMessage] = useState<string>();
  const [viewError, setViewError] = useState<string>();
  const importGeneration = useRef(0);
  useEffect(
    () => () => {
      importGeneration.current++;
    },
    [],
  );
  const [resourceColumns, setResourceColumns] = useState<
    Objects.O11yLogResourceColumn[]
  >([]);
  const [validation, setValidation] = useState<string>();
  const results = useScopedQuery(
    ["logs", sink.id, selection],
    (signal) => runtime.api.searchLogs(sink.id, selection!.request, { signal }),
    selection !== undefined,
    explicitQueryPolicy,
  );
  // Definitions are editing hints from the last successful search, not query authority.
  useEffect(() => {
    if (selection && results.isSuccess)
      setResourceColumns(results.data.resourceColumns);
  }, [results.data, results.isSuccess, selection]);
  const changeResourceFilters = (
    resourceFilters: Objects.O11yLogResourceFilter[],
  ) => {
    importGeneration.current++;
    setViewMessage(undefined);
    onCorrelationRetired?.();
    setSelection(undefined);
    setValidation(undefined);
    setFilters((previous) => ({ ...previous, resourceFilters }));
  };
  const change = (field: keyof LogFilters, value: string) => {
    importGeneration.current++;
    setViewMessage(undefined);
    onCorrelationRetired?.();
    setSelection(undefined);
    setValidation(undefined);
    if (field === "minutes") setTimeWindow(undefined);
    setFilters((previous) => ({
      ...previous,
      [field]: field === "service" ? value || undefined : value,
    }));
  };
  const clearCorrelation = () => {
    importGeneration.current++;
    setViewMessage(undefined);
    onCorrelationRetired?.();
    setSelection(undefined);
    setValidation(undefined);
    setTimeWindow(undefined);
    setFilters(initialFilters);
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    importGeneration.current++;
    setValidation(undefined);
    try {
      setSelection({
        request: searchRequest(filters, Date.now(), timeWindow),
        invocation: crypto.randomUUID(),
      });
    } catch (error) {
      setValidation(
        error instanceof Error ? error.message : "Check the search filters.",
      );
    }
  };
  const exportView = () => {
    setViewError(undefined);
    try {
      const json = exportLogView(sink.id, filters, timeWindow);
      const url = URL.createObjectURL(
        new Blob([json], { type: "application/json" }),
      );
      const link = document.createElement("a");
      link.href = url;
      link.download = `o11y-log-view-${sink.id}.json`;
      document.body.append(link);
      link.click();
      link.remove();
      setTimeout(() => URL.revokeObjectURL(url), 0);
    } catch (error) {
      setViewError(
        error instanceof Error ? error.message : "Could not export this view.",
      );
    }
  };
  const importView = async (file: File) => {
    const generation = ++importGeneration.current;
    onCorrelationRetired?.();
    setSelection(undefined);
    setValidation(undefined);
    setViewError(undefined);
    setViewMessage(undefined);
    try {
      if (file.size > MAX_LOG_VIEW_BYTES)
        throw new Error("Log view files must be 128 KiB or smaller.");
      const json = await file.text();
      if (generation !== importGeneration.current) return;
      const draft = logViewDraft(importLogView(json, sink.id));
      setFilters(draft.filters);
      setTimeWindow(draft.timeWindow);
      setWindowContext("import");
      setCorrelationNotes([]);
      setViewMessage(
        "View imported. Review the filters, then Search logs to run it.",
      );
    } catch (error) {
      if (generation === importGeneration.current)
        setViewError(
          error instanceof Error
            ? error.message
            : "Could not read this log view file.",
        );
    }
  };
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    if (initialCorrelation) {
      heading.current?.focus();
      heading.current?.scrollIntoView({ block: "start" });
    }
  }, [initialCorrelation?.invocation]);
  const data = results.data;
  return (
    <section className="panel log-explorer" aria-labelledby="logs-heading">
      <div className="section-heading">
        <h2 id="logs-heading" ref={heading} tabIndex={-1}>
          Explore logs
        </h2>
        <span className="hint">Committed logs · stored order</span>
      </div>
      <details>
        <summary>Save or load view</summary>
        <p>
          Save this sink and its search settings, without records or
          credentials. Relative windows are reevaluated when you Search logs;
          fixed windows keep their exact bounds.
        </p>
        <Button type="button" variant="ghost" onClick={exportView}>
          Export view
        </Button>
        <Field
          label="Import view"
          hint="JSON, up to 128 KiB. Select the matching sink first. Import fills the form without searching."
        >
          <TextField
            type="file"
            accept="application/json,.json"
            onChange={(event) => {
              const file = event.target.files?.[0];
              event.target.value = "";
              if (file) void importView(file);
            }}
          />
        </Field>
        {viewError ? (
          <Callout tone="error" title="Could not load or save view">
            {viewError}
          </Callout>
        ) : null}
        {viewMessage ? <p role="status">{viewMessage}</p> : null}
      </details>
      <form className="log-filters" onSubmit={submit}>
        <Field label="Time window">
          <NativeSelect
            value={timeWindow ? "correlation" : filters.minutes}
            onChange={(event) => change("minutes", event.target.value)}
          >
            {timeWindow ? (
              <option value="correlation">
                {windowContext === "import"
                  ? "Imported fixed window"
                  : "From selected trace or span"}
              </option>
            ) : null}
            <option value="15">Last 15 minutes</option>
            <option value="60">Last hour</option>
            <option value="360">Last 6 hours</option>
            <option value="1440">Last 24 hours</option>
          </NativeSelect>
        </Field>
        <Field
          label="Service name"
          hint={
            filters.service === ""
              ? "Exact empty service name is selected."
              : "Exact and case sensitive; whitespace is preserved."
          }
        >
          <TextField
            value={filters.service ?? ""}
            onChange={(event) => change("service", event.target.value)}
            placeholder={
              filters.service === ""
                ? "Exact empty service name"
                : "All services"
            }
          />
        </Field>
        {filters.service === "" ? (
          <Button
            type="button"
            variant="ghost"
            size="sm"
            onClick={() => change("service", "")}
          >
            Use all services
          </Button>
        ) : null}
        <Field
          label="Log trace ID"
          hint="Optional exact trace ID: 32 hexadecimal characters."
        >
          <TextField
            mono
            value={filters.traceId ?? ""}
            onChange={(event) => change("traceId", event.target.value)}
            placeholder="All traces"
          />
        </Field>
        <Field
          label="Log span ID"
          hint="Optional exact span ID: 16 hexadecimal characters; requires a trace ID."
        >
          <TextField
            mono
            value={filters.spanId ?? ""}
            onChange={(event) => change("spanId", event.target.value)}
            placeholder="All spans"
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
        <fieldset>
          <legend>Resource column filters</legend>
          <p className="hint">
            Exact stored string equality; an empty value matches an empty
            string, not null. All filters must match. Columns come from the last
            search; access and configuration are checked again when searching.
          </p>
          {(filters.resourceFilters ?? []).map((filter, index) => (
            <div key={index} className="inline-actions">
              <Field label={`Resource column ${index + 1}`}>
                <NativeSelect
                  value={filter.columnName}
                  onChange={(event) =>
                    changeResourceFilters(
                      (filters.resourceFilters ?? []).map((value, position) =>
                        position === index
                          ? { ...value, columnName: event.target.value }
                          : value,
                      ),
                    )
                  }
                >
                  {!resourceColumns.some(
                    (column) => column.columnName === filter.columnName,
                  ) ? (
                    <option value={filter.columnName}>
                      {filter.columnName || "Choose a column"} (not in last
                      search)
                    </option>
                  ) : null}
                  {resourceColumns.map((column) => (
                    <option key={column.columnName} value={column.columnName}>
                      {column.columnName} ·{" "}
                      {JSON.stringify(column.attributeKey)}
                    </option>
                  ))}
                </NativeSelect>
              </Field>
              <Field
                label={`Exact resource value ${index + 1}`}
                hint="Empty and whitespace strings are exact values."
              >
                <TextField
                  value={filter.value}
                  onChange={(event) =>
                    changeResourceFilters(
                      (filters.resourceFilters ?? []).map((value, position) =>
                        position === index
                          ? { ...value, value: event.target.value }
                          : value,
                      ),
                    )
                  }
                />
              </Field>
              <Button
                type="button"
                variant="ghost"
                onClick={() =>
                  changeResourceFilters(
                    (filters.resourceFilters ?? []).filter(
                      (_value, position) => position !== index,
                    ),
                  )
                }
              >
                Remove resource filter {index + 1}
              </Button>
            </div>
          ))}
          <Button
            type="button"
            variant="ghost"
            disabled={
              (filters.resourceFilters?.length ?? 0) >= 16 ||
              !resourceColumns.some(
                (column) =>
                  !filters.resourceFilters?.some(
                    (filter) => filter.columnName === column.columnName,
                  ),
              )
            }
            onClick={() => {
              const next = resourceColumns.find(
                (column) =>
                  !filters.resourceFilters?.some(
                    (filter) => filter.columnName === column.columnName,
                  ),
              );
              if (next)
                changeResourceFilters([
                  ...(filters.resourceFilters ?? []),
                  { columnName: next.columnName, value: "" },
                ]);
            }}
          >
            Add resource filter
          </Button>
          {!resourceColumns.length ? (
            <p className="hint">
              No configured resource columns in the last search response.
              Imported filters remain editable and will be checked by the
              service.
            </p>
          ) : null}
        </fieldset>
        <Button type="submit" variant="primary">
          Search logs
        </Button>
      </form>
      {validation ? (
        <Callout tone="error" title="Check search filters">
          {validation}
        </Callout>
      ) : null}
      {timeWindow ? (
        <Callout
          title={
            windowContext === "import"
              ? "Imported time window"
              : "Correlation time window"
          }
        >
          Log time from{" "}
          {timeWindow.startTimeUnixNano === "0"
            ? "1970-01-01T00:00:00.000000000Z"
            : timestamp(timeWindow.startTimeUnixNano)}{" "}
          to {timestamp(timeWindow.endTimeUnixNano)} (exclusive).
          {windowContext === "correlation"
            ? " One minute of padding is included where supported."
            : " These are the saved fixed bounds."}
          {correlationNotes.map((note, index) => (
            <p key={index}>{note}</p>
          ))}
          <details>
            <summary>Exact time bounds</summary>
            <dl>
              <dt>Start nanoseconds</dt>
              <dd>{timeWindow.startTimeUnixNano}</dd>
              <dt>Exclusive end nanoseconds</dt>
              <dd>{timeWindow.endTimeUnixNano}</dd>
            </dl>
          </details>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            onClick={clearCorrelation}
          >
            {windowContext === "import"
              ? "Clear imported window and use presets"
              : "Clear correlation and use presets"}
          </Button>
        </Callout>
      ) : null}
      {selection ? (
        <p className="query-window">
          Log time from{" "}
          {selection.request.startTimeUnixNano === "0"
            ? "1970-01-01T00:00:00.000000000Z"
            : timestamp(selection.request.startTimeUnixNano)}{" "}
          to {timestamp(selection.request.endTimeUnixNano)} (exclusive). Service
          and body matching is case sensitive.
        </p>
      ) : (
        <p>Filters changed. Search logs to apply them.</p>
      )}
      <p className="hint">
        Log time uses event time when available, otherwise observed time, then
        ingestion time. Records with all three times unknown are outside
        time-window searches.
      </p>
      {!selection ? null : results.isPending ? (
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
                    <th scope="col">Log time (UTC)</th>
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
                      resourceColumns={data.resourceColumns}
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
              <dt>Selected configuration revision</dt>
              <dd>{data.sinkRevision}</dd>
              <dt>Resource column definitions</dt>
              <dd>
                {data.resourceColumns.length ? (
                  <ul>
                    {data.resourceColumns.map((column) => (
                      <li key={column.columnName}>
                        {column.columnName}:{" "}
                        <code style={{ whiteSpace: "pre-wrap" }}>
                          {JSON.stringify(column.attributeKey)}
                        </code>
                      </li>
                    ))}
                  </ul>
                ) : (
                  "None"
                )}
              </dd>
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
  resourceColumns,
}: {
  row: Objects.O11yLogRow;
  resourceColumns: Objects.O11yLogResourceColumn[];
  onTraceSelected?: (id: string) => void;
}) {
  const time = bestLogTime(row);
  return (
    <tr>
      <td className="log-time">
        <div>
          {time.kind === "known"
            ? timestamp(time.unixNano)
            : time.kind === "unknown"
              ? "Unknown time"
              : "Invalid time"}
        </div>
        {time.kind !== "unknown" ? (
          <span className="hint">{time.source}</span>
        ) : null}
      </td>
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
            <dt>Event time</dt>
            <dd>
              {timestamp(row.timeUnixNano)} · {row.timeUnixNano} ns
            </dd>
            <dt>Observed time</dt>
            <dd>
              {timestamp(row.observedTimeUnixNano)} · {row.observedTimeUnixNano}{" "}
              ns
            </dd>
            <dt>Ingested time</dt>
            <dd>
              {timestamp(row.ingestedAtUnixNano)} · {row.ingestedAtUnixNano} ns
            </dd>
            <dt>Record sink revision</dt>
            <dd>{row.sinkRevision}</dd>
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
        {resourceColumns.length ? (
          <details>
            <summary>Native resource values</summary>
            <p className="hint">
              Stored native values at this snapshot. Null can reflect a
              missing/non-string attribute, an earlier revision or unfilled
              data; it does not establish backfill coverage. Existing adopted
              columns can contain older values unrelated to the current
              definition.
            </p>
            <dl>
              {resourceColumns.map((column) => (
                <div key={column.columnName}>
                  <dt>{column.columnName}</dt>
                  <dd>
                    <code style={{ whiteSpace: "pre-wrap" }}>
                      {Object.hasOwn(row.resourceValues, column.columnName)
                        ? row.resourceValues[column.columnName] === null
                          ? "null"
                          : JSON.stringify(
                              row.resourceValues[column.columnName],
                            )
                        : "Value not returned"}
                    </code>
                  </dd>
                </div>
              ))}
            </dl>
          </details>
        ) : null}
      </td>
    </tr>
  );
}
