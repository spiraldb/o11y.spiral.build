import {
  useContext,
  useEffect,
  useId,
  useRef,
  useState,
  type FormEvent,
} from "react";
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
import { LogOtlpDetails } from "./log-otlp.tsx";
import { bestLogTime } from "./log-time.ts";
import { validateResourceFilters } from "./log-resource-filters.ts";
import {
  exportLogView,
  importLogView,
  logViewDraft,
  MAX_LOG_VIEW_BYTES,
} from "./log-view.ts";
import {
  explicitQueryPolicy,
  ExplorationVisibility,
  useScopedQuery,
} from "./queries.ts";
import {
  correlationIds,
  type LogCorrelationSelection,
  type LogTimeWindow,
} from "./log-correlation.ts";
import "./logs-explorer.css";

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
  onManage,
  initialCorrelation,
  onCorrelationRetired,
}: {
  onTraceSelected?: (id: string) => void;
  onManage?: () => void;
  initialCorrelation?: LogCorrelationSelection;
  onCorrelationRetired?: () => void;
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
}) {
  const isVisible = useContext(ExplorationVisibility);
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
  const advancedFilters = useRef<HTMLDetailsElement>(null);
  const recordTrigger = useRef<HTMLButtonElement>(null);
  const recordHeading = useRef<HTMLHeadingElement>(null);
  const [selectedRecord, setSelectedRecord] = useState<
    Objects.O11yGetLogOtlpRequest & { invocation: string; index: number }
  >();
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
  const clearRecord = () => {
    recordTrigger.current = null;
    setSelectedRecord(undefined);
  };
  const changeResourceFilters = (
    resourceFilters: Objects.O11yLogResourceFilter[],
  ) => {
    importGeneration.current++;
    setViewMessage(undefined);
    onCorrelationRetired?.();
    setSelection(undefined);
    clearRecord();
    setValidation(undefined);
    setFilters((previous) => ({ ...previous, resourceFilters }));
  };
  const change = (field: keyof LogFilters, value: string) => {
    importGeneration.current++;
    setViewMessage(undefined);
    onCorrelationRetired?.();
    setSelection(undefined);
    clearRecord();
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
    clearRecord();
    setValidation(undefined);
    setTimeWindow(undefined);
    setFilters(initialFilters);
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    importGeneration.current++;
    setValidation(undefined);
    try {
      clearRecord();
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
    clearRecord();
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
      if (advancedFilters.current && countAdvancedFilters(draft.filters))
        advancedFilters.current.open = true;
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
  const inspectedIndex =
    selectedRecord &&
    selection?.invocation === selectedRecord.invocation &&
    data?.commitId === selectedRecord.commitId &&
    data.versionId === selectedRecord.versionId &&
    data.rows[selectedRecord.index]?.rowId === selectedRecord.rowId
      ? selectedRecord.index
      : undefined;
  const inspectedRow =
    inspectedIndex === undefined ? undefined : data?.rows[inspectedIndex];
  const advancedCount = countAdvancedFilters(filters);
  useEffect(() => {
    if (inspectedIndex !== undefined) recordHeading.current?.focus();
  }, [inspectedIndex, selectedRecord]);
  const closeRecord = () => {
    const trigger = recordTrigger.current;
    clearRecord();
    trigger?.focus();
  };
  return (
    <section
      className="signal-explorer log-explorer"
      aria-labelledby="logs-heading"
    >
      <div className="section-heading log-explorer-heading">
        <h2 id="logs-heading" ref={heading} tabIndex={-1}>
          Explore logs
        </h2>
        <span className="hint">Committed logs</span>
      </div>
      <form
        className="explorer-filters log-search-form"
        onSubmit={submit}
        noValidate
      >
        <div className="log-search-primary">
          <Field label="Body contains">
            <TextField
              value={filters.body}
              onChange={(event) => change("body", event.target.value)}
              placeholder="Literal message text"
              aria-description="Literal, case-sensitive text"
            />
          </Field>
          <Field label="Service name">
            <TextField
              aria-description="Exact and case sensitive. Whitespace is preserved."
              value={filters.service ?? ""}
              onChange={(event) => change("service", event.target.value)}
              placeholder={
                filters.service === ""
                  ? "Exact empty service name"
                  : "All services"
              }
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
          <Button type="submit" variant="primary">
            Search logs
          </Button>
        </div>
        <div className="log-search-tools">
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
          <details className="log-disclosure" ref={advancedFilters}>
            <summary>
              Advanced filters
              {advancedCount ? (
                <span className="log-filter-count">{advancedCount} active</span>
              ) : null}
            </summary>
            <div className="log-disclosure-content">
              <div className="log-advanced-grid">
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
              </div>
              <fieldset>
                <legend>Resource column filters</legend>
                <p className="hint">
                  Exact stored string equality; an empty value matches an empty
                  string, not null. All filters must match. Columns come from
                  the last search. Access and configuration are checked again
                  when searching.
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
            </div>
          </details>
          <details className="log-disclosure">
            <summary>Save or load view</summary>
            <div className="log-disclosure-content">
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
            </div>
          </details>
        </div>
      </form>
      <div
        className="explorer-results"
        role="region"
        aria-label="Log search output"
        tabIndex={0}
      >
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
            {windowBound(timeWindow.startTimeUnixNano)} to{" "}
            {windowBound(timeWindow.endTimeUnixNano)} (exclusive).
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
        {!selection ? (
          <p className="log-search-draft">Filters changed. Search logs to apply them.</p>
        ) : null}
        {!selection ? null : results.isPending ? (
          <p role="status">Searching committed logs…</p>
        ) : results.isError ? (
          <Callout tone="error" title="Could not search logs">
            <p>{errorMessage(results.error)}</p>
            <Button onClick={() => void results.refetch()}>Retry search</Button>
          </Callout>
        ) : data ? (
          <>
            <div className="log-result-status" role="status">
              <strong>
                {data.rows.length.toLocaleString()}{" "}
                {data.rows.length === 1 ? "row" : "rows"} returned
              </strong>
              <span>{compactLogWindow(selection.request)}</span>
              <span>Limit {selection.request.limit?.toLocaleString()}</span>
              {data.order === "stored" ? <span>Stored order</span> : null}
              {results.isFetching ? <span>Refreshing…</span> : null}
              {data.truncation ? (
                <span className="log-result-limit">
                  {data.truncation === "rows"
                    ? "The row limit was reached."
                    : data.truncation === "response_bytes"
                      ? "The response size limit was reached."
                      : "A result bound was reached."}{" "}
                  Narrow the window or filters.
                </span>
              ) : null}
            </div>
            {data.order !== "stored" ? (
              <Callout title="Result ordering">
                The server reported an unrecognized ordering. No newest-first
                order is implied.
              </Callout>
            ) : null}
            {data.rows.length === 0 ? (
              <div className="empty-logs">
                <h3>{data.truncation ? "No rows returned" : "No logs matched"}</h3>
                <p>
                  Broaden the time window or filters, or check that your Collector
                  is sending logs to this sink.
                </p>
                {onManage ? (
                  <Button type="button" size="sm" onClick={onManage}>
                    Open Collector setup
                  </Button>
                ) : null}
              </div>
            ) : (
              <div
                className="log-results"
                data-inspecting={inspectedRow !== undefined}
              >
                <div
                  className="log-table-scroll log-result-list"
                  role="region"
                  aria-label="Log results"
                  tabIndex={0}
                >
                  <table className="log-table log-result-table" role="table">
                    <caption>
                      {data.order === "stored"
                        ? "Rows use stored order from one committed snapshot."
                        : "Rows come from one committed snapshot."}
                    </caption>
                    <colgroup>
                      <col className="log-col-time" />
                      <col className="log-col-severity" />
                      <col className="log-col-service" />
                      <col />
                    </colgroup>
                    <thead role="rowgroup">
                      <tr role="row">
                        <th scope="col">Log time (UTC)</th>
                        <th scope="col">Severity</th>
                        <th scope="col">Service</th>
                        <th scope="col">Message</th>
                      </tr>
                    </thead>
                    <tbody role="rowgroup">
                      {data.rows.map((row, index) => (
                        <LogRow
                          key={`${selection.invocation}:${data.commitId}:${data.versionId}:${row.rowId}`}
                          row={row}
                          index={index}
                          isSelected={inspectedIndex === index}
                          onSelect={(trigger) => {
                            if (inspectedIndex === index) {
                              closeRecord();
                              return;
                            }
                            recordTrigger.current = trigger;
                            setSelectedRecord({
                              invocation: selection.invocation,
                              commitId: data.commitId,
                              versionId: data.versionId,
                              rowId: row.rowId,
                              index,
                            });
                          }}
                        />
                      ))}
                    </tbody>
                  </table>
                </div>
                {inspectedRow && inspectedIndex !== undefined ? (
                  <aside
                    className="log-record-inspector"
                    id="log-record-inspector"
                    aria-labelledby="log-record-heading"
                    onKeyDown={(event) => {
                      if (event.key === "Escape") {
                        event.stopPropagation();
                        closeRecord();
                      }
                    }}
                  >
                    <div className="log-inspector-heading">
                      <div>
                        <h3 id="log-record-heading" ref={recordHeading} tabIndex={-1}>
                          Record details
                        </h3>
                        <p className="hint">
                          Row {inspectedIndex + 1} of {data.rows.length} returned
                        </p>
                      </div>
                      <Button
                        size="sm"
                        variant="ghost"
                        aria-label="Close record details"
                        onClick={closeRecord}
                      >
                        Close
                      </Button>
                    </div>
                    {isVisible ? (
                      <LogRecordTabs
                        key={`${selection.invocation}:${data.commitId}:${data.versionId}:${inspectedRow.rowId}`}
                        runtime={runtime}
                        sinkId={sink.id}
                        invocation={selection.invocation}
                        snapshot={data}
                        row={inspectedRow}
                        onTraceSelected={onTraceSelected}
                      />
                    ) : null}
                  </aside>
                ) : null}
              </div>
            )}
            <details className="snapshot">
              <summary>Snapshot details</summary>
              <p className="hint">
                Log time uses event time when available, otherwise observed time,
                then ingestion time. Records with all three times unknown are
                outside time-window searches.
              </p>
              <dl>
                <dt>Start (inclusive)</dt>
                <dd>{windowBound(selection.request.startTimeUnixNano)}</dd>
                <dt>End (exclusive)</dt>
                <dd>{windowBound(selection.request.endTimeUnixNano)}</dd>
                <dt>Row limit</dt>
                <dd>{selection.request.limit}</dd>
                {selection.request.bodyContains != null ? (
                  <>
                    <dt>Body contains</dt>
                    <dd>{JSON.stringify(selection.request.bodyContains)}</dd>
                  </>
                ) : null}
                {selection.request.serviceName != null ? (
                  <>
                    <dt>Exact service</dt>
                    <dd>{JSON.stringify(selection.request.serviceName)}</dd>
                  </>
                ) : null}
                {selection.request.minimumSeverity ? (
                  <>
                    <dt>Minimum severity</dt>
                    <dd>{severityLabel(selection.request.minimumSeverity)}</dd>
                  </>
                ) : null}
                {selection.request.traceId ? (
                  <>
                    <dt>Trace ID</dt>
                    <dd>{selection.request.traceId}</dd>
                  </>
                ) : null}
                {selection.request.spanId ? (
                  <>
                    <dt>Span ID</dt>
                    <dd>{selection.request.spanId}</dd>
                  </>
                ) : null}
                {selection.request.resourceFilters?.map((filter) => (
                  <div key={filter.columnName} className="log-snapshot-filter">
                    <dt>{filter.columnName}</dt>
                    <dd>{JSON.stringify(filter.value)}</dd>
                  </div>
                ))}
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
      </div>
    </section>
  );
}
function windowBound(unixNano: string): string {
  return unixNano === "0"
    ? "1970-01-01T00:00:00.000000000Z"
    : timestamp(unixNano);
}

function compactLogWindow(window: LogTimeWindow): string {
  const start = windowBound(window.startTimeUnixNano);
  const end = windowBound(window.endTimeUnixNano);
  const sameDay = start.slice(0, 10) === end.slice(0, 10);
  const precision = start.slice(0, 19) === end.slice(0, 19) ? 29 : 19;
  const from = start.slice(0, precision).replace("T", " ");
  const to = sameDay
    ? end.slice(11, precision)
    : end.slice(0, precision).replace("T", " ");
  return `${from} – ${to} UTC`;
}

function countAdvancedFilters(filters: LogFilters): number {
  return (
    Number(Boolean(filters.traceId)) +
    Number(Boolean(filters.spanId)) +
    Number(filters.limit !== initialFilters.limit) +
    (filters.resourceFilters?.length ?? 0)
  );
}

function severityLabel(number: number): string {
  if (number < 0 || number > 24) return String(number);
  if (number >= 21) return "Fatal";
  if (number >= 17) return "Error";
  if (number >= 13) return "Warn";
  if (number >= 9) return "Info";
  if (number >= 5) return "Debug";
  if (number >= 1) return "Trace";
  return "Unspecified";
}

function LogRow({
  row,
  index,
  isSelected,
  onSelect,
}: {
  row: Objects.O11yLogRow;
  index: number;
  isSelected: boolean;
  onSelect: (trigger: HTMLButtonElement) => void;
}) {
  const time = bestLogTime(row);
  return (
    <tr role="row" data-selected={isSelected}>
      <td className="log-time" role="cell">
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
      <td role="cell">
        <LogSeverity row={row} />
      </td>
      <td className="log-service" role="cell">
        <span className="log-message-preview">
          {row.serviceName === "" ? (
            <span className="muted">Empty string</span>
          ) : (
            row.serviceName ?? <span className="muted">—</span>
          )}
        </span>
      </td>
      <td className="log-body" role="cell">
        <button
          type="button"
          className="log-record-trigger"
          aria-expanded={isSelected}
          aria-controls={isSelected ? "log-record-inspector" : undefined}
          onClick={(event) => onSelect(event.currentTarget)}
        >
          <span className="log-sr-only">Inspect log row {index + 1}: </span>
          <span className="log-message-preview">
            <LogMessage text={row.bodyText} />
          </span>
          <span aria-hidden="true" className="log-record-arrow">›</span>
        </button>
      </td>
    </tr>
  );
}

function LogMessage({ text }: { text?: string | null }) {
  if (text == null) return <span className="muted">No string body</span>;
  if (text === "") return <span className="muted">Empty string</span>;
  return text;
}

function LogSeverity({ row }: { row: Objects.O11yLogRow }) {
  return (
    <span
      className="log-severity"
      data-level={severityLabel(row.severityNumber).toLowerCase()}
    >
      <span>{row.severityText || severityLabel(row.severityNumber)}</span>
    </span>
  );
}

const recordTabs = ["Summary", "OTLP"] as const;

function LogRecordTabs({
  runtime,
  sinkId,
  invocation,
  snapshot,
  row,
  onTraceSelected,
}: {
  runtime: BrowserRuntime;
  sinkId: string;
  invocation: string;
  snapshot: Objects.O11ySearchLogsResponse;
  row: Objects.O11yLogRow;
  onTraceSelected?: (id: string) => void;
}) {
  const [tab, setTab] = useState<(typeof recordTabs)[number]>("Summary");
  const id = useId();
  return (
    <>
      <div
        className="log-record-tabs"
        role="tablist"
        aria-label="Record details"
        onKeyDown={(event) => {
          const tabs = [...event.currentTarget.querySelectorAll("button")];
          const focused = tabs.findIndex((button) => button === event.target);
          let next: HTMLButtonElement | undefined;
          switch (event.key) {
            case "Home":
              next = tabs[0];
              break;
            case "End":
              next = tabs.at(-1);
              break;
            case "ArrowLeft":
            case "ArrowRight":
              next = tabs[(focused + 1) % tabs.length];
              break;
          }
          if (next) {
            event.preventDefault();
            next.focus();
          }
        }}
      >
        {recordTabs.map((name) => (
          <Button
            key={name}
            type="button"
            role="tab"
            id={`${id}-${name}-tab`}
            aria-selected={tab === name}
            aria-controls={`${id}-${name}-panel`}
            tabIndex={tab === name ? 0 : -1}
            variant={tab === name ? "secondary" : "ghost"}
            size="sm"
            onClick={() => setTab(name)}
          >
            {name}
          </Button>
        ))}
      </div>
      <div
        id={`${id}-Summary-panel`}
        role="tabpanel"
        aria-labelledby={`${id}-Summary-tab`}
        hidden={tab !== "Summary"}
        tabIndex={0}
      >
        <LogRecordDetails
          row={row}
          resourceColumns={snapshot.resourceColumns}
          onTraceSelected={onTraceSelected}
        />
      </div>
      <div
        id={`${id}-OTLP-panel`}
        role="tabpanel"
        aria-labelledby={`${id}-OTLP-tab`}
        hidden={tab !== "OTLP"}
        tabIndex={0}
      >
        {tab === "OTLP" ? (
          <LogOtlpDetails
            runtime={runtime}
            sinkId={sinkId}
            invocation={invocation}
            locator={{
              commitId: snapshot.commitId,
              versionId: snapshot.versionId,
              rowId: row.rowId,
            }}
          />
        ) : null}
      </div>
    </>
  );
}

function LogRecordDetails({
  row,
  onTraceSelected,
  resourceColumns,
}: {
  row: Objects.O11yLogRow;
  resourceColumns: Objects.O11yLogResourceColumn[];
  onTraceSelected?: (id: string) => void;
}) {
  return (
    <>
      <div className="log-record-context">
        <LogSeverity row={row} />
        {row.serviceName != null ? (
          <span>
            Service <code>{JSON.stringify(row.serviceName)}</code>
          </span>
        ) : null}
      </div>
      <h4>Message</h4>
      <p className="log-record-message">
        <LogMessage text={row.bodyText} />
      </p>
      {onTraceSelected &&
      /^[0-9a-f]{32}$/i.test(row.traceId) &&
      !/^0+$/.test(row.traceId) ? (
        <Button
          className="log-trace-action"
          size="sm"
          variant="secondary"
          aria-label={`Open trace ${row.traceId}`}
          onClick={() => onTraceSelected(row.traceId)}
        >
          Open trace
        </Button>
      ) : null}
      <h4>Record fields</h4>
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
            <dd>{row.traceId}</dd>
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
    </>
  );
}
