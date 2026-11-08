import { useState, type FormEvent } from "react";
import { O11yInvalidArgumentError, type Objects } from "@o11y/api";
import {
  Button,
  Callout,
  Field,
  NativeSelect,
  TextField,
} from "@spiraldb/react/controls";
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
  return (
    <details className="panel">
      <summary>Find metrics</summary>
      <p>
        Find metric definitions observed in a time window, then use a name in
        the current explorer.
      </p>
      <form className="log-filters" onSubmit={submit}>
        <Field
          label="Metric name prefix"
          hint="Literal and case sensitive; % and _ are ordinary characters."
        >
          <TextField
            value={prefix}
            onChange={(event) => edit(() => setPrefix(event.target.value))}
            placeholder="All metric names"
          />
        </Field>
        <Field
          label="Discovery resource service"
          hint="Exact resource service.name."
        >
          <TextField
            value={service}
            onChange={(event) => edit(() => setService(event.target.value))}
            placeholder="All resource services"
          />
        </Field>
        <Field label="Discovery time window">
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
        <Button type="submit">Find metric names</Button>
      </form>
      {validation ? (
        <Callout tone="error" title="Check discovery filters">
          {validation}
        </Callout>
      ) : null}
      {!selection ? (
        <p>Discovery runs only when requested.</p>
      ) : result.isPending ? (
        <p role="status">Finding observed metric definitions…</p>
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
          <p role="status">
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
            <p>
              {result.data.truncation
                ? "No definitions fit these discovery bounds."
                : "No metric definitions were observed in this window with these filters."}
            </p>
          ) : (
            <div className="log-table-scroll">
              <table className="log-table">
                <caption>
                  Native metric definitions observed in the selected window
                </caption>
                <thead>
                  <tr>
                    <th scope="col">Metric name</th>
                    <th scope="col">Unit</th>
                    <th scope="col">Family</th>
                    <th scope="col">Temporality</th>
                    <th scope="col">Select</th>
                  </tr>
                </thead>
                <tbody>
                  {result.data.definitions.map((definition) => (
                    <tr
                      key={JSON.stringify([
                        definition.metricName,
                        definition.unit,
                        definition.family,
                        definition.aggregationTemporality,
                        definition.isMonotonic,
                      ])}
                    >
                      <td>{definition.metricName}</td>
                      <td>{definition.unit || "Unspecified"}</td>
                      <td>{definition.family}</td>
                      <td>
                        {definition.aggregationTemporality === 1
                          ? "Delta"
                          : definition.aggregationTemporality === 2
                            ? "Cumulative"
                            : "Not applicable"}
                        {definition.isMonotonic != null
                          ? definition.isMonotonic
                            ? " · monotonic"
                            : " · non-monotonic"
                          : ""}
                      </td>
                      <td>
                        <Button
                          aria-label={`Use metric ${definition.metricName}`}
                          onClick={() =>
                            onSelect({
                              metricName: definition.metricName,
                              serviceName:
                                selection.request.serviceName ?? undefined,
                              invocation: crypto.randomUUID(),
                              minutes: String(
                                (BigInt(selection.request.endTimeUnixNano) -
                                  BigInt(selection.request.startTimeUnixNano)) /
                                  60_000_000_000n,
                              ),
                              startTimeUnixMillis: (
                                BigInt(selection.request.startTimeUnixNano) /
                                1_000_000n
                              ).toString(),
                              endTimeUnixMillis: (
                                BigInt(selection.request.endTimeUnixNano) /
                                1_000_000n
                              ).toString(),
                            })
                          }
                        >
                          Use metric
                        </Button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
          <details>
            <summary>Discovery source snapshot</summary>
            <dl>
              <dt>Table</dt>
              <dd>{result.data.tableId}</dd>
              <dt>Version</dt>
              <dd>{result.data.versionId}</dd>
            </dl>
            <p>
              Observed definitions are not a global metric catalog or a physical
              scan-byte count. Selecting a name prepares the form; run
              exploration separately.
            </p>
          </details>
        </>
      ) : null}
    </details>
  );
}
