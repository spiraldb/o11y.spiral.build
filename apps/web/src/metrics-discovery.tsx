import { useState, type FormEvent } from "react";
import { O11yInvalidArgumentError, type Objects } from "@o11y/api";
import { Button, Callout } from "@spiraldb/react/controls";
import type { BrowserRuntime } from "./auth.ts";
import { errorMessage } from "./errors.ts";
import { explicitQueryPolicy, useScopedQuery } from "./queries.ts";

export type DiscoveredMetricSelection = {
  metricName: string;
  serviceName?: string;
  invocation: string;
  minutes: string;
  startTimeUnixMillis: string;
  endTimeUnixMillis: string;
};

export function discoveryRequest(
  prefix: string,
  service: string,
  minutes: string,
  now = Date.now(),
): Objects.O11yDiscoverMetricNamesRequest {
  const interval = Number(minutes);
  if (
    ![15, 60, 360, 1440, 10080].includes(interval) ||
    !Number.isSafeInteger(now) ||
    now < interval * 60_000
  )
    throw new Error("Choose a discovery window of at most seven days.");
  const serviceName = service;
  for (const value of [prefix, serviceName]) {
    if (new TextEncoder().encode(value).length > 1024)
      throw new Error("Prefix and service names must fit 1,024 UTF-8 bytes.");
  }
  return {
    startTimeUnixNano: (
      BigInt(now - interval * 60_000) * 1_000_000n
    ).toString(),
    endTimeUnixNano: (BigInt(now) * 1_000_000n).toString(),
    ...(prefix ? { namePrefix: prefix } : {}),
    ...(serviceName ? { serviceName } : {}),
    limit: 100,
  };
}

/** Native descriptor exploration: explicit reads, no point protobuf or evaluator dependency. */
export function MetricDiscovery({
  sink,
  runtime,
  onSelect,
}: {
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
  onSelect: (selection: DiscoveredMetricSelection) => void;
}) {
  const [prefix, setPrefix] = useState("");
  const [service, setService] = useState("");
  const [minutes, setMinutes] = useState("60");
  const [validation, setValidation] = useState<string>();
  const [selection, setSelection] = useState<{
    request: Objects.O11yDiscoverMetricNamesRequest;
    invocation: string;
  }>();
  const result = useScopedQuery(
    ["metric-discovery", sink.id, selection],
    (signal) =>
      runtime.api.discoverMetricNames(sink.id, selection!.request, { signal }),
    selection !== undefined,
    explicitQueryPolicy,
  );
  const edit = (change: () => void) => {
    setSelection(undefined);
    setValidation(undefined);
    change();
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    setValidation(undefined);
    try {
      setSelection({
        request: discoveryRequest(prefix, service, minutes),
        invocation: crypto.randomUUID(),
      });
    } catch (error) {
      setValidation(
        error instanceof Error ? error.message : "Check discovery filters.",
      );
    }
  };
  const select = (definition: Objects.O11yMetricNameDescriptor) => {
    if (!selection) return;
    onSelect({
      metricName: definition.metricName,
      serviceName: selection.request.serviceName ?? undefined,
      invocation: crypto.randomUUID(),
      minutes: String(
        (BigInt(selection.request.endTimeUnixNano) -
          BigInt(selection.request.startTimeUnixNano)) /
          60_000_000_000n,
      ),
      startTimeUnixMillis: (
        BigInt(selection.request.startTimeUnixNano) / 1_000_000n
      ).toString(),
      endTimeUnixMillis: (
        BigInt(selection.request.endTimeUnixNano) / 1_000_000n
      ).toString(),
    });
  };
  return (
    <aside className="metrics-picker" aria-labelledby="metric-picker-heading">
      <h2 id="metric-picker-heading">Find metrics</h2>
      <form className="metrics-picker-form" onSubmit={submit}>
        <label
          className="log-query-text"
          title="Literal and case sensitive; % and _ are ordinary characters."
        >
          <svg viewBox="0 0 16 16" aria-hidden="true" focusable="false">
            <circle cx="7" cy="7" r="4.5" />
            <path d="M10.5 10.5L14 14" />
          </svg>
          <input
            aria-label="Metric name prefix"
            value={prefix}
            onChange={(event) => edit(() => setPrefix(event.target.value))}
            placeholder="Name prefix"
            spellCheck={false}
          />
        </label>
        <label className="log-query-field" title="Exact resource service.name.">
          <span className="log-query-key" aria-hidden="true">
            service.name
          </span>
          <input
            aria-label="Discovery resource service"
            value={service}
            onChange={(event) => edit(() => setService(event.target.value))}
            placeholder="All services"
            spellCheck={false}
          />
        </label>
        <div className="metrics-picker-row">
          <label className="log-query-field">
            <svg viewBox="0 0 16 16" aria-hidden="true" focusable="false">
              <circle cx="8" cy="8" r="6" />
              <path d="M8 4.5V8l2.5 1.5" />
            </svg>
            <select
              aria-label="Discovery time window"
              value={minutes}
              onChange={(event) => edit(() => setMinutes(event.target.value))}
            >
              <option value="15">Last 15 minutes</option>
              <option value="60">Last hour</option>
              <option value="360">Last 6 hours</option>
              <option value="1440">Last 24 hours</option>
              <option value="10080">Last 7 days</option>
            </select>
          </label>
          <Button type="submit" size="sm">
            Find metric names
          </Button>
        </div>
      </form>
      {validation ? (
        <Callout tone="error" title="Check discovery filters">
          {validation}
        </Callout>
      ) : null}
      <div className="metrics-picker-results">
        {!selection ? (
          <p className="hint">
            Lists metric definitions observed in a window. Discovery runs only
            when requested.
          </p>
        ) : result.isPending ? (
          <p className="hint" role="status">
            Finding observed metric definitions…
          </p>
        ) : result.isError ? (
          <Callout tone="error" title="Could not discover metrics">
            <p>
              {result.error instanceof O11yInvalidArgumentError
                ? "The discovery window or filters were not accepted."
                : errorMessage(result.error)}
            </p>
            <Button onClick={() => void result.refetch()}>
              Retry metric discovery
            </Button>
          </Callout>
        ) : result.data ? (
          <>
            <p className="metrics-picker-status" role="status">
              {result.data.definitions.length} observed definitions ·{" "}
              {result.data.inspectedRows} matching rows inspected
            </p>
            {result.data.truncation ? (
              <Callout title="Incomplete metric discovery">
                The {result.data.truncation.replaceAll("_", " ")} limit was
                reached. More definitions may exist; narrow the time window,
                prefix or service. These are sorted within the observed subset.
              </Callout>
            ) : null}
            {result.data.definitions.length === 0 ? (
              <p className="hint">
                {result.data.truncation
                  ? "No definitions fit these discovery bounds."
                  : "No metric definitions were observed in this window with these filters."}
              </p>
            ) : (
              <ul
                className="metrics-definitions"
                aria-label="Native metric definitions observed in the selected window"
              >
                {result.data.definitions.map((definition) => (
                  <li
                    key={JSON.stringify([
                      definition.metricName,
                      definition.unit,
                      definition.family,
                      definition.aggregationTemporality,
                      definition.isMonotonic,
                    ])}
                  >
                    <button
                      type="button"
                      aria-label={`Use metric ${definition.metricName}`}
                      onClick={() => select(definition)}
                    >
                      <span className="metrics-definition-name">
                        {definition.metricName}
                      </span>
                      <span className="metrics-definition-meta">
                        <span data-family={definition.family}>
                          {definition.family}
                        </span>
                        {definition.unit || "no unit"} ·{" "}
                        {definition.aggregationTemporality === 1
                          ? "delta"
                          : definition.aggregationTemporality === 2
                            ? "cumulative"
                            : "temporality n/a"}
                        {definition.isMonotonic != null
                          ? definition.isMonotonic
                            ? " · monotonic"
                            : " · non-monotonic"
                          : ""}
                      </span>
                    </button>
                  </li>
                ))}
              </ul>
            )}
            <details className="metrics-picker-source">
              <summary>Discovery source snapshot</summary>
              <dl>
                <dt>Table</dt>
                <dd>{result.data.tableId}</dd>
                <dt>Version</dt>
                <dd>{result.data.versionId}</dd>
              </dl>
              <p>
                Observed definitions are not a global metric catalog or a
                physical scan-byte count. Selecting a name prepares the form;
                run exploration separately.
              </p>
            </details>
          </>
        ) : null}
      </div>
    </aside>
  );
}
