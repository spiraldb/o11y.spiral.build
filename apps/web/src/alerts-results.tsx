import { useState } from "react";
import type { Objects } from "@o11y/api";
import { Button, Callout, Status } from "@spiraldb/react/controls";

export function alertTime(value?: string | null): string {
  if (value == null) return "Not recorded";
  try {
    const ms = BigInt(value);
    return ms >= 0n && ms <= 8640000000000000n
      ? `${new Date(Number(ms)).toISOString()} (${value} ms)`
      : `${value} ms since epoch`;
  } catch {
    return "Invalid recorded time";
  }
}
function Labels({ labels }: { labels: Record<string, string> }) {
  const entries = Object.entries(labels);
  return entries.length ? (
    <details>
      <summary>{entries.length} labels</summary>
      <dl className="alert-labels">
        {entries.map(([name, value]) => (
          <div key={name}>
            <dt>
              <code>{name}</code>
            </dt>
            <dd>
              <code>{JSON.stringify(value)}</code>
            </dd>
          </div>
        ))}
      </dl>
    </details>
  ) : (
    <>Unlabelled result</>
  );
}
function Annotations({
  warnings,
  infos,
}: {
  warnings: string[];
  infos: string[];
}) {
  return (
    <>
      {warnings.map((text, i) => (
        <Callout key={`warning:${i}`} tone="info" title="Evaluation warning">
          {text}
        </Callout>
      ))}
      {infos.map((text, i) => (
        <p key={`info:${i}`} className="hint">
          {text}
        </p>
      ))}
    </>
  );
}
function Provenance({
  source,
  title,
}: {
  source: Pick<
    Objects.O11yAlertSourceProvenance,
    "tableId" | "versionId" | "engine" | "mapping" | "protocolVersion"
  >;
  title: string;
}) {
  return (
    <details className="alert-provenance">
      <summary>{title}</summary>
      <dl>
        <dt>Table</dt>
        <dd>
          <code>{source.tableId}</code>
        </dd>
        <dt>Immutable version</dt>
        <dd>
          <code>{source.versionId}</code>
        </dd>
        <dt>Evaluator</dt>
        <dd>{source.engine}</dd>
        <dt>OTLP mapping</dt>
        <dd>{source.mapping}</dd>
        <dt>Protocol</dt>
        <dd>{source.protocolVersion}</dd>
      </dl>
    </details>
  );
}
export function InstantVector({
  result,
  title,
}: {
  result: Objects.O11yQueryMetricInstantResponse;
  title: string;
}) {
  const [visible, setVisible] = useState(100);
  return (
    <section aria-label={title}>
      <h4>{title}</h4>
      <p>
        {result.vector.length} vector samples. Every returned sample is present,
        including zero and nonfinite values.
      </p>
      <Annotations warnings={result.warnings} infos={result.infos} />
      {result.vector.length === 0 ? (
        <p>
          Successful empty vector. No samples matched at this instant; this is
          not a request failure.
        </p>
      ) : (
        <>
          <div className="table-scroll">
            <table className="log-table">
              <caption>Instant preview samples</caption>
              <thead>
                <tr>
                  <th scope="col">Labels</th>
                  <th scope="col">Value</th>
                  <th scope="col">Evaluation time</th>
                </tr>
              </thead>
              <tbody>
                {result.vector.slice(0, visible).map((sample, i) => (
                  <tr key={i}>
                    <td>
                      <Labels
                        labels={Object.fromEntries(
                          sample.labels.map((label) => [
                            label.name,
                            label.value,
                          ]),
                        )}
                      />
                    </td>
                    <td>
                      <code>{sample.value}</code>
                    </td>
                    <td>{alertTime(sample.timeUnixMillis)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          {visible < result.vector.length ? (
            <Button onClick={() => setVisible((count) => count + 100)}>
              Show more preview samples
            </Button>
          ) : null}
        </>
      )}
      <Provenance source={result} title="Preview source and evaluator" />
    </section>
  );
}
export function AlertEvaluation({
  response,
  isEnabled,
}: {
  response: Objects.O11yAlertRuleEvaluationResponse;
  isEnabled: boolean;
}) {
  const [visible, setVisible] = useState(100);
  const state = response.evaluation;
  const health =
    state.health === "never"
      ? "Never evaluated"
      : state.health === "ok"
        ? "OK"
        : state.health === "error"
          ? "Error"
          : "Unknown";
  return (
    <div className="alert-evaluation">
      <div className="inline-actions">
        <Status
          tone={
            state.health === "error"
              ? "error"
              : state.health === "ok"
                ? "ok"
                : "idle"
          }
        >
          Evaluation health: {health}
        </Status>
        <span>
          {response.isEvaluating
            ? "Evaluation in progress"
            : "No evaluation in progress"}
        </span>
      </div>
      <p>
        Rule revision {response.ruleRevision} ·{" "}
        {isEnabled ? "Next scheduled slot" : "Stored next slot (rule disabled)"}
        : {alertTime(response.nextEvaluationTimeUnixMillis)}
      </p>
      {state.health === "error" ? (
        <Callout tone="error" title="Background evaluation failed">
          Failure: {state.error ?? "unknown"}. Prior conditions, values and
          source are retained; this failure did not resolve alerts.
        </Callout>
      ) : state.health === "never" ? (
        <p>
          No completed background evaluation is recorded. Pending and firing
          conditions are not yet known.
        </p>
      ) : null}
      <dl className="alert-times">
        <dt>Last evaluation slot</dt>
        <dd>{alertTime(state.evaluationTimeUnixMillis)}</dd>
        <dt>Completed</dt>
        <dd>{alertTime(state.completedAtUnixMillis)}</dd>
        <dt>Last successful slot</dt>
        <dd>{alertTime(state.lastSuccessTimeUnixMillis)}</dd>
        <dt>Missed evaluations</dt>
        <dd>{state.missedEvaluations}</dd>
      </dl>
      <p className="hint">
        Pending duration uses logical evaluation time. Errors and missed slots
        do not prove continuous observation. A successful empty vector resolves
        previously present conditions.
      </p>
      <Annotations warnings={state.warnings} infos={state.infos} />
      {state.instances.length ? (
        <>
          <p>
            Showing {Math.min(visible, state.instances.length)} of{" "}
            {state.instances.length} retained alert instances.
          </p>
          <div className="table-scroll">
            <table className="log-table">
              <caption>Saved alert instances</caption>
              <thead>
                <tr>
                  <th scope="col">Condition</th>
                  <th scope="col">Labels</th>
                  <th scope="col">Last value</th>
                  <th scope="col">Episode</th>
                </tr>
              </thead>
              <tbody>
                {state.instances.slice(0, visible).map((instance, i) => (
                  <tr key={i}>
                    <td>{instance.condition}</td>
                    <td>
                      <Labels labels={instance.labels} />
                    </td>
                    <td>
                      <code>{instance.value}</code>
                    </td>
                    <td>
                      <dl>
                        <dt>Active since</dt>
                        <dd>{alertTime(instance.activeSinceUnixMillis)}</dd>
                        <dt>Firing since</dt>
                        <dd>{alertTime(instance.firingSinceUnixMillis)}</dd>
                        <dt>Resolved at</dt>
                        <dd>{alertTime(instance.resolvedAtUnixMillis)}</dd>
                        <dt>Last seen</dt>
                        <dd>{alertTime(instance.lastSeenUnixMillis)}</dd>
                      </dl>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          {visible < state.instances.length ? (
            <Button onClick={() => setVisible((count) => count + 100)}>
              Show more alert instances
            </Button>
          ) : null}
        </>
      ) : state.health === "ok" ? (
        <p>No retained alert instances in this successful evaluation.</p>
      ) : null}
      {state.source ? (
        <>
          <p>Last successful sink revision {state.source.sinkRevision}</p>
          <Provenance
            source={state.source}
            title="Last successful source and evaluator"
          />
        </>
      ) : (
        <p>No successful source provenance is recorded.</p>
      )}
      <p className="hint">
        Resolved history is bounded. Notifications and notification delivery
        status are not available.
      </p>
    </div>
  );
}
