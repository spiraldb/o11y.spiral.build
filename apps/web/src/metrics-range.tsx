import { useMemo, useRef, useState, type FormEvent } from "react";
import {
  O11yDeadlineExceededError,
  O11yInvalidArgumentError,
  O11yQueryBudgetExceededError,
  O11yUnavailableError,
  O11yUnsupportedQueryError,
  type Objects,
} from "@o11y/api";
import { Button, Callout, Field, TextField } from "@spiraldb/react/controls";
import { QueryField } from "./query-bar.tsx";
import { TimeSeriesView, type TimeSeries } from "@spiraldb/react/charts";
import type { BrowserRuntime } from "./auth.ts";
import { errorMessage } from "./errors.ts";
import { doubleText, plotValue } from "./metric-values.ts";
import { explicitQueryPolicy, useScopedQuery } from "./queries.ts";

const MAX_I64 = 9223372036854775807n;
const MAX_RANGE = 7n * 24n * 60n * 60n * 1000n;

export function evaluatedError(error: unknown): string {
  if (error instanceof O11yUnsupportedQueryError)
    return "This metric definition or query is unsupported or ambiguous. Evaluated ranges support gauges, cumulative sums and classic cumulative histograms; delta, exponential histograms and summaries are unsupported.";
  if (error instanceof O11yQueryBudgetExceededError)
    return "The complete evaluation exceeded a query budget. Narrow the range or increase the step. No partial result was returned.";
  if (error instanceof O11yUnavailableError)
    return "Metric evaluation is unavailable on this host. Try again later.";
  if (error instanceof O11yDeadlineExceededError)
    return "Evaluation exceeded the backend deadline. Narrow the range or simplify the query.";
  if (error instanceof O11yInvalidArgumentError)
    return "The query or millisecond range was not accepted. Check the PromQL, start, end and step.";
  return errorMessage(error);
}
function milliseconds(value: string): bigint {
  if (!/^\d+$/.test(value))
    throw new Error(
      "Use nonnegative decimal millisecond timestamps and a positive decimal step.",
    );
  const number = BigInt(value);
  if (number > MAX_I64)
    throw new Error("Milliseconds must fit a signed 64-bit integer.");
  return number;
}
export function rangeRequest(
  metricName: string,
  query: string,
  start: string,
  end: string,
  step: string,
  serviceName?: string,
): Objects.O11yQueryMetricRangeRequest {
  const first = milliseconds(start),
    last = milliseconds(end),
    interval = milliseconds(step);
  if (!metricName || !query.trim())
    throw new Error("Choose a metric and enter a PromQL query.");
  if (interval === 0n || first > last)
    throw new Error("Step must be positive and start must not follow end.");
  if (last - first > MAX_RANGE)
    throw new Error("Choose a range of at most 7 days.");
  if ((last - first) / interval + 1n > 10000n)
    throw new Error(
      "Choose at most 10,000 evaluation steps; increase the step or shorten the range.",
    );
  return {
    metricName,
    query: query.trim(),
    startTimeUnixMillis: first.toString(),
    endTimeUnixMillis: last.toString(),
    stepMillis: interval.toString(),
    ...(serviceName ? { serviceName } : {}),
  };
}
export function aliasQuery(alias: string): string {
  // Select the exact server-provided official name. Quoting is standard PromQL syntax,
  // not a second implementation of OTLP name translation.
  return `{__name__=${JSON.stringify(alias)}}`;
}
export function millisText(value: string): string {
  try {
    const milliseconds = BigInt(value);
    if (milliseconds < 0n || milliseconds > 8640000000000000n)
      return `${value} ms since epoch`;
    return new Date(Number(milliseconds)).toISOString();
  } catch {
    return "Invalid milliseconds";
  }
}
export function labelText(labels: readonly Objects.O11yMetricLabel[]): string {
  return labels.length
    ? labels
        .map((label) => `${label.name}=${JSON.stringify(label.value)}`)
        .join(", ")
    : "Unlabelled result";
}
export function rangePlot(
  series: readonly Objects.O11yMetricRangeSeries[],
  start: string,
  step: string,
) {
  const origin = BigInt(start);
  let plotted = 0,
    omitted = 0,
    gapBreaks = 0;
  const lines: TimeSeries[] = series.map((line, index) => {
    const x: (number | null)[] = [],
      y: (number | null)[] = [];
    let previous: bigint | undefined;
    for (const sample of line.samples) {
      const time = BigInt(sample.timeUnixMillis);
      if (previous !== undefined && time - previous > BigInt(step)) {
        x.push(null);
        y.push(null);
        gapBreaks++;
      }
      previous = time;
      const delta = BigInt(sample.timeUnixMillis) - origin;
      const value = plotValue(null, sample.valueBits);
      const available =
        delta >= 0n &&
        delta <= BigInt(Number.MAX_SAFE_INTEGER) &&
        value !== null;
      x.push(available ? Number(delta) / 1000 : null);
      y.push(available ? value : null);
      if (available) plotted++;
      else omitted++;
    }
    return {
      id: String(index),
      name: labelText(line.labels),
      x: { length: x.length, get: (row) => x[row] },
      y: { length: y.length, get: (row) => y[row] },
    };
  });
  return { lines, plotted, omitted, gapBreaks };
}
function supported(definition: Objects.O11yMetricDefinitionResponse) {
  return (
    definition.aliases.length > 0 &&
    (definition.family === "gauge" ||
      ((definition.family === "sum" || definition.family === "histogram") &&
        definition.aggregationTemporality === "cumulative"))
  );
}

export function MetricRangeExplorer({
  sink,
  runtime,
  initialName = "",
  initialService = "",
  initialStart,
  initialEnd,
}: {
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
  initialName?: string;
  initialService?: string;
  initialStart?: string;
  initialEnd?: string;
}) {
  const [name, setName] = useState(initialName);
  const [service, setService] = useState(initialService);
  const [requestedService, setRequestedService] = useState<string>();
  const [requestedName, setRequestedName] = useState<string>();
  const [definitionInvocation, setDefinitionInvocation] = useState("");
  const [validation, setValidation] = useState<string>();
  const definition = useScopedQuery(
    [
      "metric-definition",
      sink.id,
      requestedName,
      requestedService,
      definitionInvocation,
    ],
    (signal) =>
      runtime.api.describeMetric(
        sink.id,
        {
          metricName: requestedName!,
          ...(requestedService ? { serviceName: requestedService } : {}),
        },
        { signal },
      ),
    requestedName !== undefined,
    explicitQueryPolicy,
  );
  const filterMenu = useRef<HTMLDetailsElement>(null);
  const changeService = (value: string) => {
    setService(value);
    setRequestedName(undefined);
    setRequestedService(undefined);
    setValidation(undefined);
  };
  const load = (event: FormEvent) => {
    event.preventDefault();
    setValidation(undefined);
    const next = name;
    if (!next || new TextEncoder().encode(next).length > 1024) {
      setValidation(
        "Enter an exact raw metric name of at most 1,024 UTF-8 bytes.",
      );
      return;
    }
    const nextService = service;
    if (nextService && new TextEncoder().encode(nextService).length > 1024) {
      setValidation(
        "Use a resource service name of at most 1,024 UTF-8 bytes.",
      );
      return;
    }
    setDefinitionInvocation(crypto.randomUUID());
    setRequestedService(nextService || undefined);
    setRequestedName(next);
  };
  return (
    <section
      className="signal-explorer metrics-pane"
      aria-labelledby="evaluated-metrics-heading"
    >
      <h2 id="evaluated-metrics-heading" className="sp-sr-only">
        Evaluate a metric range
      </h2>
      <form className="query-row" onSubmit={load} noValidate>
        <QueryField
          tokens={
            service
              ? [
                  {
                    id: "service",
                    name: "service.name",
                    operator: "=",
                    value: service,
                    clear: () => changeService(""),
                  },
                ]
              : []
          }
          onEdit={() => {
            if (filterMenu.current) filterMenu.current.open = true;
          }}
        >
          <input
            aria-label="Raw metric name"
            title="Exact OTLP metric name."
            value={name}
            onChange={(event) => {
              setName(event.target.value);
              setRequestedName(undefined);
              setValidation(undefined);
            }}
            placeholder="Exact OTLP metric name"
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
            <Field
              label="Service name"
              hint="Exact resource service.name, applied before input limits and separate from PromQL label matching."
            >
              <TextField
                mono
                aria-label="Evaluation resource service"
                value={service}
                placeholder="All services"
                spellCheck={false}
                onChange={(event) => changeService(event.target.value)}
              />
            </Field>
          </div>
        </details>
        <Button type="submit">Load metric definition</Button>
      </form>
      {validation ? (
        <div className="log-notices">
          <Callout tone="error" title="Check metric name">
            {validation}
          </Callout>
        </div>
      ) : null}
      {!requestedName ? (
        <p className="trace-empty">
          Load the exact raw name to choose an official exporter alias.
          Evaluation runs only when requested.
        </p>
      ) : definition.isPending || definition.isFetching ? (
        <p className="trace-empty" role="status">
          Loading metric definition…
        </p>
      ) : definition.isError ? (
        <div className="trace-pane-status">
          <Callout tone="error" title="Could not describe metric">
            <p>{evaluatedError(definition.error)}</p>
            <Button onClick={() => void definition.refetch()}>
              Retry definition
            </Button>
          </Callout>
        </div>
      ) : definition.data?.metricName !== requestedName ? (
        <div className="trace-pane-status">
          <Callout tone="error" title="Metric definition mismatch">
            Reload the metric definition before evaluating.
          </Callout>
        </div>
      ) : !supported(definition.data) ? (
        <div className="trace-pane-status">
          <Callout tone="error" title="Unsupported metric definition">
            This view supports gauges, cumulative sums and classic cumulative
            histograms with official aliases. Delta, exponential histograms and
            summaries are unsupported.
          </Callout>
        </div>
      ) : (
        <RangeQuery
          key={`${sink.id}:${requestedName}:${requestedService ?? ""}:${definition.data.versionId}`}
          sink={sink}
          runtime={runtime}
          definition={definition.data}
          serviceName={requestedService}
          initialStart={initialStart}
          initialEnd={initialEnd}
        />
      )}
    </section>
  );
}
function RangeQuery({
  sink,
  runtime,
  definition,
  serviceName,
  initialStart,
  initialEnd,
}: {
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
  definition: Objects.O11yMetricDefinitionResponse;
  serviceName?: string;
  initialStart?: string;
  initialEnd?: string;
}) {
  const [alias, setAlias] = useState(definition.aliases[0]);
  const [query, setQuery] = useState(() => aliasQuery(definition.aliases[0]));
  const [end, setEnd] = useState(() => initialEnd ?? String(Date.now()));
  const [start, setStart] = useState(
    () => initialStart ?? String(Number(end) - 60 * 60 * 1000),
  );
  const [step, setStep] = useState(() => {
    const span = BigInt(end) - BigInt(start);
    return (
      [30000n, 60000n, 300000n, 900000n, 3600000n].find(
        (value) => span / value < 10000n,
      ) ?? 3600000n
    ).toString();
  });
  const [validation, setValidation] = useState<string>();
  const [request, setRequest] = useState<Objects.O11yQueryMetricRangeRequest>();
  const [rangeInvocation, setRangeInvocation] = useState("");
  const results = useScopedQuery(
    ["metric-range", sink.id, definition.metricName, request, rangeInvocation],
    (signal) => runtime.api.queryMetricRange(sink.id, request!, { signal }),
    request !== undefined,
    explicitQueryPolicy,
  );
  const submit = (event: FormEvent) => {
    event.preventDefault();
    setValidation(undefined);
    try {
      const next = rangeRequest(
        definition.metricName,
        query,
        start,
        end,
        step,
        serviceName,
      );
      setRangeInvocation(crypto.randomUUID());
      setRequest(next);
    } catch (error) {
      setValidation(
        error instanceof Error ? error.message : "Check range query fields.",
      );
    }
  };
  // Retiring the request clears/cancels its result immediately when any query input changes.
  const edit = (change: () => void) => {
    setRequest(undefined);
    setValidation(undefined);
    change();
  };
  return (
    <div className="range-query">
      <div className="metrics-definition">
        <strong>{definition.metricName}</strong>
        <span>
          {definition.family} · unit {definition.unit || "unspecified"}
          {definition.aggregationTemporality
            ? ` · ${definition.aggregationTemporality}`
            : ""}
          {definition.isMonotonic != null
            ? definition.isMonotonic
              ? " · monotonic"
              : " · non-monotonic"
            : ""}
        </span>
        <span>
          Source resource service:{" "}
          {serviceName === undefined
            ? "All resource services"
            : JSON.stringify(serviceName)}
          . This selection applies before PromQL evaluation.
        </span>
        <span className="topbar-grow" />
        <details className="log-menu log-menu-end">
          <summary>Definition snapshot and mapping</summary>
          <div className="log-menu-panel metrics-snapshot">
            <Snapshot
              tableId={definition.tableId}
              versionId={definition.versionId}
              engine={definition.engine}
              mapping={definition.mapping}
              protocolVersion={definition.protocolVersion}
            />
          </div>
        </details>
      </div>
      <form className="log-query metrics-builder" onSubmit={submit} noValidate>
        <label
          className="log-query-field"
          title="Returned by the official exporter mapping; choosing one resets the query."
        >
          <span className="log-query-key" aria-hidden="true">
            alias
          </span>
          <select
            aria-label="Official metric alias"
            value={alias}
            onChange={(event) =>
              edit(() => {
                setAlias(event.target.value);
                setQuery(aliasQuery(event.target.value));
              })
            }
          >
            {definition.aliases.map((name) => (
              <option key={name} value={name}>
                {name}
              </option>
            ))}
          </select>
        </label>
        <label
          className="log-query-text metrics-promql"
          title="Every selector must use an official alias of this one raw metric."
        >
          <span className="log-query-key" aria-hidden="true">
            PromQL
          </span>
          <input
            aria-label="PromQL query (advanced)"
            value={query}
            onChange={(event) => edit(() => setQuery(event.target.value))}
            spellCheck={false}
          />
        </label>
        <label className="log-query-field">
          <span className="log-query-key" aria-hidden="true">
            start ms
          </span>
          <input
            aria-label="Start milliseconds (inclusive)"
            inputMode="numeric"
            value={start}
            onChange={(event) => edit(() => setStart(event.target.value))}
          />
        </label>
        <label className="log-query-field">
          <span className="log-query-key" aria-hidden="true">
            end ms
          </span>
          <input
            aria-label="End milliseconds (inclusive)"
            inputMode="numeric"
            value={end}
            onChange={(event) => edit(() => setEnd(event.target.value))}
          />
        </label>
        <label className="log-query-field">
          <span className="log-query-key" aria-hidden="true">
            step ms
          </span>
          <input
            className="trace-limit"
            aria-label="Step milliseconds"
            inputMode="numeric"
            value={step}
            onChange={(event) => edit(() => setStep(event.target.value))}
          />
        </label>
        <Button type="submit" variant="primary" size="sm">
          Run evaluated range
        </Button>
        <details className="log-menu log-menu-end">
          <summary>Bounds</summary>
          <p className="log-menu-panel">
            Nonnegative signed-decimal millisecond bounds, at most 7 days and
            10,000 evaluation steps. The backend deadline is 20 seconds.
            Evaluated values use Prometheus float64 precision and can round raw
            int64 values; inspect Raw points for exact OTLP values.
          </p>
        </details>
      </form>
      {validation ? (
        <div className="log-notices">
          <Callout tone="error" title="Check range query">
            {validation}
          </Callout>
        </div>
      ) : null}
      <div
        className="metrics-results"
        role="region"
        aria-label="Evaluated range results"
        tabIndex={0}
      >
        {!request ? (
          <p className="trace-empty">
            Choose a range and run the query. There is no automatic refresh.
          </p>
        ) : results.isPending ? (
          <p className="trace-empty" role="status">
            Evaluating metric range…
          </p>
        ) : results.isError ? (
          <div className="trace-pane-status">
            <Callout tone="error" title="Could not evaluate metric range">
              <p>{evaluatedError(results.error)}</p>
              <Button onClick={() => void results.refetch()}>
                Retry evaluated range
              </Button>
            </Callout>
          </div>
        ) : results.data ? (
          <RangeResult data={results.data} request={request} />
        ) : null}
      </div>
    </div>
  );
}
function Snapshot({
  tableId,
  versionId,
  engine,
  mapping,
  protocolVersion,
}: Pick<
  Objects.O11yQueryMetricRangeResponse,
  "tableId" | "versionId" | "engine" | "mapping" | "protocolVersion"
>) {
  return (
    <dl>
      <dt>Table</dt>
      <dd>{tableId}</dd>
      <dt>Version</dt>
      <dd>{versionId}</dd>
      <dt>Engine</dt>
      <dd>{engine}</dd>
      <dt>Mapping</dt>
      <dd>{mapping}</dd>
      <dt>Protocol</dt>
      <dd>{protocolVersion}</dd>
    </dl>
  );
}
function RangeResult({
  data,
  request,
}: {
  data: Objects.O11yQueryMetricRangeResponse;
  request: Objects.O11yQueryMetricRangeRequest;
}) {
  const plot = useMemo(
    () =>
      rangePlot(data.series, request.startTimeUnixMillis, request.stepMillis),
    [data, request.startTimeUnixMillis, request.stepMillis],
  );
  const sampleCount = data.series.reduce(
    (count, series) => count + series.samples.length,
    0,
  );
  const span =
    Number(
      BigInt(request.endTimeUnixMillis) - BigInt(request.startTimeUnixMillis),
    ) / 1000;
  return (
    <>
      <div className="log-toolbar">
        <strong role="status">
          {data.series.length} evaluated series · {sampleCount} samples
        </strong>
      </div>
      {data.warnings.length ? (
        <Callout title="Evaluation warnings">
          <ul>
            {data.warnings.map((warning, index) => (
              <li key={index}>{warning}</li>
            ))}
          </ul>
        </Callout>
      ) : null}
      {data.infos.length ? (
        <Callout title="Evaluation information">
          <ul>
            {data.infos.map((info, index) => (
              <li key={index}>{info}</li>
            ))}
          </ul>
        </Callout>
      ) : null}
      {sampleCount === 0 ? (
        <p>
          Successful empty evaluation: no samples matched this query and range.
        </p>
      ) : (
        <>
          <p className="metrics-plot-note">
            {plot.plotted} plotted, {plot.omitted} omitted. Non-finite values
            and values outside safe chart coordinates (±9,007,199,254,740,991)
            remain in the table as gaps. {plot.gapBreaks} line breaks mark
            absent evaluation steps. Lines connect adjacent returned evaluation
            samples; they do not fill missing source data.
          </p>
          {plot.plotted ? (
            <TimeSeriesView
              title="Evaluated metric range"
              style={{ height: 300 }}
              series={plot.lines}
              xDomain={[0, span || 0.001]}
              timeOrigin={BigInt(request.startTimeUnixMillis) * 1_000_000n}
              xLabel="Evaluation time (UTC)"
              yLabel="Prometheus float64"
              formatX={(value) =>
                millisText(
                  (
                    BigInt(request.startTimeUnixMillis) +
                    BigInt(Math.round(value * 1000))
                  ).toString(),
                )
              }
            />
          ) : (
            <p>No finite safely plottable evaluation samples.</p>
          )}
        </>
      )}
      {data.series.map((series, index) => (
        <SeriesSamples
          key={`${data.versionId}:${index}`}
          series={series}
          index={index}
          initiallyOpen={data.series.length === 1}
        />
      ))}
      <details className="metrics-snapshot">
        <summary>Evaluation snapshot and engine</summary>
        <Snapshot {...data} />
      </details>
    </>
  );
}

function SeriesSamples({
  series,
  index,
  initiallyOpen,
}: {
  series: Objects.O11yMetricRangeSeries;
  index: number;
  initiallyOpen: boolean;
}) {
  const [open, setOpen] = useState(initiallyOpen);
  const [page, setPage] = useState(0);
  const pageSize = 100,
    start = page * pageSize,
    end = Math.min(start + pageSize, series.samples.length);
  return (
    <details
      className="metrics-series"
      open={open}
      onToggle={(event) => setOpen(event.currentTarget.open)}
    >
      <summary>
        Series {index + 1}: {labelText(series.labels)}
      </summary>
      {open ? (
        <>
          <p>
            Samples {series.samples.length ? start + 1 : 0}–{end} of{" "}
            {series.samples.length}
          </p>
          <div>
            <table className="data-table">
              <caption>
                Evaluated float64 samples for series {index + 1}; exact
                millisecond strings and returned IEEE-754 bits.
              </caption>
              <thead>
                <tr>
                  <th scope="col">Evaluation time (UTC)</th>
                  <th scope="col">Unix milliseconds</th>
                  <th scope="col">Float64 value</th>
                  <th scope="col">Float64 bits</th>
                </tr>
              </thead>
              <tbody>
                {series.samples.slice(start, end).map((sample, row) => (
                  <tr key={start + row}>
                    <td>{millisText(sample.timeUnixMillis)}</td>
                    <td>{sample.timeUnixMillis}</td>
                    <td>{doubleText(sample.valueBits)}</td>
                    <td>{sample.valueBits}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          {series.samples.length > pageSize ? (
            <div className="inline-actions">
              <Button
                disabled={page === 0}
                onClick={() => setPage((page) => page - 1)}
              >
                Previous samples
              </Button>
              <Button
                disabled={end === series.samples.length}
                onClick={() => setPage((page) => page + 1)}
              >
                Next samples
              </Button>
            </div>
          ) : null}
        </>
      ) : null}
    </details>
  );
}
