import {
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
  type KeyboardEvent,
  type PointerEvent,
  type ReactElement,
} from "react";
import { useLocation, useNavigate } from "react-router";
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
import { SERIES_HUES, seriesColor } from "@spiraldb/react/channels";
import { TimeSeriesPlot, type PlotSeries } from "@spiraldb/react/charts";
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
import type { BrowserRuntime } from "./auth.ts";
import {
  DEFAULT_QUERY,
  INTERVALS,
  RELATIVE_RANGES,
  timeAggregationLabel,
  MAX_FILTERS,
  MAX_FILTER_VALUES,
  MAX_GROUP_BY,
  chartLines,
  explorerError,
  encodeFilter,
  explorerSearch,
  familyDefault,
  spaceDefault,
  parseExplorerParams,
  sameTag,
  seriesRequest,
  tagChoices,
  tagId,
  timeAggregationsFor,
  timeLabel,
  timeTicks,
  timeWindow,
  timeseriesRequest,
  valueFormat,
  valueTicks,
  type ChartLine,
  type ExplorerQuery,
  type RelativeRange,
  type SpaceAggregation,
  type TagChoices,
  type TagFilter,
  type TagRef,
  type TagSource,
  type TimeAggregation,
  type ValueFormat,
} from "./metrics-explorer-model.ts";
import { ExplorerActions } from "./shell.tsx";
import { TimeRange } from "./query-bar.tsx";
import {
  ExplorationVisibility,
  explicitQueryPolicy,
  useScopedQuery,
} from "./queries.ts";
import "./metrics-explorer.css";

const LIVE_INTERVAL_MS = 30_000;
const AUTO = "auto";

type Update = (change: (query: ExplorerQuery) => ExplorerQuery) => void;

/**
 * The query is state seeded from the URL and mirrored back while this panel is visible. Visited
 * panels stay mounted, and sidebar links carry no search, so returning to Metrics restores it.
 */
function useExplorerUrl(isVisible: boolean): [ExplorerQuery, Update] {
  const location = useLocation();
  const navigate = useNavigate();
  const [query, setQuery] = useState(() =>
    parseExplorerParams(new URLSearchParams(location.search)),
  );
  const written = useRef<string>(undefined);
  const wanted = explorerSearch(query);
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
      setQuery(parseExplorerParams(new URLSearchParams(search)));
      return;
    }
    written.current = wanted;
    void navigate({ search: wanted ? `?${wanted}` : "" }, { replace: true });
  }, [isVisible, navigate, search, wanted]);
  return [query, setQuery];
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

export function MetricExplorer({
  sink,
  runtime,
}: {
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
}) {
  const isVisible = useContext(ExplorationVisibility);
  const pageVisible = usePageVisible();
  const [query, update] = useExplorerUrl(isVisible);
  const [live, setLive] = useState(false);
  const isLive = live && query.range.kind === "relative";
  const queryText = explorerSearch(query);

  const timeseries = useScopedQuery(
    ["metric-timeseries", sink.id, queryText],
    (signal) =>
      runtime.api.queryMetricTimeseries(sink.id, timeseriesRequest(query, Date.now()), {
        signal,
      }),
    query.metric !== "",
    explicitQueryPolicy,
    () => (isLive && pageVisible ? LIVE_INTERVAL_MS : false),
  );
  const seriesKey = explorerSearch({
    ...query,
    groupBy: [],
    timeAggregation: undefined,
    spaceAggregation: undefined,
    intervalSeconds: undefined,
  });
  const series = useScopedQuery(
    ["metric-series", sink.id, seriesKey],
    (signal) =>
      runtime.api.searchMetricSeries(sink.id, seriesRequest(query, Date.now()), { signal }),
    query.metric !== "",
    explicitQueryPolicy,
  );

  // Edits change the query key and leave the new entry empty; keep the last chart of the same
  // metric on screen, marked as updating, until the new one arrives.
  const [retained, setRetained] = useState<{
    metric: string;
    data: Objects.O11yQueryMetricTimeseriesResponse;
  }>();
  useEffect(() => {
    if (timeseries.data) setRetained({ metric: query.metric, data: timeseries.data });
  }, [timeseries.data, query.metric]);
  const data =
    timeseries.data ??
    (timeseries.isFetching && retained?.metric === query.metric ? retained.data : undefined);

  const tags = useMemo(() => tagChoices(series.data?.tags ?? []), [series.data]);
  // A window without series returns no definition; the series search may still name one.
  const shape = data?.definition ?? series.data?.definitions[0];

  return (
    <section className="signal-explorer metrics-pane mx" aria-labelledby="mx-heading">
      <h2 id="mx-heading" className="sp-sr-only">
        Metric explorer
      </h2>
      <ExplorerActions>
        <RangePicker
          range={query.range}
          onChange={(range) => update((current) => ({ ...current, range }))}
        />
        <Switch
          className="mx-live"
          label="Live"
          checked={isLive}
          disabled={query.range.kind !== "relative"}
          title={
            query.range.kind === "relative"
              ? `Refresh every ${LIVE_INTERVAL_MS / 1000} seconds while this tab is visible`
              : "Live refresh needs a relative time range"
          }
          onCheckedChange={setLive}
        />
        <IconButton
          label="Refresh"
          icon={<Icon name="refresh" size={16} />}
          disabled={!query.metric}
          onClick={() => {
            void timeseries.refetch();
          }}
        />
      </ExplorerActions>
      <div className="mx-query" role="group" aria-label="Metric query">
        <span className="mx-word">Graph</span>
        <MetricPicker
          sink={sink}
          runtime={runtime}
          query={query}
          onChange={(metric) =>
            update((current) => ({
              ...current,
              metric,
              filters: [],
              groupBy: [],
              timeAggregation: undefined,
              spaceAggregation: undefined,
            }))
          }
        />
        <span className="mx-word">from</span>
        <FilterList
          sink={sink}
          runtime={runtime}
          query={query}
          tags={tags}
          tagsNote={tagsNote(series)}
          update={update}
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
            update((current) => ({
              ...current,
              spaceAggregation: spaceAggregation as SpaceAggregation | undefined,
            }))
          }
        />
        <span className="mx-word">by</span>
        <GroupBy query={query} tags={tags} emptyNote={tagsNote(series)} update={update} />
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
            update((current) => ({
              ...current,
              timeAggregation: timeAggregation as TimeAggregation | undefined,
            }))
          }
        />
        <span className="mx-clause">
          <span className="mx-word">every</span>
          <IntervalSelect
            value={query.intervalSeconds}
            resolvedNanos={data?.intervalNanos}
            onChange={(intervalSeconds) => update((current) => ({ ...current, intervalSeconds }))}
          />
        </span>
      </div>
      <div className="mx-results" role="region" aria-label="Metric chart" tabIndex={0}>
        {!query.metric ? (
          <EmptyState
            title="Choose a metric to graph"
            description="Pick a metric name, then narrow it with tag filters and split it with group by. Choices come from the series seen in the selected time range."
          />
        ) : timeseries.isError ? (
          <QueryError error={timeseries.error} onRetry={() => void timeseries.refetch()} />
        ) : !data ? (
          <EmptyState title="Loading metric…" loading compact />
        ) : (
          <ChartResult
            metric={query.metric}
            data={data}
            updating={timeseries.isFetching}
            series={series.data}
            hasFilters={query.filters.length > 0}
          />
        )}
      </div>
    </section>
  );
}

function tagsNote(result: { isFetching: boolean; isError: boolean; error: unknown }) {
  if (result.isFetching) return "Loading tags…";
  if (result.isError) return `Tags could not load. ${explorerError(result.error).guidance}`;
  return "No tag keys in this time range.";
}

function QueryError({ error, onRetry }: { error: unknown; onRetry: () => void }) {
  const { title, guidance } = explorerError(error);
  return (
    <div className="trace-pane-status">
      <Callout tone="error" title={title}>
        <p>{guidance}</p>
        <Button onClick={onRetry}>Retry</Button>
      </Callout>
    </div>
  );
}

function rangeLabel(range: ExplorerQuery["range"]): string {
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
  range: ExplorerQuery["range"];
  onChange: (range: ExplorerQuery["range"]) => void;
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
  sink,
  runtime,
  query,
  onChange,
}: {
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
  query: ExplorerQuery;
  onChange: (metric: string) => void;
}) {
  const [opened, setOpened] = useState(false);
  const names = useScopedQuery(
    ["metric-names", sink.id, explorerSearch({ ...DEFAULT_QUERY, range: query.range })],
    (signal) =>
      runtime.api.discoverMetricNames(
        sink.id,
        { ...timeWindow(query.range, Date.now()), limit: 200 },
        { signal },
      ),
    opened,
    explicitQueryPolicy,
  );
  const definitions = useMemo(() => {
    const byName = new Map<string, Objects.O11yMetricNameDescriptor[]>();
    for (const definition of names.data?.definitions ?? [])
      byName.set(definition.metricName, [...(byName.get(definition.metricName) ?? []), definition]);
    return [...byName.entries()];
  }, [names.data]);
  return (
    <Combobox
      value={query.metric || null}
      itemToLabel={(value) => String(value)}
      allowCustomValue
      autoHighlight
      onOpenChange={(open) => {
        if (open) setOpened(true);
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
          {names.isFetching
            ? "Loading metric names…"
            : names.isError
              ? "Metric names could not load. Type an exact name and press Enter."
              : "No metric matches. Press Enter to graph the exact name typed."}
        </ComboboxEmpty>
        <ComboboxList>
          {definitions.map(([name, variants]) => (
            <ComboboxItem key={name} value={name} label={name} className="sp-menu-item mx-option">
              <span className="mx-option-name">{name}</span>
              <span className="mx-option-hint">
                {variants
                  .map(
                    (variant) =>
                      `${variant.family}${variant.unit ? ` · ${variant.unit}` : ""}`,
                  )
                  .join(" | ")}
              </span>
            </ComboboxItem>
          ))}
        </ComboboxList>
        {names.data?.truncation ? (
          <p className="mx-listbox-note">
            Showing the first metrics found. Type an exact name to graph another.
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

function FilterList({
  sink,
  runtime,
  query,
  tags,
  tagsNote,
  update,
}: {
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
  query: ExplorerQuery;
  tags: TagChoices[];
  tagsNote: string;
  update: Update;
}) {
  const replace = (index: number, filter?: TagFilter) =>
    update((current) => ({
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
          update((current) =>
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
  filter,
  index,
  onChange,
}: {
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
  query: ExplorerQuery;
  filter: TagFilter;
  index: number;
  onChange: (filter?: TagFilter) => void;
}) {
  const [open, setOpen] = useState(false);
  // Values for this tag without this chip's own filter, so another value can be added.
  const others = { ...query, filters: query.filters.filter((_, at) => at !== index) };
  const values = useScopedQuery(
    ["metric-series", sink.id, explorerSearch({ ...others, groupBy: [], timeAggregation: undefined, spaceAggregation: undefined, intervalSeconds: undefined })],
    (signal) =>
      runtime.api.searchMetricSeries(sink.id, seriesRequest(others, Date.now()), { signal }),
    open,
    explicitQueryPolicy,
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
        tags={tagChoices(values.data?.tags ?? [])}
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
  update,
}: {
  query: ExplorerQuery;
  tags: TagChoices[];
  emptyNote: string;
  update: Update;
}) {
  const toggle = (tag: TagRef, checked: boolean) =>
    update((current) => ({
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

function intervalText(nanos: string) {
  const seconds = Number(BigInt(nanos) / 1_000_000_000n);
  return (
    INTERVALS.find((item) => item.seconds === seconds)?.label ??
    (seconds % 3600 === 0
      ? `${seconds / 3600}h`
      : seconds % 60 === 0
        ? `${seconds / 60}m`
        : `${seconds}s`)
  );
}

function IntervalSelect({
  value,
  resolvedNanos,
  onChange,
}: {
  value?: number;
  resolvedNanos?: string;
  onChange: (seconds?: number) => void;
}) {
  const auto = resolvedNanos && !value ? `auto (${intervalText(resolvedNanos)})` : "auto";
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
          <Select.Item key={item.seconds} value={String(item.seconds)}>
            {item.label}
          </Select.Item>
        ))}
      </Select.Content>
    </Select.Root>
  );
}

function lineColor(index: number) {
  return seriesColor(index % SERIES_HUES);
}

interface ChartResultProps {
  metric: string;
  data: Objects.O11yQueryMetricTimeseriesResponse;
  updating: boolean;
  series?: Objects.O11ySearchMetricSeriesResponse;
  hasFilters: boolean;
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

/** A window without series has no definition or aggregations; it is an empty result. */
function ChartResult(props: ChartResultProps) {
  const { data, updating, hasFilters } = props;
  const { definition, timeAggregation, spaceAggregation } = data;
  if (!definition || !timeAggregation || !spaceAggregation)
    return (
      <div className="mx-result" data-updating={updating || undefined}>
        <div className="log-toolbar mx-summary">
          <strong role="status">
            No series in this range{updating ? " · Updating…" : ""}
          </strong>
        </div>
        <NoData hasFilters={hasFilters} />
      </div>
    );
  return (
    <ChartBody
      {...props}
      definition={definition}
      timeAggregation={timeAggregation}
      spaceAggregation={spaceAggregation}
    />
  );
}

function ChartBody({
  metric,
  data,
  updating,
  series,
  hasFilters,
  definition,
  timeAggregation,
  spaceAggregation,
}: ChartResultProps & {
  definition: Objects.O11yMetricNameDescriptor;
  timeAggregation: string;
  spaceAggregation: string;
}) {
  const { lines, total } = useMemo(() => chartLines(data, metric), [data, metric]);
  const format = useMemo(
    () => valueFormat(definition.unit, definition.family, timeAggregation),
    [definition, timeAggregation],
  );
  const [isolated, setIsolated] = useState<string>();
  const selected = lines.some((line) => line.id === isolated) ? isolated : undefined;
  const definitions = series?.definitions.length ?? 1;
  return (
    <div className="mx-result" data-updating={updating || undefined}>
      <div className="log-toolbar mx-summary">
        <strong role="status">
          {data.series.length.toLocaleString()} {data.series.length === 1 ? "line" : "lines"} from{" "}
          {data.matchedSeries.toLocaleString()} series
          {updating ? " · Updating…" : ""}
        </strong>
        <span>
          {definition.metricName} · {definition.family}
          {definition.unit ? ` · ${definition.unit}` : ""} ·{" "}
          {timeAggregationLabel(timeAggregation as TimeAggregation, definition.family) ??
            timeAggregation}
          , {spaceAggregation} across series · every {intervalText(data.intervalNanos)}
        </span>
        {total > lines.length ? (
          <span className="log-result-limit">
            Showing the top {lines.length} of {total.toLocaleString()} lines by average. Filter or
            group by fewer tags to see the rest.
          </span>
        ) : null}
        {definitions > 1 ? (
          <span className="log-result-limit">
            This metric has {definitions} definitions in this range; the chart uses{" "}
            {definition.unit || "no unit"} ({definition.family}).
          </span>
        ) : null}
      </div>
      {lines.length === 0 || lines.every((line) => line.avg === null) ? (
        <NoData hasFilters={hasFilters} />
      ) : (
        <>
          <MetricChart
            metric={metric}
            data={data}
            lines={lines}
            format={format}
            selected={selected}
            onSelect={(id) => setIsolated((current) => (current === id ? undefined : id))}
          />
          <Legend
            lines={lines}
            format={format}
            selected={selected}
            onSelect={(id) => setIsolated((current) => (current === id ? undefined : id))}
          />
        </>
      )}
    </div>
  );
}

const TOOLTIP_ROWS = 10;

function MetricChart({
  metric,
  data,
  lines,
  format,
  selected,
  onSelect,
}: {
  metric: string;
  data: Objects.O11yQueryMetricTimeseriesResponse;
  lines: ChartLine[];
  format: ValueFormat;
  selected?: string;
  onSelect: (id: string) => void;
}) {
  const intervalSeconds = Number(BigInt(data.intervalNanos)) / 1e9;
  const startMs = Number(BigInt(data.startTimeUnixNano) / 1_000_000n);
  const intervalMs = intervalSeconds * 1000;
  const lastX = Math.max(data.bucketCount - 1, 1) * intervalSeconds;
  const [hover, setHover] = useState<number | null>(null);
  const x = useMemo(
    () => ({ length: data.bucketCount, get: (index: number) => index * intervalSeconds }),
    [data.bucketCount, intervalSeconds],
  );
  const plotted: PlotSeries[] = useMemo(
    () =>
      lines.map((line, index) => ({
        id: line.id,
        name: line.name,
        color: lineColor(index),
        x,
        y: { length: line.values.length, get: (row: number) => line.values[row] },
      })),
    [lines, x],
  );
  const extent = useMemo(() => {
    let min = Infinity,
      max = -Infinity;
    for (const line of lines)
      for (const value of line.values)
        if (value !== null) {
          min = Math.min(min, value);
          max = Math.max(max, value);
        }
    return valueTicks(min, max, format.tickStep);
  }, [lines, format]);
  const xDomain = useMemo((): [number, number] => [0, lastX], [lastX]);
  const yDomain = extent.domain;
  const endMs = startMs + lastX * 1000;
  const ticks = timeTicks(startMs, endMs);
  const bucketAt = (ratio: number) =>
    Math.max(0, Math.min(data.bucketCount - 1, Math.round((ratio * lastX) / intervalSeconds)));
  const move = (event: PointerEvent<HTMLDivElement>) => {
    const rect = event.currentTarget.getBoundingClientRect();
    if (!rect.width) return;
    setHover(bucketAt((event.clientX - rect.left) / rect.width));
  };
  const keys = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
    event.preventDefault();
    setHover((current) =>
      Math.max(
        0,
        Math.min(
          data.bucketCount - 1,
          (current ?? (event.key === "ArrowLeft" ? data.bucketCount : -1)) +
            (event.key === "ArrowLeft" ? -1 : 1),
        ),
      ),
    );
  };
  const percentX = (seconds: number) => (seconds / lastX) * 100;
  const percentY = (value: number) => ((yDomain[1] - value) / (yDomain[1] - yDomain[0] || 1)) * 100;
  const hovered =
    hover === null
      ? []
      : lines
          .map((line, index) => ({ line, index, value: line.values[hover] }))
          .filter((item) => item.value !== null)
          .sort((a, b) =>
            a.line.id === selected ? -1 : b.line.id === selected ? 1 : b.value! - a.value!,
          );
  return (
    <div className="mx-chart">
      <div className="mx-chart-y" aria-hidden="true">
        {extent.ticks.map((tick) => (
          <span key={tick} style={{ top: `${percentY(tick)}%` }}>
            {format.format(tick, extent.step)}
          </span>
        ))}
      </div>
      <div
        className="mx-chart-plot"
        tabIndex={0}
        aria-label={`Chart cursor. Use the left and right arrow keys to read values${format.label ? ` in ${format.label}` : ""}.`}
        onPointerMove={move}
        onPointerLeave={() => setHover(null)}
        onKeyDown={keys}
        onBlur={() => setHover(null)}
      >
        <div className="mx-chart-grid" aria-hidden="true">
          {extent.ticks.map((tick) => (
            <i key={tick} style={{ top: `${percentY(tick)}%` }} />
          ))}
        </div>
        <TimeSeriesPlot
          series={plotted}
          xDomain={xDomain}
          yDomain={yDomain}
          label={`${metric} over time`}
          selectedSeriesIds={selected ? [selected] : undefined}
          onSelectSeries={onSelect}
        />
        {hover !== null ? (
          <>
            <div
              className="sp-hover-line"
              style={{ left: `${percentX(hover * intervalSeconds)}%` }}
            />
            <div
              className="mx-tooltip"
              role="status"
              data-side={percentX(hover * intervalSeconds) > 55 ? "left" : "right"}
              style={{ left: `${percentX(hover * intervalSeconds)}%` }}
            >
              <strong>{new Date(startMs + hover * intervalMs).toISOString().replace("T", " ").slice(0, 19)} UTC</strong>
              {hovered.length === 0 ? <span className="mx-muted">No data in this bucket</span> : null}
              {hovered.slice(0, TOOLTIP_ROWS).map(({ line, index, value }) => (
                <span key={line.id} className="mx-tooltip-row" data-selected={line.id === selected || undefined}>
                  <i style={{ background: lineColor(index) }} />
                  <span className="mx-tooltip-name">{line.name}</span>
                  <b>{format.format(value!)}</b>
                </span>
              ))}
              {hovered.length > TOOLTIP_ROWS ? (
                <span className="mx-muted">and {hovered.length - TOOLTIP_ROWS} more</span>
              ) : null}
            </div>
          </>
        ) : null}
      </div>
      <div className="mx-chart-x" aria-hidden="true">
        {ticks.map((tick) => (
          <span key={tick} style={{ left: `${percentX((tick - startMs) / 1000)}%` }}>
            {timeLabel(tick, endMs - startMs)}
          </span>
        ))}
      </div>
      <span className="mx-chart-unit">{format.label ? `${format.label} · ` : ""}UTC</span>
    </div>
  );
}

function Legend({
  lines,
  format,
  selected,
  onSelect,
}: {
  lines: ChartLine[];
  format: ValueFormat;
  selected?: string;
  onSelect: (id: string) => void;
}) {
  const show = (value: number | null) => (value === null ? "—" : format.format(value));
  return (
    <table className="data-table mx-legend">
      <caption className="sp-sr-only">
        Lines on the chart, highest average first. Select one to highlight it.
      </caption>
      <thead>
        <tr>
          <th scope="col">Group</th>
          <th scope="col">Series</th>
          <th scope="col">Avg</th>
          <th scope="col">Min</th>
          <th scope="col">Max</th>
          <th scope="col">Last</th>
        </tr>
      </thead>
      <tbody>
        {lines.map((line, index) => (
          <tr key={line.id} data-selected={line.id === selected || undefined} data-muted={(selected && line.id !== selected) || undefined}>
            <th scope="row">
              <button
                type="button"
                className="mx-legend-name"
                aria-pressed={line.id === selected}
                onClick={() => onSelect(line.id)}
              >
                <i style={{ background: lineColor(index) }} aria-hidden="true" />
                {line.group.length ? (
                  line.group.map((tag) => (
                    <span key={tagId(tag)} className="mx-legend-tag" data-source={tag.source}>
                      <span>{tag.key}:</span>
                      {tag.value === "" ? <em>N/A</em> : tag.value}
                    </span>
                  ))
                ) : (
                  <span>{line.name}</span>
                )}
              </button>
            </th>
            <td>{line.seriesCount.toLocaleString()}</td>
            <td>{show(line.avg)}</td>
            <td>{show(line.min)}</td>
            <td>{show(line.max)}</td>
            <td>{show(line.last)}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

