import { useMemo, useState, type FormEvent } from "react";
import type { Objects } from "@o11y/api";
import {
  Button,
  Callout,
  Field,
  NativeSelect,
  TextField,
} from "@spiraldb/react/controls";
import { ScatterPlot, type PlotSeries } from "@spiraldb/react/charts";
import type { BrowserRuntime } from "./auth.ts";
import { errorMessage } from "./errors.ts";
import { timestamp } from "./logs.tsx";
import { explicitQueryPolicy, useScopedQuery } from "./queries.ts";

import { doubleText, plotValue } from "./metric-values.ts";
import { MetricRangeExplorer } from "./metrics-range.tsx";
import {
  MetricDiscovery,
  type DiscoveredMetricSelection,
} from "./metrics-discovery.tsx";

export { doubleFromBits, doubleText, plotValue } from "./metric-values.ts";

type Point = Objects.O11yMetricPoint;
export function preparePlot(points: readonly Point[], key: string) {
  const selected = points.filter((point) => point.seriesKey === key);
  const times = selected
    .map((point) => BigInt(point.timeUnixNano))
    .filter((time) => time > 0n);
  const origin = times.reduce(
    (minimum, time) => (time < minimum ? time : minimum),
    times[0] ?? 0n,
  );
  let plotted = 0;
  const x: (number | null)[] = [],
    y: (number | null)[] = [];
  for (const point of selected) {
    const delta = BigInt(point.timeUnixNano) - origin;
    const value =
      (point.flags & 1) !== 0
        ? null
        : plotValue(point.valueInt, point.valueDoubleBits);
    const available =
      BigInt(point.timeUnixNano) > 0n &&
      delta >= 0n &&
      delta <= BigInt(Number.MAX_SAFE_INTEGER) &&
      value !== null;
    x.push(available ? Number(delta) / 1_000_000_000 : null);
    y.push(available ? value : null);
    if (available) plotted++;
  }
  const series: PlotSeries[] = [
    {
      id: key,
      name: selected[0]?.metricName ?? "Raw observations",
      x: { length: x.length, get: (index) => x[index] },
      y: { length: y.length, get: (index) => y[index] },
    },
  ];
  return {
    series,
    origin: origin.toString(),
    plotted,
    omitted: selected.length - plotted,
  };
}

const SERIES_KEY_PREFIX = Array.from(
  new TextEncoder().encode("o11y/otel-series/v1\0"),
  (byte) => byte.toString(16).padStart(2, "0"),
).join("");
const MAX_SERIES_KEY_HEX = 64 * 1024 * 2;

export function metricRequest(
  name: string,
  minutes: string,
  service: string,
  limit: string,
  now = Date.now(),
  mode: "name" | "series" = "name",
): Objects.O11ySearchMetricPointsRequest {
  if (!(mode === "series" ? name.trim() : name))
    throw new Error(
      mode === "name"
        ? "Enter an exact metric name."
        : "Enter an exact series key.",
    );
  const seriesKey = mode === "series" ? name.trim() : undefined;
  if (
    seriesKey &&
    (seriesKey.length > MAX_SERIES_KEY_HEX ||
      seriesKey.length % 2 !== 0 ||
      !/^[0-9a-f]+$/.test(seriesKey) ||
      !seriesKey.startsWith(SERIES_KEY_PREFIX))
  )
    throw new Error(
      "Use the versioned canonical series key in lowercase, even-length hex (at most 64 KiB decoded). Copy it from point details.",
    );
  if (
    (mode === "name" && new TextEncoder().encode(name).length > 1024) ||
    new TextEncoder().encode(service).length > 1024
  )
    throw new Error(
      "Metric and resource service names must fit 1,024 UTF-8 bytes.",
    );
  const rows = Number(limit),
    window = Number(minutes);
  if (!Number.isInteger(rows) || rows < 1 || rows > 1000)
    throw new Error("Choose a point limit from 1 to 1,000.");
  if (![15, 60, 360, 1440, 10080].includes(window))
    throw new Error("Choose a supported time window.");
  return {
    metricName: mode === "name" ? name : undefined,
    seriesKey,
    serviceName: service || undefined,
    startTimeUnixNano: (BigInt(now - window * 60_000) * 1_000_000n).toString(),
    endTimeUnixNano: (BigInt(now) * 1_000_000n).toString(),
    limit: rows,
  };
}

function RawMetricsExplorer({
  sink,
  runtime,
  initialName = "",
  initialService = "",
  initialMinutes = "60",
}: {
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
  initialName?: string;
  initialService?: string;
  initialMinutes?: string;
}) {
  const [name, setName] = useState(initialName);
  const [selectorMode, setSelectorMode] = useState<"name" | "series">("name");
  const [minutes, setMinutes] = useState(initialMinutes);
  const [service, setService] = useState(initialService);
  const [limit, setLimit] = useState("200");
  const [validation, setValidation] = useState<string>();
  const [request, setRequest] =
    useState<Objects.O11ySearchMetricPointsRequest>();
  const [selection, setSelection] = useState("");
  const [invocation, setInvocation] = useState("");
  const edit = (change: () => void) => {
    setRequest(undefined);
    setSelection("");
    setValidation(undefined);
    change();
  };
  const results = useScopedQuery(
    ["metric-points", sink.id, request, invocation],
    (signal) => runtime.api.searchMetricPoints(sink.id, request!, { signal }),
    request !== undefined && !!sink.metrics,
    explicitQueryPolicy,
  );
  const submit = (event: FormEvent) => {
    event.preventDefault();
    setValidation(undefined);
    try {
      const next = metricRequest(
        name,
        minutes,
        service,
        limit,
        Date.now(),
        selectorMode,
      );
      setInvocation(crypto.randomUUID());
      setRequest(next);
    } catch (error) {
      setValidation(
        error instanceof Error ? error.message : "Check the metric filters.",
      );
    }
  };
  const data = results.data;
  const seriesByKey = useMemo(
    () =>
      new Map(
        data?.points.map((point) => [point.seriesKey, point] as const) ?? [],
      ),
    [data],
  );
  const seriesKeys = [...seriesByKey.keys()];
  const key = seriesKeys.includes(selection)
    ? selection
    : (seriesKeys[0] ?? "");
  const plot = useMemo(() => preparePlot(data?.points ?? [], key), [data, key]);
  if (!sink.metrics) return null;
  return (
    <section className="signal-explorer panel" aria-labelledby="metrics-heading">
      <div className="section-heading">
        <h2 id="metrics-heading">Explore metric points</h2>
        <span className="hint">Raw observations · stored order</span>
      </div>
      <form className="explorer-filters log-filters" onSubmit={submit}>
        <Field label="Metric selector">
          <NativeSelect
            value={selectorMode}
            onChange={(event) =>
              edit(() =>
                setSelectorMode(event.target.value as "name" | "series"),
              )
            }
          >
            <option value="name">Exact metric name</option>
            <option value="series">Exact series key</option>
          </NativeSelect>
        </Field>
        <Field
          label={
            selectorMode === "name" ? "Exact metric name" : "Exact series key"
          }
          hint={
            selectorMode === "series"
              ? "Versioned canonical bytes in lowercase hex, up to 64 KiB decoded. Copy the full key from point details."
              : undefined
          }
        >
          <TextField
            value={name}
            onChange={(event) => edit(() => setName(event.target.value))}
            placeholder={
              selectorMode === "name"
                ? "http.server.request.duration"
                : "Canonical lowercase hex key"
            }
            required
          />
        </Field>
        <Field label="Metric time window">
          <NativeSelect
            value={minutes}
            onChange={(event) => edit(() => setMinutes(event.target.value))}
          >
            <option value="15">Last 15 minutes</option>
            <option value="60">Last hour</option>
            <option value="360">Last 6 hours</option>
            <option value="1440">Last 24 hours</option>
            <option value="10080">Last 7 days</option>
          </NativeSelect>
        </Field>
        <Field label="Metric service name">
          <TextField
            value={service}
            onChange={(event) => edit(() => setService(event.target.value))}
            placeholder="All services"
          />
        </Field>
        <Field label="Point limit">
          <TextField
            type="number"
            min={1}
            max={1000}
            step={1}
            value={limit}
            onChange={(event) => edit(() => setLimit(event.target.value))}
            required
          />
        </Field>
        <Button type="submit" variant="primary">
          Search points
        </Button>
      </form>
      <div
        className="explorer-results"
        role="region"
        aria-label="Metric search results"
        tabIndex={0}
      >
        {validation ? (
          <Callout tone="error" title="Check metric filters">
            {validation}
          </Callout>
        ) : null}
        {!request ? (
          <p>
            Enter a metric name to inspect its raw observations. This view does
            not compute rates, delta totals or percentiles.
          </p>
        ) : results.isPending ? (
          <p role="status">Searching committed metric points…</p>
        ) : results.isError ? (
          <Callout tone="error" title="Could not search metric points">
            <p>{errorMessage(results.error)}</p>
            <Button onClick={() => void results.refetch()}>
              Retry metric search
            </Button>
          </Callout>
        ) : data ? (
          <>
            <p role="status">
              {data.points.length.toLocaleString()}{" "}
              {data.points.length === 1 ? "point" : "points"}
              {results.isFetching ? " · Refreshing…" : ""}
            </p>
            <p className="query-window">
              Observation/end time from {timestamp(request.startTimeUnixNano)} to{" "}
              {timestamp(request.endTimeUnixNano)} (exclusive). Name and service
              matching is exact and case sensitive.
            </p>
            {data.truncation ? (
              <Callout title="Metric results are limited">
                {data.truncation === "points"
                  ? "The point limit was reached."
                  : data.truncation === "response_bytes"
                    ? "The response size limit was reached."
                    : "A result bound was reached."}{" "}
                Narrow the time window or filters to inspect more matching points.
              </Callout>
            ) : null}
            {data.order !== "stored" ? (
              <Callout title="Metric ordering">
                The server reported an unrecognized ordering; no newest-first
                order is implied.
              </Callout>
            ) : null}
            <p className="hint">
              One committed snapshot, not a live tail or complete stream.
              Duplicate observations remain visible. Delta and cumulative points
              are shown as recorded, without accumulation or rate conversion.
            </p>
            {data.points.length ? (
              <>
                <Field label="Plot series">
                  <NativeSelect
                    value={key}
                    onChange={(event) => setSelection(event.target.value)}
                  >
                    {seriesKeys.map((seriesKey, index) => {
                      const point = seriesByKey.get(seriesKey)!;
                      return (
                        <option key={seriesKey} value={seriesKey}>
                          Series {index + 1} ·{" "}
                          {point.serviceName ?? "Unknown service"} /{" "}
                          {point.metricName}
                        </option>
                      );
                    })}
                  </NativeSelect>
                </Field>
                <details>
                  <summary>Selected series key</summary>
                  <code style={{ overflowWrap: "anywhere" }}>{key}</code>
                </details>
                <p className="hint">
                  Single-series scatter plot: {plot.plotted} plotted,{" "}
                  {plot.omitted} omitted. Missing/stale observations, non-finite
                  values, values outside the safe chart range
                  (±9,007,199,254,740,991), unknown times and unsafe time offsets
                  are omitted. Raw values remain below.
                </p>
                {plot.plotted ? (
                  <div style={{ position: "relative", height: 280, minWidth: 0 }}>
                    <ScatterPlot
                      series={plot.series}
                      label="Raw metric observations for selected series"
                      xLabel={`Seconds since ${timestamp(plot.origin)}`}
                      yLabel={seriesByKey.get(key)?.unit || "Recorded value"}
                      legend={false}
                    />
                  </div>
                ) : (
                  <p>No plottable numeric observations in this series.</p>
                )}
                <div className="log-table-scroll">
                  <table className="log-table">
                    <caption>
                      Raw metric points in stored order. Histogram buckets,
                      quantiles, exemplars and attributes remain in the customer
                      Table; this view shows their scalar projection.
                    </caption>
                    <thead>
                      <tr>
                        <th scope="col">Observation time (UTC)</th>
                        <th scope="col">Metric / service</th>
                        <th scope="col">Value / count</th>
                        <th scope="col">Semantics</th>
                      </tr>
                    </thead>
                    <tbody>
                      {data.points.map((point, index) => (
                        <MetricRow
                          key={`${data.versionId}:${index}`}
                          point={point}
                        />
                      ))}
                    </tbody>
                  </table>
                </div>
              </>
            ) : (
              <p>
                No committed points matched. Check the exact name, time window and
                Collector metrics pipeline.
              </p>
            )}
            <details className="snapshot">
              <summary>Metric snapshot details</summary>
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

function MetricRow({ point }: { point: Point }) {
  const missing = (point.flags & 1) !== 0;
  const temporal =
    point.aggregationTemporality === 1
      ? "Delta"
      : point.aggregationTemporality === 2
        ? "Cumulative"
        : point.aggregationTemporality == null
          ? "Not applicable"
          : `Unspecified (${point.aggregationTemporality})`;
  return (
    <tr>
      <td className="log-time">{timestamp(point.timeUnixNano)}</td>
      <td>
        <strong>{point.metricName}</strong>
        <div>{point.serviceName ?? "Unknown service"}</div>
        <span className="hint">{point.unit || "No unit"}</span>
      </td>
      <td>
        {missing ? (
          <strong>Missing/stale observation</strong>
        ) : point.valueInt != null ? (
          point.valueInt
        ) : point.valueDoubleBits != null ? (
          doubleText(point.valueDoubleBits)
        ) : point.count != null ? (
          `Count: ${point.count}`
        ) : (
          "No numeric value"
        )}
        <details>
          <summary>Point details</summary>
          <dl>
            <dt>Series key</dt>
            <dd>{point.seriesKey}</dd>
            <dt>Description</dt>
            <dd>{point.description || "No description"}</dd>
            <dt>Start time</dt>
            <dd>{timestamp(point.startTimeUnixNano)}</dd>
            <dt>Ingested</dt>
            <dd>{timestamp(point.ingestedAtUnixNano)}</dd>
            <dt>Flags</dt>
            <dd>
              {point.flags}
              {missing
                ? " · NO_RECORDED_VALUE; payload is not a recorded measurement"
                : ""}
            </dd>
            {point.valueInt != null ? (
              <>
                <dt>Raw int64</dt>
                <dd>{point.valueInt}</dd>
              </>
            ) : null}
            {(
              [
                ["Value", point.valueDoubleBits],
                ["Sum", point.sumBits],
                ["Minimum", point.minBits],
                ["Maximum", point.maxBits],
              ] as const
            ).map(([label, bits]) =>
              bits != null ? (
                <div key={label} style={{ display: "contents" }}>
                  <dt>{label} binary64</dt>
                  <dd>
                    {doubleText(bits)} · bits {bits}
                  </dd>
                </div>
              ) : null,
            )}
            {point.count != null ? (
              <>
                <dt>Raw count</dt>
                <dd>{point.count}</dd>
              </>
            ) : null}
          </dl>
        </details>
      </td>
      <td>
        {point.family}
        <div>{temporal}</div>
        <div>
          {point.isMonotonic == null
            ? "Monotonicity not applicable"
            : point.isMonotonic
              ? "Monotonic"
              : "Non-monotonic"}
        </div>
      </td>
    </tr>
  );
}

/** Only the active mode mounts, retiring its queries and form state when switched. */
export function MetricsExplorer({
  sink,
  runtime,
}: {
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
}) {
  const [mode, setMode] = useState<"raw" | "range">("raw");
  const [selectedMetric, setSelectedMetric] =
    useState<DiscoveredMetricSelection>();
  if (!sink.metrics) return null;
  return (
    <>
      <div className="metrics-tools">
        <div className="panel">
          <Field label="Metric view">
            <NativeSelect
              value={mode}
              onChange={(event) => setMode(event.target.value as "raw" | "range")}
            >
              <option value="raw">Raw points</option>
              <option value="range">Evaluated range</option>
            </NativeSelect>
          </Field>
        </div>
        <MetricDiscovery
          key={sink.id}
          sink={sink}
          runtime={runtime}
          onSelect={setSelectedMetric}
        />
      </div>
      {mode === "raw" ? (
        <RawMetricsExplorer
          key={`${sink.id}:${selectedMetric?.invocation ?? ""}`}
          sink={sink}
          runtime={runtime}
          initialName={selectedMetric?.metricName}
          initialService={selectedMetric?.serviceName}
          initialMinutes={selectedMetric?.minutes}
        />
      ) : (
        <MetricRangeExplorer
          key={`${sink.id}:${selectedMetric?.invocation ?? ""}`}
          sink={sink}
          runtime={runtime}
          initialName={selectedMetric?.metricName}
          initialService={selectedMetric?.serviceName}
          initialStart={selectedMetric?.startTimeUnixMillis}
          initialEnd={selectedMetric?.endTimeUnixMillis}
        />
      )}
    </>
  );
}
