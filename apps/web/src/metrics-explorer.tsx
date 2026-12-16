import {
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
  type ReactElement,
} from "react";
import { useLocation, useNavigate } from "react-router";
import type { UseQueryResult } from "@tanstack/react-query";
import type { Objects } from "@o11y/api";
import {
  Button,
  Callout,
  EmptyState,
  Field,
  IconButton,
  Menu,
  Popover,
  Select,
  Switch,
  TextField,
} from "@spiraldb/react/controls";
import { Icon } from "@spiraldb/appkit";
import {
  Combobox,
  ComboboxChip,
  ComboboxChipRemove,
  ComboboxChips,
  ComboboxContent,
  ComboboxEmpty,
  ComboboxInput,
  ComboboxItem,
  ComboboxList,
  ComboboxTrigger,
  ComboboxValue,
} from "@ui-sdk/react/combobox";
import { Toggle } from "@ui-sdk/react/toggle";
import type { SignalQueries } from "./browser-query/index.ts";
import { useSinkQueries } from "./sink-queries.ts";
import type { BrowserRuntime } from "./auth.ts";
import {
  QUERY_IDS,
  INTERVALS,
  MAX_BUCKETS,
  MAX_FILTERS,
  MAX_FILTER_VALUES,
  MAX_GROUP_BY,
  MAX_LINES,
  RELATIVE_RANGES,
  autoInterval,
  bucketCount,
  emptyQuery,
  encodeFilter,
  explorerError,
  explorerSearch,
  familyDefault,
  groupKey,
  groupLabel,
  lineStats,
  nanoWindow,
  nextFormulaId,
  nextQueryId,
  parseExplorerParams,
  querySearch,
  resolveWindow,
  responseLines,
  sameTag,
  seriesRequest,
  spaceDefault,
  tagChoices,
  tagId,
  timeAggregationLabel,
  timeAggregationsFor,
  timeWindow,
  timeseriesRequest,
  valueFormat,
  type ChartLine,
  type ExplorerState,
  type Formula,
  type MetricQuery,
  type QueryId,
  type RelativeRange,
  type SpaceAggregation,
  type TagChoices,
  type TagFilter,
  type TagRef,
  type TagSource,
  type TimeAggregation,
  type TimeRangeSpec,
  type ValueFormat,
} from "./metrics-explorer-model.ts";
import {
  evaluateFormula,
  formulaUnit,
  parseFormula,
  type FormulaSource,
  type ParsedFormula,
} from "./metric-formula.ts";
import { ExplorerActions } from "./shell.tsx";
import { Legend, MetricChart, lineColor, type DrawnLine, type PlotFrame } from "./metrics-chart.tsx";
import { TimeRange } from "./query-bar.tsx";
import {
  ExplorationVisibility,
  explicitQueryPolicy,
  useScopedQueries,
  useScopedQuery,
} from "./queries.ts";
import { usePendingIndicator } from "./pending.ts";
import { MetricChartSkeleton, MetricNamesSkeleton } from "./metrics-skeleton.tsx";
import "./metrics-explorer.css";

const LIVE_INTERVAL_MS = 30_000;
const AUTO = "auto";
/**
 * Name and tag choices load in the background as soon as they are known to be needed, and stay
 * cached for a few minutes so pickers open populated.
 */
export const choicesPolicy = {
  ...explicitQueryPolicy,
  refetchOnMount: true,
  staleTime: 60_000,
  gcTime: 5 * 60_000,
} as const;

type Update = (
  change: (state: ExplorerState) => ExplorerState,
  history?: "push" | "replace",
) => void;
type QueryChange = (change: (query: MetricQuery) => MetricQuery) => void;

/**
 * The state is seeded from the URL and mirrored back while this panel is visible. Visited panels
 * stay mounted, and sidebar links carry no search, so returning to Metrics restores it.
 */
function useExplorerUrl(isVisible: boolean): [ExplorerState, Update] {
  const location = useLocation();
  const navigate = useNavigate();
  const [state, setState] = useState(() =>
    parseExplorerParams(new URLSearchParams(location.search)),
  );
  const written = useRef<string>(undefined);
  const push = useRef(false);
  const wanted = explorerSearch(state);
  const search = location.search.replace(/^\?/, "");
  useEffect(() => {
    if (!isVisible) return;
    if (search === wanted) {
      written.current = search;
      return;
    }
    // History navigation or a pasted link replaced the search we wrote: adopt it.
    if (search !== "" && written.current !== undefined && search !== written.current) {
      written.current = search;
      setState(parseExplorerParams(new URLSearchParams(search)));
      return;
    }
    written.current = wanted;
    void navigate({ search: wanted ? `?${wanted}` : "" }, { replace: !push.current });
    push.current = false;
  }, [isVisible, navigate, search, wanted]);
  const update: Update = (change, history = "replace") => {
    if (history === "push") push.current = true;
    setState(change);
  };
  return [state, update];
}

function usePageVisible() {
  const [visible, setVisible] = useState(() => document.visibilityState === "visible");
  useEffect(() => {
    const change = () => setVisible(document.visibilityState === "visible");
    document.addEventListener("visibilitychange", change);
    return () => document.removeEventListener("visibilitychange", change);
  }, []);
  return visible;
}

function rangeKey(range: TimeRangeSpec) {
  return range.kind === "relative" ? range.key : `${range.startMs}-${range.endMs}`;
}

/** Navigation and the explorer share one request, including when the user clicks mid-load. */
export function metricNamesQuery(
  sink: Objects.O11ySink,
  queries: SignalQueries,
  range: TimeRangeSpec = parseExplorerParams(new URLSearchParams()).range,
) {
  return {
    key: ["metric-names", sink.id, sink.metrics?.tableId, sink.revision, rangeKey(range)],
    operation: (signal: AbortSignal) => queries.discoverMetricNames(
      sink.id, { ...timeWindow(range, Date.now()), limit: 200 }, { signal },
    ),
  };
}

/** Keeps a query's last chart on screen, marked as updating, while an edit of it loads. */
function useRetained(
  queries: readonly MetricQuery[],
  results: readonly UseQueryResult<Objects.O11yQueryMetricTimeseriesResponse>[],
) {
  const [retained, setRetained] = useState<
    Partial<Record<QueryId, { metric: string; data: Objects.O11yQueryMetricTimeseriesResponse }>>
  >({});
  useEffect(() => {
    setRetained((previous) => {
      let next = previous;
      queries.forEach((query, index) => {
        const data = results[index]?.data;
        if (data && previous[query.id]?.data !== data)
          next = { ...next, [query.id]: { metric: query.metric, data } };
      });
      return next;
    });
  });
  return queries.map((query, index) => {
    const result = results[index];
    const kept = retained[query.id];
    return (
      result?.data ??
      (result?.isFetching && kept?.metric === query.metric ? kept.data : undefined)
    );
  });
}

export function MetricExplorer({
  sink,
  runtime,
}: {
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
}) {
  const queries = useSinkQueries(runtime);
  const isVisible = useContext(ExplorationVisibility);
  const pageVisible = usePageVisible();
  const [state, update] = useExplorerUrl(isVisible);
  const [live, setLive] = useState(false);
  const isLive = live && state.range.kind === "relative";
  // Every query graphs the same window: a relative range ends at this anchor, which moves on
  // query edits, Refresh and Live ticks, never per request.
  const [anchor, setAnchor] = useState(() => Date.now());
  const edit: Update = (change, history) => {
    setAnchor(Date.now());
    update(change, history);
  };
  useEffect(() => {
    if (!isLive || !pageVisible || !isVisible) return;
    const timer = setInterval(() => setAnchor(Date.now()), LIVE_INTERVAL_MS);
    return () => clearInterval(timer);
  }, [isLive, pageVisible, isVisible]);

  const span = resolveWindow(state.range, anchor);
  const requestWindow = nanoWindow(span);
  const explicitInterval =
    state.intervalSeconds && bucketCount(span, state.intervalSeconds) <= MAX_BUCKETS
      ? state.intervalSeconds
      : undefined;
  const intervalSeconds = explicitInterval ?? autoInterval(span);
  const hidden = new Set(state.hidden);
  const formulas = useMemo(
    () =>
      state.formulas.map((formula) => ({ formula, parsed: parseFormula(formula.expression) })),
    [state.formulas],
  );
  // Hidden queries still load when a drawn formula uses them.
  const needed = new Set<string>(state.queries.filter((query) => !hidden.has(query.id)).map((query) => query.id));
  for (const { formula, parsed } of formulas)
    if (parsed.ok && !hidden.has(formula.id)) parsed.refs.forEach((id) => needed.add(id));

  const timeseries = useScopedQueries(
    state.queries.map((query) => ({
      key: [
        "metric-timeseries",
        sink.id,
        querySearch(query),
        requestWindow.startTimeUnixNano,
        requestWindow.endTimeUnixNano,
        intervalSeconds,
      ],
      operation: (signal: AbortSignal) =>
        queries.queryMetricTimeseries(
          sink.id,
          timeseriesRequest(query, requestWindow, intervalSeconds),
          { signal },
        ),
      enabled: query.metric !== "" && needed.has(query.id),
    })),
    explicitQueryPolicy,
  );
  const series = useScopedQueries(
    state.queries.map((query) => ({
      key: ["metric-series", sink.id, sink.metrics?.tableId, sink.revision, querySearch(choicesQuery(query)), rangeKey(state.range)],
      operation: (signal: AbortSignal) =>
        queries.searchMetricSeries(
          sink.id,
          seriesRequest(query, timeWindow(state.range, Date.now())),
          { signal },
        ),
      enabled: query.metric !== "",
    })),
    choicesPolicy,
  );
  const nameQuery = metricNamesQuery(sink, queries, state.range);
  const names = useScopedQuery(nameQuery.key, nameQuery.operation, true, choicesPolicy);
  const data = useRetained(state.queries, timeseries);
  const slots = QUERY_IDS.map((id) => {
    const index = state.queries.findIndex((query) => query.id === id);
    return index < 0 ? undefined : data[index];
  });
  const chart = useMemo(
    () => buildChart(state, formulas, new Map(state.queries.map((query, index) => [query.id, data[index]]))),
    // The response slots and the state's text identify everything the chart depends on.
    [explorerSearch(state), formulas, ...slots],
  );
  const [isolated, setIsolated] = useState<string>();
  const selected = chart.drawn.some((line) => line.id === isolated) ? isolated : undefined;

  const changeQuery = (id: QueryId): QueryChange => (change) =>
    edit((current) => ({
      ...current,
      queries: current.queries.map((query) => (query.id === id ? change(query) : query)),
    }));
  const setHidden = (id: string, isHidden: boolean) =>
    update((current) => ({
      ...current,
      hidden: isHidden
        ? [...current.hidden.filter((item) => item !== id), id]
        : current.hidden.filter((item) => item !== id),
    }));
  const addQuery = () =>
    edit((current) => {
      const id = nextQueryId(current.queries);
      if (!id) return current;
      // Like Datadog, a new query starts as a copy of the last one, ready to vary one part.
      const last = current.queries.at(-1);
      const query = last ? { ...last, id } : emptyQuery(id);
      return {
        ...current,
        queries: [...current.queries, query].sort((a, b) => a.id.localeCompare(b.id)),
      };
    });
  // A new formula starts as the sum of the queries and hides them, so the chart shows its
  // result on its own axis; the query toggles bring them back.
  const addFormula = () =>
    update((current) => {
      const id = nextFormulaId(current.formulas);
      if (!id) return current;
      const ids = current.queries.filter((query) => query.metric !== "").map((query) => query.id);
      return {
        ...current,
        formulas: [...current.formulas, { id, expression: ids.join(" + ") }],
        hidden: [...new Set([...current.hidden, ...ids])],
      };
    });
  const queryErrors = state.queries.flatMap((query, index) =>
    timeseries[index]?.isError && needed.has(query.id)
      ? [{ query, error: timeseries[index].error, retry: () => void timeseries[index].refetch() }]
      : [],
  );
  const hasMetric = state.queries.some((query) => query.metric !== "");
  const showsChartWait = usePendingIndicator(hasMetric && !chart.frame && !queryErrors.length);
  const isFetching = timeseries.some((result) => result.isFetching);

  return (
    <section className="signal-explorer metrics-pane mx" aria-labelledby="mx-heading">
      <h2 id="mx-heading" className="sp-sr-only">
        Metric explorer
      </h2>
      <ExplorerActions>
        <RangePicker
          range={state.range}
          onChange={(range) => edit((current) => ({ ...current, range }))}
        />
        <Switch
          className="mx-live"
          label="Live"
          checked={isLive}
          disabled={state.range.kind !== "relative"}
          title={
            state.range.kind === "relative"
              ? `Refresh every ${LIVE_INTERVAL_MS / 1000} seconds while this tab is visible`
              : "Live refresh needs a relative time range"
          }
          onCheckedChange={setLive}
        />
        <IconButton
          label="Refresh"
          icon={<Icon name="refresh" size={16} />}
          disabled={!hasMetric}
          onClick={() => {
            if (state.range.kind === "relative") setAnchor(Date.now());
            else for (const result of timeseries) if (result.data || result.isError) void result.refetch();
          }}
        />
      </ExplorerActions>
      <div className="mx-queries">
        {state.queries.map((query, index) => (
          <QueryRow
            key={query.id}
            sink={sink}
            runtime={runtime}
            query={query}
            range={state.range}
            names={names}
            series={series[index]}
            data={data[index]}
            isHidden={hidden.has(query.id)}
            canRemove={state.queries.length > 1}
            onHiddenChange={(isHidden) => setHidden(query.id, isHidden)}
            onRemove={() =>
              edit((current) => ({
                ...current,
                queries: current.queries.filter((item) => item.id !== query.id),
                hidden: current.hidden.filter((item) => item !== query.id),
              }))
            }
            change={changeQuery(query.id)}
          />
        ))}
        {formulas.map(({ formula, parsed }, index) => (
          <FormulaRow
            key={formula.id}
            index={index + 1}
            formula={formula}
            parsed={parsed}
            error={chart.formulaErrors.get(formula.id)}
            isHidden={hidden.has(formula.id)}
            onHiddenChange={(isHidden) => setHidden(formula.id, isHidden)}
            onChange={(expression) =>
              update((current) => ({
                ...current,
                formulas: current.formulas.map((item) =>
                  item.id === formula.id ? { ...item, expression } : item,
                ),
              }))
            }
            onRemove={() =>
              update((current) => ({
                ...current,
                formulas: current.formulas.filter((item) => item.id !== formula.id),
                hidden: current.hidden.filter((item) => item !== formula.id),
              }))
            }
          />
        ))}
        <div className="mx-query-actions">
          <Button variant="ghost" onClick={addQuery} disabled={!nextQueryId(state.queries)}>
            <Icon name="plus" size={14} /> Add query
          </Button>
          <Button variant="ghost" onClick={addFormula} disabled={!nextFormulaId(state.formulas)}>
            <Icon name="plus" size={14} /> Add formula
          </Button>
          <span className="mx-clause">
            <span className="mx-word">every</span>
            <IntervalSelect
              value={explicitInterval}
              autoSeconds={autoInterval(span)}
              fits={(seconds) => bucketCount(span, seconds) <= MAX_BUCKETS}
              onChange={(next) => edit((current) => ({ ...current, intervalSeconds: next }))}
            />
          </span>
        </div>
      </div>
      <div className="mx-results" role="region" aria-label="Metric chart" tabIndex={0}>
        {queryErrors.map(({ query, error, retry }) => (
          <QueryError
            key={query.id}
            query={state.queries.length > 1 ? query.id : undefined}
            error={error}
            onRetry={retry}
          />
        ))}
        {!hasMetric ? (
          <EmptyState
            title="Choose a metric to graph"
            description="Pick a metric name, then narrow it with tag filters and split it with group by. Choices come from the series seen in the selected time range."
          />
        ) : showsChartWait ? (
          <MetricChartSkeleton label="Loading metric…" />
        ) : !chart.frame ? null : (
          <div className="mx-result" data-updating={isFetching || undefined}>
            <div className="log-toolbar mx-summary">
              <strong role="status">
                {chart.hasDefinition
                  ? `${chart.drawn.length.toLocaleString()} ${chart.drawn.length === 1 ? "line" : "lines"} from ${chart.matchedSeries.toLocaleString()} series`
                  : "No series in this range"}
                {isFetching ? " · Updating…" : ""}
              </strong>
              <span>every {intervalText(chart.frame.intervalSeconds)}</span>
              {chart.total > chart.drawn.length ? (
                <span className="log-result-limit">
                  Showing {chart.drawn.length} of {chart.total.toLocaleString()} lines, the
                  highest averages of each query. Filter, group by fewer tags or hide a query to
                  see the rest.
                </span>
              ) : null}
              {state.queries.map((query, index) => {
                const definitions = series[index]?.data?.definitions ?? [];
                const definition = data[index]?.definition;
                return definitions.length > 1 && definition && !hidden.has(query.id) ? (
                  <span key={query.id} className="log-result-limit">
                    Query {query.id}: {query.metric} has {definitions.length} definitions in this
                    range; the chart uses {definition.unit || "no unit"} ({definition.family}).
                  </span>
                ) : null;
              })}
            </div>
            {chart.drawn.every((line) => line.avg === null) ? (
              <NoData hasFilters={state.queries.some((query) => query.filters.length > 0)} />
            ) : (
              <>
                <MetricChart
                  label={`${[...new Set(chart.drawn.map((line) => state.queries.find((query) => query.id === line.source)?.metric ?? line.source))].join(", ")} over time`}
                  frame={chart.frame}
                  lines={selected ? chart.drawn.filter((line) => line.id === selected) : chart.drawn}
                  onZoom={(range) => {
                    setLive(false);
                    edit((current) => ({ ...current, range }), "push");
                  }}
                />
                <Legend
                  lines={chart.drawn}
                  isolated={selected}
                  onIsolate={(id) => setIsolated((current) => (current === id ? undefined : id))}
                />
              </>
            )}
          </div>
        )}
      </div>
    </section>
  );
}

/** The query as its tag choices see it: grouping and aggregations do not change them. */
function choicesQuery(query: MetricQuery): MetricQuery {
  return { ...query, groupBy: [], timeAggregation: undefined, spaceAggregation: undefined };
}

const PLAIN_NUMBER = valueFormat("1", "gauge", "avg");

interface ChartModel {
  frame?: PlotFrame;
  drawn: DrawnLine[];
  total: number;
  matchedSeries: number;
  /** Whether any drawn query found its metric in the window. */
  hasDefinition: boolean;
  formulaErrors: Map<string, string>;
}

/**
 * The lines to draw: each visible query's and formula's lines, highest average first, taking
 * lines from every row in turn so one wide query cannot crowd the others out of the cap.
 */
function buildChart(
  state: ExplorerState,
  formulas: readonly { formula: Formula; parsed: ParsedFormula }[],
  data: ReadonlyMap<QueryId, Objects.O11yQueryMetricTimeseriesResponse | undefined>,
): ChartModel {
  const hidden = new Set(state.hidden);
  const first = state.queries.map((query) => data.get(query.id)).find((item) => item);
  const frame: PlotFrame | undefined = first && {
    startMs: Number(BigInt(first.startTimeUnixNano) / 1_000_000n),
    intervalSeconds: Number(BigInt(first.intervalNanos)) / 1e9,
    bucketCount: first.bucketCount,
  };
  const formulaErrors = new Map<string, string>();
  if (!frame)
    return { drawn: [], total: 0, matchedSeries: 0, hasDefinition: false, formulaErrors };
  const sameFrame = (response: Objects.O11yQueryMetricTimeseriesResponse) =>
    response.startTimeUnixNano === first!.startTimeUnixNano &&
    response.intervalNanos === first!.intervalNanos &&
    response.bucketCount === first!.bucketCount;

  const sources = new Map<string, FormulaSource & { lines: ChartLine[]; format: ValueFormat }>();
  // Series count toward the chart when their query is drawn or feeds a drawn formula.
  const drawnSources = new Set<string>(
    state.queries.filter((query) => !hidden.has(query.id)).map((query) => query.id),
  );
  for (const { formula, parsed } of formulas)
    if (parsed.ok && !hidden.has(formula.id)) parsed.refs.forEach((id) => drawnSources.add(id));
  let matchedSeries = 0;
  let hasDefinition = false;
  for (const query of state.queries) {
    const response = data.get(query.id);
    if (!response || !sameFrame(response)) continue;
    const { definition, timeAggregation } = response;
    const lines = definition && timeAggregation ? responseLines(response, query.metric, query.id) : [];
    const format =
      definition && timeAggregation
        ? valueFormat(definition.unit, definition.family, timeAggregation)
        : PLAIN_NUMBER;
    sources.set(query.id, { lines, format, groupBy: query.groupBy.map(tagId) });
    if (drawnSources.has(query.id)) {
      matchedSeries += response.matchedSeries;
      hasDefinition ||= definition != null;
    }
  }

  const rows: { source: string; lines: ChartLine[]; format: ValueFormat }[] = [];
  for (const query of state.queries) {
    const source = sources.get(query.id);
    if (source && !hidden.has(query.id)) rows.push({ source: query.id, ...source });
  }
  for (const { formula, parsed } of formulas) {
    if (formula.expression.trim() === "") continue;
    if (!parsed.ok) {
      formulaErrors.set(formula.id, parsed.error);
      continue;
    }
    const unknown = parsed.refs.filter((id) => !state.queries.some((query) => query.id === id));
    if (unknown.length) {
      formulaErrors.set(formula.id, `No query ${unknown.join(", ")}`);
      continue;
    }
    if (hidden.has(formula.id) || parsed.refs.some((id) => !sources.has(id))) continue;
    const result = evaluateFormula(parsed.expr, parsed.refs, sources, frame.bucketCount);
    if ("error" in result) {
      formulaErrors.set(formula.id, result.error);
      continue;
    }
    const formats = parsed.refs.map((id) => sources.get(id)!.format);
    const format =
      formulaUnit(parsed.expr) === "unit" &&
      formats.every((item) => item.label === formats[0].label)
        ? formats[0]
        : PLAIN_NUMBER;
    const expression = formula.expression.trim();
    rows.push({
      source: expression,
      format,
      lines: result.lines
        .map((line) => ({
          id: `${formula.id}:${groupKey(line.group)}`,
          name: groupLabel(line.group, expression),
          group: line.group,
          seriesCount: 0,
          values: line.values,
          ...lineStats(line.values),
        }))
        .sort((a, b) => (b.avg ?? -Infinity) - (a.avg ?? -Infinity)),
    });
  }

  const taken = rows.map(() => 0);
  let count = 0;
  for (let rank = 0; count < MAX_LINES && rows.some((row) => rank < row.lines.length); rank++)
    rows.forEach((row, index) => {
      if (count < MAX_LINES && rank < row.lines.length) {
        taken[index]++;
        count++;
      }
    });
  const drawn: DrawnLine[] = [];
  rows.forEach((row, index) => {
    for (const line of row.lines.slice(0, taken[index]))
      drawn.push({ ...line, source: row.source, format: row.format, color: lineColor(drawn.length) });
  });
  return {
    frame,
    drawn,
    total: rows.reduce((sum, row) => sum + row.lines.length, 0),
    matchedSeries,
    hasDefinition: hasDefinition || rows.some((row) => !state.queries.some((query) => query.id === row.source)),
    formulaErrors,
  };
}

function QueryRow({
  sink,
  runtime,
  query,
  range,
  names,
  series,
  data,
  isHidden,
  canRemove,
  onHiddenChange,
  onRemove,
  change,
}: {
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
  query: MetricQuery;
  range: TimeRangeSpec;
  names: UseQueryResult<Objects.O11yDiscoverMetricNamesResponse>;
  series?: UseQueryResult<Objects.O11ySearchMetricSeriesResponse>;
  data?: Objects.O11yQueryMetricTimeseriesResponse;
  isHidden: boolean;
  canRemove: boolean;
  onHiddenChange: (isHidden: boolean) => void;
  onRemove: () => void;
  change: QueryChange;
}) {
  const choices = series?.isError ? undefined : series?.data;
  const tags = useMemo(() => tagChoices(choices?.tags ?? []), [choices]);
  // A window without series returns no definition; the series search may still name one.
  const shape = data?.definition ?? choices?.definitions[0];
  const note = tagsNote(series ?? { isFetching: false, isError: false, error: undefined });
  return (
    <div className="mx-query" role="group" aria-label={`Query ${query.id}`} data-hidden={isHidden || undefined}>
      <Toggle
        className="mx-letter"
        aria-label={`Show query ${query.id}`}
        pressed={!isHidden}
        onPressedChange={(pressed) => onHiddenChange(!pressed)}
      >
        {query.id}
      </Toggle>
      <MetricPicker
        names={names}
        query={query}
        onChange={(metric) =>
          change((current) => ({ ...emptyQuery(current.id), metric }))
        }
      />
      <span className="mx-word">from</span>
      <FilterList
        sink={sink}
        runtime={runtime}
        query={query}
        range={range}
        tags={tags}
        tagsNote={note}
        change={change}
      />
      <AggregationSelect
        label="Space aggregation"
        value={query.spaceAggregation}
        // The default item names what the server applies without a choice, not the current one.
        resolved={
          query.spaceAggregation
            ? spaceDefault(shape ?? undefined)
            : (data?.spaceAggregation ?? spaceDefault(shape ?? undefined))
        }
        options={["avg", "min", "max", "sum"]}
        optionLabel={(option) => option}
        onChange={(spaceAggregation) =>
          change((current) => ({
            ...current,
            spaceAggregation: spaceAggregation as SpaceAggregation | undefined,
          }))
        }
      />
      <span className="mx-word">by</span>
      <GroupBy query={query} tags={tags} emptyNote={note} change={change} />
      <AggregationSelect
        label="Time aggregation"
        value={query.timeAggregation}
        resolved={
          query.timeAggregation
            ? familyDefault(shape ?? undefined)
            : (data?.timeAggregation ?? familyDefault(shape ?? undefined))
        }
        options={timeAggregationsFor(shape ?? undefined)}
        optionLabel={(option) => timeAggregationLabel(option as TimeAggregation, shape?.family)}
        onChange={(timeAggregation) =>
          change((current) => ({
            ...current,
            timeAggregation: timeAggregation as TimeAggregation | undefined,
          }))
        }
      />
      {canRemove ? (
        <IconButton
          className="mx-row-remove"
          label={`Remove query ${query.id}`}
          icon={<Icon name="close" size={14} />}
          onClick={onRemove}
        />
      ) : null}
    </div>
  );
}

function FormulaRow({
  index,
  formula,
  parsed,
  error,
  isHidden,
  onHiddenChange,
  onChange,
  onRemove,
}: {
  index: number;
  formula: Formula;
  parsed: ParsedFormula;
  error?: string;
  isHidden: boolean;
  onHiddenChange: (isHidden: boolean) => void;
  onChange: (expression: string) => void;
  onRemove: () => void;
}) {
  const [draft, setDraft] = useState(formula.expression);
  const [editing, setEditing] = useState(formula.expression === "");
  const text = editing ? draft : formula.expression;
  const commit = () => {
    setEditing(false);
    if (draft !== formula.expression) onChange(draft);
  };
  const shown = error ?? (!parsed.ok && formula.expression.trim() !== "" ? parsed.error : undefined);
  return (
    <div
      className="mx-query mx-formula"
      role="group"
      aria-label={`Formula ${index}`}
      data-hidden={isHidden || undefined}
    >
      <Toggle
        className="mx-letter"
        aria-label={`Show formula ${index}`}
        pressed={!isHidden}
        onPressedChange={(pressed) => onHiddenChange(!pressed)}
      >
        ƒ
      </Toggle>
      <TextField
        mono
        className="mx-formula-input"
        aria-label={`Formula ${index} expression`}
        aria-invalid={shown ? true : undefined}
        placeholder="a / b * 100"
        spellCheck={false}
        autoFocus={formula.expression === ""}
        value={text}
        onFocus={() => {
          setDraft(formula.expression);
          setEditing(true);
        }}
        onChange={(event) => setDraft(event.target.value)}
        onBlur={commit}
        onKeyDown={(event) => {
          if (event.key === "Enter") commit();
          if (event.key === "Escape") {
            setDraft(formula.expression);
            setEditing(false);
          }
        }}
      />
      {shown ? <span className="mx-form-error">{shown}</span> : null}
      <IconButton
        className="mx-row-remove"
        label={`Remove formula ${index}`}
        icon={<Icon name="close" size={14} />}
        onClick={onRemove}
      />
    </div>
  );
}

function FilterList({
  sink,
  runtime,
  query,
  range,
  tags,
  tagsNote,
  change,
}: {
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
  query: MetricQuery;
  range: TimeRangeSpec;
  tags: TagChoices[];
  tagsNote: string;
  change: QueryChange;
}) {
  const replace = (index: number, filter?: TagFilter) =>
    change((current) => ({
      ...current,
      filters: filter
        ? current.filters.map((item, at) => (at === index ? filter : item))
        : current.filters.filter((_, at) => at !== index),
    }));
  return (
    <span className="mx-chips">
      {query.filters.length === 0 ? <span className="mx-word mx-muted">everywhere</span> : null}
      {query.filters.map((filter, index) => (
        <FilterChip
          key={encodeFilter(filter)}
          sink={sink}
          runtime={runtime}
          query={query}
          range={range}
          filter={filter}
          index={index}
          onChange={(next) => replace(index, next)}
        />
      ))}
      <FilterPopover
        title="Add a tag filter"
        trigger={
          <button
            type="button"
            className="mx-add"
            aria-label="Add tag filter"
            disabled={!query.metric || query.filters.length >= MAX_FILTERS}
            title={
              query.filters.length >= MAX_FILTERS
                ? `A query takes at most ${MAX_FILTERS} filters`
                : undefined
            }
          >
            <Icon name="plus" size={14} />
          </button>
        }
        tags={tags}
        emptyNote={tagsNote}
        onApply={(filter) =>
          change((current) =>
            current.filters.some((item) => encodeFilter(item) === encodeFilter(filter))
              ? current
              : { ...current, filters: [...current.filters, filter] },
          )
        }
      />
    </span>
  );
}

function FilterChip({
  sink,
  runtime,
  query,
  range,
  filter,
  index,
  onChange,
}: {
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
  query: MetricQuery;
  range: TimeRangeSpec;
  filter: TagFilter;
  index: number;
  onChange: (filter?: TagFilter) => void;
}) {
  const queries = useSinkQueries(runtime);
  const [open, setOpen] = useState(false);
  // Values for this tag without this chip's own filter, so another value can be added.
  const others = { ...query, filters: query.filters.filter((_, at) => at !== index) };
  const values = useScopedQuery(
    ["metric-series", sink.id, sink.metrics?.tableId, sink.revision, querySearch(choicesQuery(others)), rangeKey(range)],
    (signal) =>
      queries.searchMetricSeries(sink.id, seriesRequest(others, timeWindow(range, Date.now())), {
        signal,
      }),
    open && query.metric !== "",
    choicesPolicy,
  );
  const text = filterText(filter);
  return (
    <span className="query-token mx-filter" data-source={filter.source} data-negate={filter.negate || undefined}>
      <FilterPopover
        title="Edit tag filter"
        open={open}
        onOpenChange={setOpen}
        initial={filter}
        trigger={
          <button
            type="button"
            className="query-token-label"
            aria-label={`Edit filter ${text}`}
            title={`${sourceLabel(filter.source)} ${filter.key}`}
          >
            <span className="query-token-key">
              {filter.negate ? "!" : ""}
              {filter.key}
            </span>
            :<b>{filter.values.join(", ")}</b>
          </button>
        }
        tags={tagChoices(values.isError ? [] : values.data?.tags ?? [])}
        emptyNote={tagsNote(values)}
        onApply={onChange}
      />
      <button
        type="button"
        className="query-token-remove"
        aria-label={`Remove filter ${text}`}
        onClick={() => onChange(undefined)}
      >
        <svg viewBox="0 0 16 16" aria-hidden="true" focusable="false">
          <path d="M4.5 4.5l7 7m0-7l-7 7" />
        </svg>
      </button>
    </span>
  );
}

function intervalText(seconds: number) {
  return (
    INTERVALS.find((item) => item.seconds === seconds)?.label ??
    (seconds % 86400 === 0
      ? `${seconds / 86400}d`
      : seconds % 3600 === 0
        ? `${seconds / 3600}h`
        : seconds % 60 === 0
          ? `${seconds / 60}m`
          : `${seconds}s`)
  );
}

function IntervalSelect({
  value,
  autoSeconds,
  fits,
  onChange,
}: {
  value?: number;
  autoSeconds: number;
  fits: (seconds: number) => boolean;
  onChange: (seconds?: number) => void;
}) {
  const auto = `auto (${intervalText(autoSeconds)})`;
  return (
    <Select.Root
      value={value ? String(value) : AUTO}
      onValueChange={(next) => onChange(next === AUTO ? undefined : Number(next))}
    >
      <Select.Trigger aria-label="Interval" className="mx-select" />
      <Select.Content>
        <Select.Item value={AUTO} textValue={auto}>
          {auto}
        </Select.Item>
        {INTERVALS.map((item) => (
          <Select.Item
            key={item.seconds}
            value={String(item.seconds)}
            disabled={!fits(item.seconds)}
            hint={fits(item.seconds) ? undefined : "too many buckets"}
          >
            {item.label}
          </Select.Item>
        ))}
      </Select.Content>
    </Select.Root>
  );
}

function tagsNote(result: { isFetching: boolean; isError: boolean; error: unknown }) {
  if (result.isFetching) return "Loading tags…";
  if (result.isError) return `Tags could not load. ${explorerError(result.error).guidance}`;
  return "No tag keys in this time range.";
}

function QueryError({
  query,
  error,
  onRetry,
}: {
  query?: QueryId;
  error: unknown;
  onRetry: () => void;
}) {
  const { title, guidance } = explorerError(error);
  return (
    <div className="trace-pane-status">
      <Callout tone="error" title={query ? `Query ${query}: ${title}` : title}>
        <p>{guidance}</p>
        <Button onClick={onRetry}>Retry</Button>
      </Callout>
    </div>
  );
}

function rangeLabel(range: TimeRangeSpec): string {
  if (range.kind === "relative")
    return RELATIVE_RANGES.find((item) => item.key === range.key)!.label;
  const format = (ms: number) => new Date(ms).toISOString().slice(0, 16).replace("T", " ");
  return `${format(range.startMs)} → ${format(range.endMs)} UTC`;
}

function localInput(ms: number) {
  return new Date(ms).toISOString().slice(0, 16);
}

function RangePicker({
  range,
  onChange,
}: {
  range: TimeRangeSpec;
  onChange: (range: TimeRangeSpec) => void;
}) {
  const [open, setOpen] = useState(false);
  const [draft, setDraft] = useState({ start: "", end: "" });
  const [error, setError] = useState<string>();
  const openCustom = () => {
    const now = Date.now();
    const [start, end] =
      range.kind === "absolute"
        ? [range.startMs, range.endMs]
        : [
            now - RELATIVE_RANGES.find((item) => item.key === range.key)!.ms,
            now,
          ];
    setDraft({ start: localInput(start), end: localInput(end) });
    setError(undefined);
    setOpen(true);
  };
  const apply = (event: FormEvent) => {
    event.preventDefault();
    const startMs = Date.parse(`${draft.start}Z`);
    const endMs = Date.parse(`${draft.end}Z`);
    try {
      if (Number.isNaN(startMs) || Number.isNaN(endMs))
        throw new Error("Enter a start and an end time.");
      timeWindow({ kind: "absolute", startMs, endMs }, 0);
      onChange({ kind: "absolute", startMs, endMs });
      setOpen(false);
    } catch (problem) {
      setError(problem instanceof Error ? problem.message : "Check the time range.");
    }
  };
  return (
    <Popover.Root open={open} onOpenChange={setOpen}>
      <Popover.Anchor>
        <TimeRange>
          <select
            aria-label="Time range"
            value={range.kind === "relative" ? range.key : "absolute"}
            onChange={(event) => {
              if (event.target.value === "custom") openCustom();
              else
                onChange({ kind: "relative", key: event.target.value as RelativeRange });
            }}
          >
            {RELATIVE_RANGES.map((item) => (
              <option key={item.key} value={item.key}>
                {item.label}
              </option>
            ))}
            {range.kind === "absolute" ? (
              <option value="absolute">{rangeLabel(range)}</option>
            ) : null}
            <option value="custom">Custom range…</option>
          </select>
        </TimeRange>
      </Popover.Anchor>
      <Popover.Content align="end" className="mx-range-popover">
        <form onSubmit={apply} noValidate className="mx-range-form">
          <Field label="Start (UTC)">
            <TextField
              type="datetime-local"
              value={draft.start}
              onChange={(event) => setDraft((value) => ({ ...value, start: event.target.value }))}
            />
          </Field>
          <Field label="End (UTC)">
            <TextField
              type="datetime-local"
              value={draft.end}
              onChange={(event) => setDraft((value) => ({ ...value, end: event.target.value }))}
            />
          </Field>
          {error ? <p className="mx-form-error">{error}</p> : null}
          <div className="mx-form-actions">
            <Button type="button" variant="ghost" onClick={() => setOpen(false)}>
              Cancel
            </Button>
            <Button type="submit" variant="primary">
              Apply range
            </Button>
          </div>
        </form>
      </Popover.Content>
    </Popover.Root>
  );
}

function MetricPicker({
  names,
  query,
  onChange,
}: {
  names: UseQueryResult<Objects.O11yDiscoverMetricNamesResponse>;
  query: MetricQuery;
  onChange: (metric: string) => void;
}) {
  const options = names.isError ? undefined : names.data;
  return (
    <Combobox
      value={query.metric || null}
      itemToLabel={(value) => String(value)}
      allowCustomValue
      autoHighlight
      status={names.isError ? "error" : names.isPending ? "loading" : "idle"}
      onOpenChange={(open) => {
        if (open && names.isStale && !names.isFetching) void names.refetch();
      }}
      onValueChange={(value) => {
        if (typeof value === "string" && value && value !== query.metric) onChange(value);
      }}
    >
      <div className="mx-combobox mx-metric">
        <ComboboxInput aria-label="Metric" placeholder="Search metrics" spellCheck={false} />
        <ComboboxTrigger aria-label="Show metrics" className="mx-combobox-trigger">
          <Icon name="chevron-down" size={14} />
        </ComboboxTrigger>
      </div>
      <ComboboxContent className="sp-popover mx-listbox">
        <ComboboxEmpty>
          {(state) =>
            state.loading ? (
              <MetricNamesSkeleton />
            ) : names.isError
                ? "Metric names could not load. Type an exact name and press Enter."
                : state.empty
                  ? "No metric matches. Press Enter to graph the exact name typed."
                  : null
          }
        </ComboboxEmpty>
        <ComboboxList>
          {(options?.names ?? []).map((name) => (
            <ComboboxItem key={name} value={name} label={name} className="sp-menu-item mx-option">
              <span className="mx-option-name">{name}</span>
            </ComboboxItem>
          ))}
        </ComboboxList>
        {options?.truncation ? (
          <p className="mx-listbox-note">
            Showing the first {options.names.length} metrics by name. Type an exact name to
            graph another.
          </p>
        ) : null}
      </ComboboxContent>
    </Combobox>
  );
}

function sourceLabel(source: TagSource) {
  return source === "resource" ? "resource attribute" : "point attribute";
}

function filterText(filter: TagFilter) {
  return `${filter.negate ? "!" : ""}${filter.key}:${filter.values.join(", ")}`;
}

function FilterPopover({
  title,
  trigger,
  tags,
  emptyNote,
  initial,
  open: controlledOpen,
  onOpenChange,
  onApply,
}: {
  title: string;
  trigger: ReactElement;
  tags: TagChoices[];
  emptyNote: string;
  initial?: TagFilter;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  onApply: (filter: TagFilter) => void;
}) {
  const [localOpen, setLocalOpen] = useState(false);
  const open = controlledOpen ?? localOpen;
  const setOpen = onOpenChange ?? setLocalOpen;
  return (
    <Popover.Root open={open} onOpenChange={setOpen}>
      <Popover.Trigger asChild>{trigger}</Popover.Trigger>
      <Popover.Content className="mx-filter-popover" aria-label={title}>
        {open ? (
          <FilterForm
            initial={initial}
            tags={tags}
            emptyNote={emptyNote}
            onCancel={() => setOpen(false)}
            onApply={(filter) => {
              onApply(filter);
              setOpen(false);
            }}
          />
        ) : null}
      </Popover.Content>
    </Popover.Root>
  );
}

function FilterForm({
  initial,
  tags,
  emptyNote,
  onApply,
  onCancel,
}: {
  initial?: TagFilter;
  tags: TagChoices[];
  emptyNote: string;
  onApply: (filter: TagFilter) => void;
  onCancel: () => void;
}) {
  const [tag, setTag] = useState<TagRef | undefined>(
    initial ? { source: initial.source, key: initial.key } : undefined,
  );
  const [values, setValues] = useState<string[]>(initial?.values ?? []);
  const [negate, setNegate] = useState(initial?.negate ?? false);
  const choices = tag ? tags.find((item) => sameTag(item.tag, tag)) : undefined;
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (tag && values.length) onApply({ ...tag, values, negate });
  };
  return (
    <form className="mx-filter-form" onSubmit={submit} noValidate>
      {initial ? (
        <p className="mx-filter-tag">
          <span>{initial.key}</span>
          <small>{sourceLabel(initial.source)}</small>
        </p>
      ) : (
        <Combobox
          value={tag ? tagId(tag) : null}
          autoHighlight
          onValueChange={(value) => {
            const next = tags.find((item) => tagId(item.tag) === value)?.tag;
            setTag(next);
            setValues([]);
          }}
          itemToLabel={(value) =>
            tags.find((item) => tagId(item.tag) === value)?.tag.key ?? String(value)
          }
        >
          <div className="mx-combobox">
            <ComboboxInput aria-label="Tag key" placeholder="Tag key" spellCheck={false} />
            <ComboboxTrigger aria-label="Show tag keys" className="mx-combobox-trigger">
              <Icon name="chevron-down" size={14} />
            </ComboboxTrigger>
          </div>
          <ComboboxContent className="sp-popover mx-listbox">
            <ComboboxEmpty>{emptyNote}</ComboboxEmpty>
            <ComboboxList>
              {tags.map((item) => (
                <ComboboxItem
                  key={tagId(item.tag)}
                  value={tagId(item.tag)}
                  label={item.tag.key}
                  className="sp-menu-item mx-option"
                >
                  <span className="mx-option-name">{item.tag.key}</span>
                  <span className="mx-option-hint">{item.tag.source}</span>
                </ComboboxItem>
              ))}
            </ComboboxList>
          </ComboboxContent>
        </Combobox>
      )}
      <Combobox
        multiple
        allowCustomValue
        autoHighlight
        disabled={!tag}
        value={values}
        onValueChange={(next) =>
          setValues(Array.isArray(next) ? next.map(String).slice(0, MAX_FILTER_VALUES) : [])
        }
      >
        <ComboboxChips className="mx-combobox mx-values">
          <ComboboxValue>
            {(state) =>
              (state.value as string[]).map((value) => (
                <ComboboxChip key={value} value={value} className="mx-value-chip">
                  {value}
                  <ComboboxChipRemove aria-label={`Remove ${value}`} className="mx-value-remove">
                    ×
                  </ComboboxChipRemove>
                </ComboboxChip>
              ))
            }
          </ComboboxValue>
          <ComboboxInput aria-label="Tag values" placeholder={tag ? "Values" : "Choose a tag first"} spellCheck={false} />
        </ComboboxChips>
        <ComboboxContent className="sp-popover mx-listbox">
          <ComboboxEmpty>
            No listed value matches. Press Enter to use the text typed.
          </ComboboxEmpty>
          <ComboboxList>
            {(choices?.values ?? []).map((value) => (
              <ComboboxItem key={value} value={value} label={value} className="sp-menu-item mx-option">
                {value === "" ? <span className="mx-muted">(empty)</span> : value}
              </ComboboxItem>
            ))}
          </ComboboxList>
          {choices?.valuesTruncated ? (
            <p className="mx-listbox-note">More values exist. Type one and press Enter.</p>
          ) : null}
        </ComboboxContent>
      </Combobox>
      {values.length >= MAX_FILTER_VALUES ? (
        <p className="mx-listbox-note">A filter takes at most {MAX_FILTER_VALUES} values.</p>
      ) : null}
      <Switch label="Exclude these values" checked={negate} onCheckedChange={setNegate} />
      <div className="mx-form-actions">
        <Button type="button" variant="ghost" onClick={onCancel}>
          Cancel
        </Button>
        <Button type="submit" variant="primary" disabled={!tag || values.length === 0}>
          Apply filter
        </Button>
      </div>
    </form>
  );
}

function GroupBy({
  query,
  tags,
  emptyNote,
  change,
}: {
  query: MetricQuery;
  tags: TagChoices[];
  emptyNote: string;
  change: QueryChange;
}) {
  const toggle = (tag: TagRef, checked: boolean) =>
    change((current) => ({
      ...current,
      groupBy: checked
        ? [...current.groupBy.filter((item) => !sameTag(item, tag)), tag]
        : current.groupBy.filter((item) => !sameTag(item, tag)),
    }));
  return (
    <span className="mx-chips">
      {query.groupBy.length === 0 ? <span className="mx-word mx-muted">everything</span> : null}
      {query.groupBy.map((tag) => (
        <span key={tagId(tag)} className="query-token mx-group" data-source={tag.source}>
          <span className="query-token-label" title={sourceLabel(tag.source)}>
            <span className="query-token-key">{tag.key}</span>
          </span>
          <button
            type="button"
            className="query-token-remove"
            aria-label={`Stop grouping by ${tag.key}`}
            onClick={() => toggle(tag, false)}
          >
            <svg viewBox="0 0 16 16" aria-hidden="true" focusable="false">
              <path d="M4.5 4.5l7 7m0-7l-7 7" />
            </svg>
          </button>
        </span>
      ))}
      <Menu.Root>
        <Menu.Trigger asChild>
          <button type="button" className="mx-add" aria-label="Group by tag" disabled={!query.metric}>
            <Icon name="plus" size={14} />
          </button>
        </Menu.Trigger>
        <Menu.Content className="mx-group-menu">
          <Menu.Label>
            Group by
            {query.groupBy.length >= MAX_GROUP_BY ? ` (at most ${MAX_GROUP_BY} tags)` : ""}
          </Menu.Label>
          {tags.length === 0 ? (
            <Menu.Item disabled>{emptyNote}</Menu.Item>
          ) : (
            tags.map((item) => {
              const checked = query.groupBy.some((tag) => sameTag(tag, item.tag));
              return (
              <Menu.CheckboxItem
                key={tagId(item.tag)}
                checked={checked}
                disabled={!checked && query.groupBy.length >= MAX_GROUP_BY}
                closeOnSelect={false}
                hint={item.tag.source}
                textValue={item.tag.key}
                onCheckedChange={(checked) => toggle(item.tag, checked)}
              >
                {item.tag.key}
              </Menu.CheckboxItem>
              );
            })
          )}
        </Menu.Content>
      </Menu.Root>
    </span>
  );
}

function AggregationSelect({
  label,
  value,
  resolved,
  options,
  optionLabel,
  onChange,
}: {
  label: string;
  value?: string;
  resolved?: string;
  options: readonly string[];
  optionLabel: (option: string) => string;
  onChange: (value?: string) => void;
}) {
  return (
    <Select.Root
      value={value ?? AUTO}
      onValueChange={(next) => onChange(next === AUTO ? undefined : next)}
    >
      <Select.Trigger aria-label={label} className="mx-select" />
      <Select.Content>
        <Select.Item value={AUTO} textValue={resolved ? optionLabel(resolved) : "default"} hint="default">
          {resolved ? optionLabel(resolved) : "default"}
        </Select.Item>
        {value && !options.includes(value) ? (
          <Select.Item value={value}>{optionLabel(value)}</Select.Item>
        ) : null}
        {options.map((option) => (
          <Select.Item key={option} value={option}>
            {optionLabel(option)}
          </Select.Item>
        ))}
      </Select.Content>
    </Select.Root>
  );
}

function NoData({ hasFilters }: { hasFilters: boolean }) {
  return (
    <EmptyState
      compact
      title="No data in this range"
      description={
        hasFilters
          ? "No points matched the filters. Remove a filter or widen the time range."
          : "The metric has no points in this time range. Widen the time range or check the Collector's metrics pipeline."
      }
    />
  );
}

