import { useState } from "react";
import type { Objects } from "@o11y/api";
import { Button, Callout } from "@spiraldb/react/controls";
import { useSpiralQueryScope } from "@spiraldb/react/spiral";

import type { BrowserRuntime } from "./auth.ts";
import { errorMessage } from "./errors.ts";
import { RuleEditor } from "./alert-editor.tsx";
import { explicitQueryPolicy, useScopedQuery } from "./queries.ts";

type Rule = Objects.O11yAlertRule;

export function AlertsExplorer({
  sink,
  runtime,
}: {
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
}) {
  const scope = useSpiralQueryScope();
  return (
    <ScopedAlerts
      key={`${JSON.stringify(scope.key)}:${sink.id}:${sink.metrics?.tableId ?? "none"}`}
      sink={sink}
      runtime={runtime}
    />
  );
}
function ScopedAlerts({
  sink,
  runtime,
}: {
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
}) {
  const [expanded, setExpanded] = useState(false);
  return (
    <section className="panel alert-panel">
      <details onToggle={(event) => setExpanded(event.currentTarget.open)}>
        <summary>Metric alerts</summary>
        <p>
          Save a PromQL vector condition and inspect its evaluation state.
          Notifications are not available yet; no messages are sent.
        </p>
        {!sink.metrics ? (
          <Callout tone="info" title="Enable metrics first">
            Enable metrics in the sink settings above to configure metric
            alerts.
          </Callout>
        ) : expanded ? (
          <RuleWorkspace sink={sink} runtime={runtime} />
        ) : null}
      </details>
    </section>
  );
}
function RuleWorkspace({
  sink,
  runtime,
}: {
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
}) {
  const [invocation, setInvocation] = useState(() => crypto.randomUUID());
  const [selected, setSelected] = useState<{
    id: string;
    invocation: string;
    initial?: Rule;
  }>();
  const [creating, setCreating] = useState(false);
  const [confirmed, setConfirmed] = useState<Rule[]>();
  const list = useScopedQuery(
    ["alert-rules", sink.id, invocation],
    (signal) => runtime.api.listAlertRules(sink.id, { signal }),
    true,
    explicitQueryPolicy,
  );
  const rules = confirmed ?? list.data?.rules;
  const valid =
    rules &&
    rules.length <= 100 &&
    rules.every((rule) => rule.sinkId === sink.id);
  const refresh = () => {
    setConfirmed(undefined);
    setSelected(undefined);
    setCreating(false);
    setInvocation(crypto.randomUUID());
  };
  const saved = (rule: Rule) => {
    setConfirmed(
      (rules ?? []).filter((value) => value.id !== rule.id).concat(rule),
    );
    setCreating(false);
    setSelected({
      id: rule.id,
      invocation: crypto.randomUUID(),
      initial: rule,
    });
  };
  const updated = (rule: Rule) =>
    setConfirmed(
      (rules ?? []).map((value) => (value.id === rule.id ? rule : value)),
    );
  return (
    <div className="alert-workspace">
      <div className="inline-actions">
        <Button onClick={refresh}>Refresh alert rules</Button>
        <Button
          disabled={!valid || rules!.length >= 100}
          onClick={() => {
            setSelected(undefined);
            setCreating(true);
          }}
        >
          New alert rule
        </Button>
      </div>
      {list.isPending && !confirmed ? (
        <p role="status">Loading alert rules…</p>
      ) : list.isError && !confirmed ? (
        <Callout tone="error" title="Could not load alert rules">
          {errorMessage(list.error)}
        </Callout>
      ) : !valid ? (
        <Callout tone="error" title="Alert rules unavailable">
          The returned rule list does not match this sink or exceeds its
          supported bound.
        </Callout>
      ) : (
        <>
          <p>{rules!.length} of 100 rules configured.</p>
          {rules!.length === 0 ? (
            <p>No alert rules saved.</p>
          ) : (
            <ul className="sink-list alert-rule-list">
              {rules!.map((rule) => (
                <li key={rule.id}>
                  <Button
                    variant={selected?.id === rule.id ? "secondary" : "ghost"}
                    aria-pressed={selected?.id === rule.id}
                    onClick={() => {
                      setCreating(false);
                      setSelected({
                        id: rule.id,
                        invocation: crypto.randomUUID(),
                      });
                    }}
                  >
                    {rule.spec.name}
                    <span>
                      {rule.spec.isEnabled ? "Enabled" : "Disabled"} · revision{" "}
                      {rule.revision}
                    </span>
                  </Button>
                </li>
              ))}
            </ul>
          )}
          {creating ? (
            <RuleEditor
              key={`new:${invocation}`}
              sink={sink}
              runtime={runtime}
              onSaved={saved}
              onDeleted={refresh}
              onCancel={() => setCreating(false)}
            />
          ) : selected ? (
            <RuleLoader
              key={`${selected.id}:${selected.invocation}`}
              sink={sink}
              runtime={runtime}
              ruleId={selected.id}
              invocation={selected.invocation}
              initial={selected.initial}
              onSaved={updated}
              onDeleted={() => {
                setConfirmed(rules!.filter((rule) => rule.id !== selected.id));
                setSelected(undefined);
              }}
            />
          ) : (
            <p>
              Select a saved rule to edit, preview or load its evaluation
              status.
            </p>
          )}
        </>
      )}
    </div>
  );
}
function RuleLoader({
  sink,
  runtime,
  ruleId,
  invocation,
  initial,
  onSaved,
  onDeleted,
}: {
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
  ruleId: string;
  invocation: string;
  initial?: Rule;
  onSaved: (rule: Rule) => void;
  onDeleted: () => void;
}) {
  const [confirmed, setConfirmed] = useState<Rule | undefined>(initial);
  const detail = useScopedQuery(
    ["alert-rule", sink.id, ruleId, invocation],
    (signal) => runtime.api.getAlertRule(ruleId, { signal }),
    !confirmed,
    explicitQueryPolicy,
  );
  const rule = confirmed ?? detail.data;
  if (detail.isError && !confirmed)
    return (
      <Callout tone="error" title="Could not open alert rule">
        {errorMessage(detail.error)}
      </Callout>
    );
  if (!rule) return <p role="status">Loading alert rule…</p>;
  if (rule.id !== ruleId || rule.sinkId !== sink.id)
    return (
      <Callout tone="error" title="Alert rule unavailable">
        Refresh the rule list to load the current sink configuration.
      </Callout>
    );
  return (
    <RuleEditor
      key={`${rule.id}:${rule.revision}`}
      rule={rule}
      sink={sink}
      runtime={runtime}
      onSaved={(value) => {
        setConfirmed(value);
        onSaved(value);
      }}
      onDeleted={onDeleted}
    />
  );
}
