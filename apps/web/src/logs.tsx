import {
  useContext,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type FormEvent,
} from "react";
import type { Objects } from "@o11y/api";
import {
  Button,
  Callout,
  Field,
  FileInput,
  NativeSelect,
  SegmentedControl,
  Skeleton,
  TextField,
  Toolbar,
  ToolbarSpacer,
  VisuallyHidden,
} from "@spiraldb/react/controls";

import {
  LogSeverity,
  LogTable,
  severityLabel,
  type LogLines,
} from "./log-table.tsx";
import { LogFacets, LogVolume } from "./log-summary.tsx";
import { QueryField, TimeRange, type QueryDraft, type QueryToken } from "./query-bar.tsx";
import { Icon } from "@spiraldb/appkit";
import { ExplorerActions } from "./shell.tsx";

import { useSinkQueries } from "./sink-queries.ts";
import type { BrowserRuntime } from "./auth.ts";
import { errorMessage, isAccessDenied } from "./errors.ts";
import { LogRecordPanel, type AttributeActions, type FilterSeed } from "./log-otlp.tsx";
import { InspectorResizeHandle, useInspectorWidth } from "./inspector-resize.tsx";
import { timestamp } from "./log-time.ts";
import { MAX_LOG_SEARCH_ROWS } from "./log-search-limits.ts";
import { validateResourceFilters } from "./log-resource-filters.ts";
import {
  attributeLabel,
  literalText,
  sameAttribute,
  validateAttributes,
  type LiteralType,
  OPERATOR_SYMBOLS,
  literalInput,
  operatorsFor,
  parseLiteral,
  sameFilter,
} from "./log-attributes.ts";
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
  useKept,
} from "./queries.ts";
import { usePendingIndicator } from "./pending.ts";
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
  attributeFilters?: Objects.O11yLogAttributeFilter[];
  attributeColumns?: Objects.O11yLogAttributeRef[];
}

interface LogSelection {
  request: Objects.O11ySearchLogsRequest;
  invocation: string;
}
/** Pause after typing before the edit runs as a search. */
const TYPING_DELAY_MS = 400;

export const initialFilters: LogFilters = {
  minutes: "60",
  service: undefined,
  traceId: "",
  spanId: "",
  severity: "0",
  body: "",
  limit: String(MAX_LOG_SEARCH_ROWS),
};

export function searchRequest(
  filters: LogFilters,
  now = Date.now(),
  timeWindow?: LogTimeWindow,
): Objects.O11ySearchLogsRequest {
  const limit = Number(filters.limit);
  if (!Number.isInteger(limit) || limit < 1 || limit > MAX_LOG_SEARCH_ROWS)
    throw new Error(
      `Choose a row limit from 1 to ${MAX_LOG_SEARCH_ROWS.toLocaleString("en-US")}.`,
    );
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
  validateAttributes(filters.attributeColumns ?? [], filters.attributeFilters ?? []);
  for (const value of [filters.service, filters.body]) {
    if (value !== undefined && new TextEncoder().encode(value).length > 1024)
      throw new Error("Service and body filters must fit 1,024 UTF-8 bytes.");
  }
  const { startTimeUnixNano, endTimeUnixNano } = timeWindow ?? {
    startTimeUnixNano: (BigInt(now - minutes * 60_000) * 1_000_000n).toString(),
    endTimeUnixNano: (BigInt(now) * 1_000_000n).toString(),
  };
  const max = (1n << 64n) - 1n;
  if (
    ![startTimeUnixNano, endTimeUnixNano].every(
      (value) => value.length <= 20 && /^\d+$/.test(value),
    ) ||
    BigInt(startTimeUnixNano) >= BigInt(endTimeUnixNano) ||
    BigInt(endTimeUnixNano) > max
  )
    throw new Error(
      "The correlation window must be a nonempty supported uint64 time range.",
    );
  return {
    startTimeUnixNano,
    endTimeUnixNano,
    serviceName: filters.service,
    minimumSeverity: minimumSeverity || undefined,
    bodyContains: filters.body || undefined,
    ...(ids.traceId ? { traceId: ids.traceId } : {}),
    ...(ids.spanId ? { spanId: ids.spanId } : {}),
    limit,
    ...(filters.resourceFilters?.length
      ? { resourceFilters: filters.resourceFilters }
      : {}),
    ...(filters.attributeFilters?.length
      ? { attributeFilters: filters.attributeFilters }
      : {}),
    ...(filters.attributeColumns?.length
      ? { attributeColumns: filters.attributeColumns }
      : {}),
  };
}

export { timestamp };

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
  const queries = useSinkQueries(runtime);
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
  const [selection, setSelection] = useState<LogSelection | undefined>(() => ({
    request: searchRequest(filters, Date.now(), timeWindow),
    invocation: initialCorrelation?.invocation ?? crypto.randomUUID(),
  }));
  const [correlationNotes, setCorrelationNotes] = useState(
    initialCorrelation?.notes ?? [],
  );
  const [windowContext, setWindowContext] = useState<"correlation" | "import" | "zoom">(
    "correlation",
  );
  const [viewMessage, setViewMessage] = useState<string>();
  const [viewError, setViewError] = useState<string>();
  const importGeneration = useRef(0);
  const advancedFilters = useRef<HTMLDetailsElement>(null);
  const formId = useId();
  const importViewId = useId();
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
  /** The record to reopen once a search re-run for an attribute change returns. */
  const followRowId = useRef<string>(undefined);
  const [draft, setDraft] = useState<{
    seed: FilterSeed;
    operator: string;
    text: string;
    error?: string;
  }>();
  const [resourceColumns, setResourceColumns] = useState<
    Objects.O11yLogResourceColumn[]
  >([]);
  const [validation, setValidation] = useState<string>();
  const [autoSearch, setAutoSearch] = useState<{ delay: number; window?: LogTimeWindow }>();
  // Successive edits refine the displayed interval, even while the next search is debounced.
  const editWindow = selection?.request ?? autoSearch?.window ?? timeWindow;
  useEffect(() => {
    if (autoSearch === undefined) return;
    const timer = setTimeout(() => {
      setAutoSearch(undefined);
      try {
        setSelection({
          request: searchRequest(filters, Date.now(), autoSearch.window ?? timeWindow),
          invocation: crypto.randomUUID(),
        });
      } catch (error) {
        setValidation(
          error instanceof Error ? error.message : "Check the search filters.",
        );
      }
    }, autoSearch.delay);
    return () => clearTimeout(timer);
  }, [filters, timeWindow, autoSearch]);
  const results = useScopedQuery(
    ["logs", sink.id, selection],
    (signal) => queries.searchLogs(sink.id, selection!.request, { signal }),
    selection !== undefined,
    explicitQueryPolicy,
  );
  // Definitions are editing hints from the last successful search, not query authority.
  useEffect(() => {
    if (selection && results.isSuccess)
      setResourceColumns(results.data.resourceColumns);
  }, [results.data, results.isSuccess, selection]);
  // Keep the inspected record open across the re-run an attribute column or filter causes.
  useEffect(() => {
    const rowId = followRowId.current;
    if (!selection || !results.isSuccess || rowId === undefined) return;
    followRowId.current = undefined;
    const index = results.data.rows.findIndex((row) => row.rowId === rowId);
    if (index < 0) return;
    setSelectedRecord({
      invocation: selection.invocation,
      commitId: results.data.commitId,
      versionId: results.data.versionId,
      rowId,
      index,
    });
  }, [results.data, results.isSuccess, selection]);
  const clearRecord = () => {
    recordTrigger.current = null;
    setSelectedRecord(undefined);
  };
  const changeResourceFilters = (
    resourceFilters: Objects.O11yLogResourceFilter[],
    delay = TYPING_DELAY_MS,
  ) => {
    importGeneration.current++;
    setViewMessage(undefined);
    onCorrelationRetired?.();
    // An edit retires the current read at once; the new search runs after the delay.
    setSelection(undefined);
    setAutoSearch({ delay, window: editWindow });
    clearRecord();
    setValidation(undefined);
    setFilters((previous) => ({ ...previous, resourceFilters }));
  };
  /**
   * Changes made from the record inspector apply at once and keep the inspected record open:
   * attribute columns and filters, and the trace/span filters.
   */
  const changeAttributes = (
    next: Partial<
      Pick<LogFilters, "attributeColumns" | "attributeFilters" | "traceId" | "spanId">
    >,
  ): boolean => {
    const merged = { ...filters, ...next };
    try {
      validateAttributes(merged.attributeColumns ?? [], merged.attributeFilters ?? []);
    } catch (error) {
      setValidation(error instanceof Error ? error.message : "Check the attributes.");
      return false;
    }
    importGeneration.current++;
    setViewMessage(undefined);
    onCorrelationRetired?.();
    followRowId.current = inspectedRow?.rowId;
    setSelection(undefined);
    setAutoSearch({ delay: 0, window: editWindow });
    setSelectedRecord(undefined);
    setValidation(undefined);
    setFilters(merged);
    return true;
  };
  const attributeActions: AttributeActions = {
    columns: filters.attributeColumns ?? [],
    toggleColumn: (attribute) => {
      const columns = filters.attributeColumns ?? [];
      changeAttributes({
        attributeColumns: columns.some((column) => sameAttribute(column, attribute))
          ? columns.filter((column) => !sameAttribute(column, attribute))
          : [...columns, attribute],
      });
    },
    startFilter: (seed) =>
      setDraft(
        seed.kind === "attribute"
          ? {
              seed,
              operator: seed.operator ?? "eq",
              text: literalInput(seed.literal),
            }
          : { seed, operator: "eq", text: seed.spanId ?? seed.traceId },
      ),
  };
  /** Apply the draft when it parses; otherwise keep it open with the reason. */
  const applyDraft = () => {
    if (!draft) return;
    const { seed, operator, text } = draft;
    if (seed.kind === "correlation") {
      try {
        const ids = seed.spanId
          ? correlationIds(seed.traceId, text)
          : correlationIds(text, "");
        if (!ids.traceId) throw new Error("Enter a trace ID.");
        if (changeAttributes({ traceId: ids.traceId, spanId: ids.spanId ?? "" }))
          setDraft(undefined);
      } catch (error) {
        setDraft({ ...draft, error: error instanceof Error ? error.message : String(error) });
      }
      return;
    }
    const type = seed.literal.type as LiteralType;
    const value = parseLiteral(type, text);
    if (!value) {
      setDraft({ ...draft, error: `Enter a valid ${type === "bool" ? "true or false" : type} value.` });
      return;
    }
    const filter = {
      attribute: seed.attribute,
      operator: operator as Objects.O11yLogAttributeOperator,
      value,
    };
    const others = (filters.attributeFilters ?? []).filter(
      (_value, index) => index !== seed.replaces,
    );
    if (
      changeAttributes({
        attributeFilters: others.some((other) => sameFilter(other, filter))
          ? others
          : [...others, filter],
      })
    )
      setDraft(undefined);
  };
  const queryDraft: QueryDraft | undefined = draft
    ? {
        name:
          draft.seed.kind === "attribute"
            ? attributeLabel(draft.seed.attribute)
            : draft.seed.spanId
              ? "span_id"
              : "trace_id",
        operators: (draft.seed.kind === "attribute"
          ? operatorsFor(draft.seed.literal.type as LiteralType)
          : (["eq"] as const)
        ).map((value) => ({ value, label: OPERATOR_SYMBOLS[value]! })),
        operator: draft.operator,
        text: draft.text,
        error: draft.error,
        onOperator: (operator) => setDraft({ ...draft, operator, error: undefined }),
        onText: (text) => setDraft({ ...draft, text, error: undefined }),
        onApply: applyDraft,
        onCancel: () => setDraft(undefined),
      }
    : undefined;
  /** Choices apply at once; typed text applies after a short pause. */
  const change = (
    field: keyof LogFilters,
    value: string,
    delay = field === "minutes" || field === "severity" ? 0 : TYPING_DELAY_MS,
  ) => {
    importGeneration.current++;
    setViewMessage(undefined);
    onCorrelationRetired?.();
    // An edit retires the current read at once; the new search runs after the delay.
    setSelection(undefined);
    setAutoSearch({ delay, window: field === "minutes" ? undefined : editWindow });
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
    setAutoSearch({ delay: 0 });
    clearRecord();
    setValidation(undefined);
    setTimeWindow(undefined);
    setFilters(initialFilters);
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    importGeneration.current++;
    setAutoSearch(undefined);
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
    setAutoSearch(undefined);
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
      setAutoSearch({ delay: 0 });
      setFilters(draft.filters);
      if (advancedFilters.current && countAdvancedFilters(draft.filters))
        advancedFilters.current.open = true;
      setTimeWindow(draft.timeWindow);
      setWindowContext("import");
      setCorrelationNotes([]);
      setViewMessage(
        "View imported.",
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
  useEffect(() => {
    if (inspectedIndex !== undefined) recordHeading.current?.focus();
  }, [inspectedIndex, selectedRecord]);
  const closeRecord = () => {
    const trigger = recordTrigger.current;
    clearRecord();
    trigger?.focus();
  };
  const searchDenied = isAccessDenied(results.error);
  const counted = selection && !searchDenied ? summaryRequest(selection.request) : undefined;
  const summary = useScopedQuery(
    ["logs-summary", sink.id, selection?.invocation, counted],
    (signal) => queries.summarizeLogs(sink.id, counted!, { signal }),
    counted !== undefined,
    explicitQueryPolicy,
  );
  const summaryPending = counted !== undefined && summary.isPending;
  const summaryData =
    summary.data &&
    Array.isArray(summary.data.buckets) &&
    typeof summary.data.matchedRows === "string"
      ? summary.data
      : undefined;
  const readError = searchDenied ? results.error : summary.error;
  const summaryError = readError
    ? errorMessage(readError)
    : summary.data && !summaryData
      ? "The summary response was not recognized."
      : undefined;
  // While a search re-runs, the last one that landed stays on screen, dimmed, instead of a
  // skeleton. Once the new search fails, the last one is dropped: an error, such as lost access
  // to the sink, must not leave earlier results showing.
  const searchFailed = selection !== undefined && results.isError;
  const currentRead = useMemo(
    () => (selection && data ? { selection, data } : undefined),
    [selection, data],
  );
  const keptRead = useKept(currentRead);
  const shownRead = searchFailed ? undefined : keptRead;
  const shownSelection = shownRead?.selection;
  const shownData = shownRead?.data;
  const showsStaleRead = shownRead !== undefined && shownRead !== currentRead;
  // The first search has no read to keep; skeletons have the results' shape, so arriving rows
  // replace them at once.
  const isFirstSearchPending =
    shownRead === undefined &&
    !searchFailed &&
    (selection !== undefined || autoSearch !== undefined);
  const showsSearchSkeleton = usePendingIndicator(isFirstSearchPending) && isFirstSearchPending;
  const currentSummary = useMemo(
    () => (selection && summaryData ? { request: selection.request, summary: summaryData } : undefined),
    [selection, summaryData],
  );
  const keptSummary = useKept(currentSummary);
  const shownSummary = searchFailed || summary.isError ? currentSummary : keptSummary;
  const isSummaryStale = shownSummary !== undefined && shownSummary !== currentSummary;
  const [lines, setLines] = useState<LogLines>("one");
  /**
   * The windows the volume chart zoomed in from, innermost last, each with the window it
   * zoomed into. Zooming out returns to the last only while that is still the searched
   * window; any other window change makes the history stale and it is discarded.
   */
  const zoomHistory = useRef<
    {
      from: LogTimeWindow | undefined;
      context: typeof windowContext;
      to: LogTimeWindow;
    }[]
  >([]);
  const inspector = useInspectorWidth();
  const results$ = useRef<HTMLDivElement>(null);
  /** Apply a facet or zoom immediately: a deliberate click is a new search. */
  const searchWith = (
    next: LogFilters,
    nextWindow: LogTimeWindow | undefined,
    bounds = nextWindow,
  ) => {
    importGeneration.current++;
    setAutoSearch(undefined);
    setViewMessage(undefined);
    onCorrelationRetired?.();
    clearRecord();
    setValidation(undefined);
    setFilters(next);
    setTimeWindow(nextWindow);
    try {
      setSelection({
        request: searchRequest(next, Date.now(), bounds),
        invocation: crypto.randomUUID(),
      });
    } catch (error) {
      setSelection(undefined);
      setValidation(
        error instanceof Error ? error.message : "Check the search filters.",
      );
    }
  };
  const inspect = (index: number | undefined, trigger?: HTMLElement) => {
    const row = index === undefined ? undefined : data?.rows[index];
    if (index === undefined || !selection || !data || !row) {
      closeRecord();
      return;
    }
    if (trigger) recordTrigger.current = trigger as HTMLButtonElement;
    setSelectedRecord({
      invocation: selection.invocation,
      commitId: data.commitId,
      versionId: data.versionId,
      rowId: row.rowId,
      index,
    });
  };
  const step = (delta: number) => {
    if (inspectedIndex === undefined || !data) return;
    const next = inspectedIndex + delta;
    if (next < 0 || next >= data.rows.length) return;
    recordTrigger.current = null;
    inspect(next);
  };
  const openFilters = () => {
    if (advancedFilters.current) advancedFilters.current.open = true;
  };
  const tokens = filterTokens(filters, {
    change: (field, value) => change(field, value, 0),
    removeResourceFilter: (index) =>
      changeResourceFilters(
        (filters.resourceFilters ?? []).filter(
          (_value, position) => position !== index,
        ),
        0,
      ),
    editAttributeFilter: (index) => {
      const filter = filters.attributeFilters?.[index];
      if (filter)
        attributeActions.startFilter({
          kind: "attribute",
          attribute: filter.attribute,
          literal: filter.value,
          operator: filter.operator,
          replaces: index,
        });
    },
    removeAttributeFilter: (index) =>
      changeAttributes({
        attributeFilters: (filters.attributeFilters ?? []).filter(
          (_value, position) => position !== index,
        ),
      }),
  });
  return (
    <section
      className="signal-explorer log-explorer"
      aria-labelledby="logs-heading"
    >
      <h2 id="logs-heading" ref={heading} tabIndex={-1} className="sp-sr-only">
        Explore logs
      </h2>
      <form id={formId} className="query-row" onSubmit={submit} noValidate>
        <QueryField tokens={tokens} onEdit={openFilters} draft={queryDraft}>
          <input
            aria-label="Body contains"
            aria-description="Literal, case-sensitive text"
            value={filters.body}
            onChange={(event) => change("body", event.target.value)}
            placeholder="Search message text"
            spellCheck={false}
          />
        </QueryField>
        <details className="log-menu log-menu-end" ref={advancedFilters}>
          <summary>
            <svg viewBox="0 0 16 16" aria-hidden="true" focusable="false">
              <path d="M8 3.5v9M3.5 8h9" />
            </svg>
            Filter
          </summary>
          <div className="log-menu-panel">
            <div className="log-advanced-grid">
              <Field
                label="Service name"
                hint="Exact and case sensitive. Whitespace is preserved."
              >
                <TextField
                  mono
                  value={filters.service ?? ""}
                  onChange={(event) => change("service", event.target.value)}
                  placeholder={
                    filters.service === ""
                      ? "Exact empty service name"
                      : "All services"
                  }
                  spellCheck={false}
                />
              </Field>
              <Field label="Minimum severity">
                <NativeSelect
                  value={filters.severity}
                  onChange={(event) => change("severity", event.target.value)}
                >
                  {severityOptions.map(([value, label]) => (
                    <option key={value} value={value}>
                      {label}
                    </option>
                  ))}
                </NativeSelect>
              </Field>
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
                  max={MAX_LOG_SEARCH_ROWS}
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
                string, not null. All filters must match. Columns come from the
                last search. Access and configuration are checked again when
                searching.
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
                          {column.columnName} · {JSON.stringify(column.attributeKey)}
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
        <ExplorerActions>
          <details className="log-menu log-menu-end log-view-menu">
            <summary>
              <Icon name="folder" size={14} />
              <span className="log-view-label">Save or load view</span>
            </summary>
            <div className="log-menu-panel">
              <p>
                Save this sink and its search settings, without records or
                credentials. Relative windows are reevaluated on each search;
                fixed windows keep their exact bounds.
              </p>
              <Button type="button" variant="ghost" onClick={exportView}>
                Export view
              </Button>
              <Field
                id={importViewId}
                label="Import view"
                hint="JSON, up to 128 KiB. Select the matching sink first. Import replaces the current search."
              >
                <FileInput
                  id={importViewId}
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
          <TimeRange>
            <select
              aria-label="Time window"
              value={timeWindow ? "correlation" : filters.minutes}
              title={
                timeWindow
                  ? `Log time from ${windowBound(timeWindow.startTimeUnixNano)} to ${windowBound(timeWindow.endTimeUnixNano)}, end exclusive (${timeWindow.startTimeUnixNano}–${timeWindow.endTimeUnixNano} ns)`
                  : undefined
              }
              onChange={(event) => change("minutes", event.target.value)}
            >
              {timeWindow ? (
                <option value="correlation">
                  {compactLogWindow(timeWindow)}
                </option>
              ) : null}
              <option value="15">Last 15 minutes</option>
              <option value="60">Last hour</option>
              <option value="360">Last 6 hours</option>
              <option value="1440">Last 24 hours</option>
            </select>
          </TimeRange>
          <Button type="submit" form={formId} variant="primary">
            Search logs
          </Button>
        </ExplorerActions>
      </form>
      {validation || (timeWindow && windowContext === "correlation") ? (
        <div className="log-notices">
          {validation ? (
            <Callout tone="error" title="Check search filters">
              {validation}
            </Callout>
          ) : null}
          {timeWindow && windowContext === "correlation" ? (
            <div className="log-window-note">
              <strong>Correlation time window</strong>
              <span>
                The selected trace or span&apos;s time, with one minute of
                padding where supported.
                {correlationNotes.map((note, index) => (
                  <span key={index}> {note}</span>
                ))}
              </span>
              <Button type="button" variant="ghost" size="sm" onClick={clearCorrelation}>
                Clear correlation and use presets
              </Button>
            </div>
          ) : null}
        </div>
      ) : null}
      {!shownSummary && !selection && autoSearch !== undefined ? (
        <section className="log-volume" aria-hidden="true">
          <div className="log-volume-head">
            {showsSearchSkeleton ? <Skeleton width="8rem" /> : null}
          </div>
          <div className="log-volume-bars" />
          <div className="log-volume-axis" />
        </section>
      ) : shownSummary || selection ? (
        <LogVolume
          summary={shownSummary?.summary}
          severityFiltered={
            (shownSummary?.request ?? selection!.request).minimumSeverity !== undefined
          }
          window={shownSummary?.request ?? selection!.request}
          pending={summaryPending || isSummaryStale}
          error={summaryError ? `Volume unavailable: ${summaryError}` : undefined}
          onZoom={(window) => {
            zoomHistory.current.push({ from: timeWindow, context: windowContext, to: window });
            setWindowContext("zoom");
            setCorrelationNotes([]);
            searchWith(filters, window);
          }}
          onZoomOut={() => {
            const last = zoomHistory.current.at(-1);
            if (last && timeWindow && sameWindow(last.to, timeWindow)) {
              zoomHistory.current.pop();
              setWindowContext(last.context);
              searchWith(filters, last.from);
              return;
            }
            zoomHistory.current = [];
            setWindowContext("zoom");
            setCorrelationNotes([]);
            searchWith(
              filters,
              widened(shownSummary?.request ?? selection!.request, BigInt(Date.now()) * 1_000_000n),
            );
          }}
        />
      ) : null}
      <div
        className="log-workspace"
        data-inspecting={inspectedRow !== undefined}
        style={inspector.style}
      >
        <LogFacets
          summary={shownSummary?.summary}
          pending={selection ? summaryPending || isSummaryStale : autoSearch !== undefined}
          resourceColumns={data?.resourceColumns ?? resourceColumns}
          service={filters.service}
          severity={filters.severity}
          resourceFilters={filters.resourceFilters ?? []}
          onService={(service) => searchWith({ ...filters, service }, timeWindow, editWindow)}
          onSeverity={(minimum) =>
            searchWith({ ...filters, severity: String(minimum) }, timeWindow, editWindow)
          }
          onResource={(columnName, value) =>
            searchWith(
              {
                ...filters,
                resourceFilters: [
                  ...(filters.resourceFilters ?? []).filter(
                    (filter) => filter.columnName !== columnName,
                  ),
                  { columnName, value },
                ],
              },
              timeWindow,
              editWindow,
            )
          }
        />
        <div
          className="explorer-results log-results"
          role="region"
          aria-label="Log search output"
          aria-busy={showsStaleRead || undefined}
          data-updating={showsStaleRead || undefined}
          inert={showsStaleRead}
          ref={results$}
          onKeyDown={(event) => {
            if (event.target instanceof HTMLInputElement) return;
            if (event.key === "j") step(1);
            else if (event.key === "k") step(-1);
          }}
        >
          {selection && results.isError ? (
            <Callout tone="error" title="Could not search logs">
              <p>{errorMessage(results.error)}</p>
              <Button onClick={() => void results.refetch()}>Retry search</Button>
            </Callout>
          ) : shownSelection && shownData ? (
            <>
              <Toolbar className="log-toolbar" role="status">
                <strong>
                  {shownData.rows.length.toLocaleString()}{" "}
                  {shownData.rows.length === 1 ? "row" : "rows"} returned
                </strong>
                <span>Limit {shownSelection.request.limit?.toLocaleString()}</span>
                {shownData.order === "newest_first" ? <span>Newest first</span> : null}
                {results.isFetching ? <span>Refreshing…</span> : null}
                {shownData.truncation ? (
                  <span className="log-result-limit">
                    {shownData.truncation === "rows"
                      ? "The row limit was reached."
                      : shownData.truncation === "response_bytes"
                        ? "The response size limit was reached."
                        : "A result bound was reached."}{" "}
                    Narrow the window or filters.
                  </span>
                ) : null}
                <ToolbarSpacer />
                <SegmentedControl
                  label="Message lines"
                  size="sm"
                  value={lines}
                  onValueChange={setLines}
                  options={[
                    { value: "one", label: "1 line" },
                    { value: "three", label: "3 lines" },
                  ]}
                />
              </Toolbar>
              {shownData.order !== "newest_first" ? (
                <Callout title="Result ordering">
                  The server reported an unrecognized ordering. No newest-first
                  order is implied.
                </Callout>
              ) : null}
              {shownData.rows.length === 0 ? (
                <div className="empty-logs">
                  <h3>{shownData.truncation ? "No rows returned" : "No logs matched"}</h3>
                  <p>
                    Broaden the time window or filters, or check that your
                    Collector is sending logs to this sink.
                  </p>
                  {onManage ? (
                    <Button type="button" size="sm" onClick={onManage}>
                      Open Collector setup
                    </Button>
                  ) : null}
                </div>
              ) : (
                <LogTable
                  key={`${shownSelection.invocation}:${shownData.commitId}:${shownData.versionId}`}
                  rows={shownData.rows}
                  lines={lines}
                  caption={
                    shownData.order === "newest_first"
                      ? "Log results. Newest first from one committed snapshot."
                      : "Log results. Rows come from one committed snapshot."
                  }
                  inspected={inspectedIndex}
                  onInspect={inspect}
                  attributeColumns={shownSelection.request.attributeColumns ?? []}
                  onRemoveColumn={attributeActions.toggleColumn}
                />
              )}
            </>
          ) : showsSearchSkeleton ? (
            <LogResultsSkeleton />
          ) : null}
        </div>
        {inspectedRow && inspectedIndex !== undefined && selection && data ? (
          <aside
            className="log-record-inspector"
            id="log-record-inspector"
            aria-labelledby="log-record-heading"
            onKeyDown={(event) => {
              if (event.key === "Escape") {
                event.stopPropagation();
                closeRecord();
              } else if (
                !(event.target instanceof HTMLInputElement) &&
                (event.key === "j" || event.key === "k")
              ) {
                step(event.key === "j" ? 1 : -1);
              }
            }}
          >
            <InspectorResizeHandle
              width={inspector.width}
              onResize={inspector.setWidth}
              onCommit={inspector.save}
            />
            <div className="log-inspector-heading">
              <LogSeverity row={inspectedRow} />
              <h3 id="log-record-heading" ref={recordHeading} tabIndex={-1}>
                Record details
              </h3>
              <span className="hint">
                Row {inspectedIndex + 1} of {data.rows.length} returned
              </span>
              <span className="spacer" />
              <Button
                size="sm"
                variant="ghost"
                aria-label="Previous record"
                title="Previous record (k)"
                disabled={inspectedIndex === 0}
                onClick={() => step(-1)}
              >
                ↑
              </Button>
              <Button
                size="sm"
                variant="ghost"
                aria-label="Next record"
                title="Next record (j)"
                disabled={inspectedIndex + 1 >= data.rows.length}
                onClick={() => step(1)}
              >
                ↓
              </Button>
              <Button
                size="sm"
                variant="ghost"
                aria-label="Close record details"
                title="Close (Esc)"
                onClick={closeRecord}
              >
                ✕
              </Button>
            </div>
            {isVisible ? (
              <LogRecordPanel
                key={`${selection.invocation}:${data.commitId}:${data.versionId}:${inspectedRow.rowId}`}
                runtime={runtime}
                sinkId={sink.id}
                invocation={selection.invocation}
                snapshot={data}
                row={inspectedRow}
                onTraceSelected={onTraceSelected}
                attributeActions={attributeActions}
              />
            ) : null}
          </aside>
        ) : null}
      </div>
      {shownSelection && shownData ? (
        <footer className="log-statusbar">
          <span>{compactLogWindow(shownSelection.request)}</span>
          <span>Table version {shownData.versionId.slice(0, 8)}</span>
          <span>Sink revision {shownData.sinkRevision}</span>
          <details className="snapshot">
            <summary>Snapshot details</summary>
            <div className="log-menu-panel log-menu-up">
              <p className="hint">
                Log time uses event time when available, otherwise observed
                time, then ingestion time. Records with all three times unknown
                are outside time-window searches.
              </p>
              <dl>
                <dt>Start (inclusive)</dt>
                <dd>{windowBound(shownSelection.request.startTimeUnixNano)}</dd>
                <dt>End (exclusive)</dt>
                <dd>{windowBound(shownSelection.request.endTimeUnixNano)}</dd>
                <dt>Row limit</dt>
                <dd>{shownSelection.request.limit}</dd>
                {shownSelection.request.bodyContains != null ? (
                  <>
                    <dt>Body contains</dt>
                    <dd>{JSON.stringify(shownSelection.request.bodyContains)}</dd>
                  </>
                ) : null}
                {shownSelection.request.serviceName != null ? (
                  <>
                    <dt>Exact service</dt>
                    <dd>{JSON.stringify(shownSelection.request.serviceName)}</dd>
                  </>
                ) : null}
                {shownSelection.request.minimumSeverity ? (
                  <>
                    <dt>Minimum severity</dt>
                    <dd>{severityLabel(shownSelection.request.minimumSeverity)}</dd>
                  </>
                ) : null}
                {shownSelection.request.traceId ? (
                  <>
                    <dt>Trace ID</dt>
                    <dd>{shownSelection.request.traceId}</dd>
                  </>
                ) : null}
                {shownSelection.request.spanId ? (
                  <>
                    <dt>Span ID</dt>
                    <dd>{shownSelection.request.spanId}</dd>
                  </>
                ) : null}
                {shownSelection.request.resourceFilters?.map((filter) => (
                  <div key={filter.columnName} className="log-snapshot-filter">
                    <dt>{filter.columnName}</dt>
                    <dd>{JSON.stringify(filter.value)}</dd>
                  </div>
                ))}
                <dt>Table</dt>
                <dd>{shownData.tableId}</dd>
                <dt>Version</dt>
                <dd>{shownData.versionId}</dd>
                <dt>Order</dt>
                <dd>{shownData.order}</dd>
                <dt>Selected configuration revision</dt>
                <dd>{shownData.sinkRevision}</dd>
                <dt>Resource column definitions</dt>
                <dd>
                  {shownData.resourceColumns.length ? (
                    <ul>
                      {shownData.resourceColumns.map((column) => (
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
            </div>
          </details>
          <span className="spacer" />
          <span className="log-keys">
            <kbd>j</kbd>/<kbd>k</kbd> next/previous · <kbd>Esc</kbd> close
          </span>
        </footer>
      ) : null}
    </section>
  );
}

function summaryRequest(
  request: Objects.O11ySearchLogsRequest,
): Objects.O11ySummarizeLogsRequest {
  const { limit: _limit, attributeColumns: _columns, ...filters } = request;
  return { ...filters, excludeOwnFacetFilter: true };
}

function windowBound(unixNano: string): string {
  return unixNano === "0"
    ? "1970-01-01T00:00:00.000000000Z"
    : timestamp(unixNano);
}

/** Placeholder rows while a search runs, shaped like the results table. */
function LogResultsSkeleton() {
  return (
    <div className="log-skeleton" role="status">
      <VisuallyHidden>Searching committed logs…</VisuallyHidden>
      <Toolbar className="log-toolbar" aria-hidden="true">
        <Skeleton width="9rem" />
      </Toolbar>
      {skeletonWidths.map((width, index) => (
        <div key={index} className="log-skeleton-row" aria-hidden="true">
          <Skeleton width="11rem" />
          <Skeleton width="2.5rem" />
          <Skeleton width="6rem" />
          <Skeleton width={width} />
        </div>
      ))}
    </div>
  );
}

const skeletonWidths = ["72%", "54%", "81%", "63%", "47%", "76%", "58%", "69%", "51%", "79%", "61%", "44%"];

const sameWindow = (a: LogTimeWindow, b: LogTimeWindow) =>
  a.startTimeUnixNano === b.startTimeUnixNano && a.endTimeUnixNano === b.endTimeUnixNano;

/** Twice the span around the same center, shifted back so it does not end after `now`. */
export function widened(window: LogTimeWindow, now: bigint): LogTimeWindow {
  const start = BigInt(window.startTimeUnixNano);
  const end = BigInt(window.endTimeUnixNano);
  const span = end - start;
  let to = end + span / 2n;
  const latest = now > end ? now : end;
  if (to > latest) to = latest;
  const from = to - span * 2n;
  return {
    startTimeUnixNano: (from < 0n ? 0n : from).toString(),
    endTimeUnixNano: to.toString(),
  };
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

const severityOptions: [string, string][] = [
  ["0", "Any"],
  ["1", "Trace"],
  ["5", "Debug"],
  ["9", "Info"],
  ["13", "Warn"],
  ["17", "Error"],
  ["21", "Fatal"],
];

/** The active filters, shown as removable tokens in the query field. */
function filterTokens(
  filters: LogFilters,
  edit: {
    change: (field: keyof LogFilters, value: string) => void;
    removeResourceFilter: (index: number) => void;
    removeAttributeFilter: (index: number) => void;
    editAttributeFilter: (index: number) => void;
  },
): QueryToken[] {
  const tokens: QueryToken[] = [];
  if (filters.service !== undefined)
    tokens.push({
      id: "service",
      name: "service.name",
      operator: "=",
      value: filters.service === "" ? '""' : filters.service,
      clear: () => edit.change("service", ""),
    });
  if (filters.severity !== "0")
    tokens.push({
      id: "severity",
      name: "severity",
      operator: "≥",
      value:
        severityOptions.find(([value]) => value === filters.severity)?.[1] ??
        filters.severity,
      clear: () => edit.change("severity", "0"),
    });
  if (filters.traceId)
    tokens.push({
      id: "trace",
      name: "trace_id",
      operator: "=",
      value: filters.traceId,
      clear: () => edit.change("traceId", ""),
    });
  if (filters.spanId)
    tokens.push({
      id: "span",
      name: "span_id",
      operator: "=",
      value: filters.spanId,
      clear: () => edit.change("spanId", ""),
    });
  (filters.resourceFilters ?? []).forEach((filter, index) =>
    tokens.push({
      id: `resource-${index}`,
      name: filter.columnName || "resource",
      operator: "=",
      value: JSON.stringify(filter.value),
      clear: () => edit.removeResourceFilter(index),
    }),
  );
  (filters.attributeFilters ?? []).forEach((filter, index) =>
    tokens.push({
      id: `attribute-${index}`,
      name: attributeLabel(filter.attribute),
      operator: OPERATOR_SYMBOLS[filter.operator] ?? filter.operator,
      value: literalText(filter.value),
      clear: () => edit.removeAttributeFilter(index),
      edit: () => edit.editAttributeFilter(index),
    }),
  );
  if (filters.limit !== initialFilters.limit)
    tokens.push({
      id: "limit",
      name: "limit",
      operator: "",
      value: filters.limit,
      clear: () => edit.change("limit", initialFilters.limit),
    });
  return tokens;
}

function countAdvancedFilters(filters: LogFilters): number {
  return (
    Number(Boolean(filters.traceId)) +
    Number(Boolean(filters.spanId)) +
    Number(filters.limit !== initialFilters.limit) +
    (filters.resourceFilters?.length ?? 0)
  );
}


