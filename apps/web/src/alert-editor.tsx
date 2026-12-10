import { useEffect, useRef, useState, type FormEvent } from "react";
import {
  O11yDeadlineExceededError,
  O11yInvalidArgumentError,
  O11yQueryBudgetExceededError,
  O11yUnsupportedQueryError,
  type Objects,
} from "@o11y/api";
import {
  Button,
  Callout,
  Field,
  NativeSelect,
  TextField,
} from "@spiraldb/react/controls";
import { useSpiralQueryScope } from "@spiraldb/react/spiral";

import type { BrowserRuntime } from "./auth.ts";
import { errorMessage } from "./errors.ts";
import { usePendingIndicator } from "./pending.ts";
import {
  AlertEvaluation,
  InstantVector,
  alertTime,
} from "./alerts-results.tsx";

type Rule = Objects.O11yAlertRule;
type Spec = Objects.O11yAlertRuleSpec;
type Draft = {
  name: string;
  metricName: string;
  serviceName: string;
  query: string;
  interval: string;
  hold: string;
  enabled: string;
};
const bytes = (value: string) => new TextEncoder().encode(value).length;
function bounded(value: string, maximum: number) {
  return (
    value.length > 0 &&
    value.length <= maximum &&
    !value.includes("\0") &&
    bytes(value) <= maximum
  );
}
export function alertSpec(draft: Draft): Spec {
  if (!bounded(draft.name, 256) || !draft.name.trim())
    throw new Error("Use a nonblank rule name of at most 256 UTF-8 bytes.");
  if (!bounded(draft.metricName, 1024) || !bounded(draft.query, 16384))
    throw new Error(
      "Enter an exact raw metric name (up to 1,024 bytes) and PromQL query (up to 16 KiB), without NUL characters.",
    );
  if (draft.serviceName && !bounded(draft.serviceName, 1024))
    throw new Error(
      "Use a resource service name of at most 1,024 UTF-8 bytes, without NUL characters.",
    );
  if (!/^\d{1,16}$/.test(draft.interval) || !/^\d{1,16}$/.test(draft.hold))
    throw new Error(
      "Use whole decimal seconds for interval and pending duration.",
    );
  const interval = BigInt(draft.interval),
    hold = BigInt(draft.hold);
  if (interval < 15n || interval > 3600n || hold > 604800n)
    throw new Error(
      "Interval must be 15–3,600 seconds; pending duration must be 0–604,800 seconds.",
    );
  return {
    name: draft.name,
    metricName: draft.metricName,
    query: draft.query,
    ...(draft.serviceName ? { serviceName: draft.serviceName } : {}),
    intervalSeconds: Number(interval),
    forSeconds: Number(hold),
    isEnabled: draft.enabled === "yes",
  };
}
export function instantTime(value: string): string {
  if (!/^\d{1,20}$/.test(value) || BigInt(value) > 9223372036853n)
    throw new Error(
      "Use decimal epoch milliseconds between 0 and 9,223,372,036,853.",
    );
  return BigInt(value).toString();
}
function draftFor(spec?: Spec): Draft {
  return {
    name: spec?.name ?? "",
    metricName: spec?.metricName ?? "",
    serviceName: spec?.serviceName ?? "",
    query: spec?.query ?? "",
    interval: String(spec?.intervalSeconds ?? 60),
    hold: String(spec?.forSeconds ?? 0),
    enabled: spec?.isEnabled === false ? "no" : "yes",
  };
}
function conflict(error: unknown) {
  return (
    typeof error === "object" &&
    error !== null &&
    "status" in error &&
    error.status === 409
  );
}
function alertError(error: unknown): string {
  if (error instanceof O11yUnsupportedQueryError)
    return "This metric or query is unsupported or ambiguous for instant-vector evaluation. Check the metric family, official alias and result type.";
  if (error instanceof O11yQueryBudgetExceededError)
    return "Complete evaluation exceeded a query budget. Narrow the service selection or simplify the query; no partial result was returned.";
  if (error instanceof O11yDeadlineExceededError)
    return "Evaluation exceeded its deadline. No preview result was returned.";
  if (error instanceof O11yInvalidArgumentError)
    return "The rule or query was not accepted. Check the fields, PromQL and evaluation time.";
  return errorMessage(error);
}
function useOperation() {
  const scope = useSpiralQueryScope();
  const pending = useRef<AbortController | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  useEffect(() => () => pending.current?.abort(), []);
  const abort = () => {
    pending.current?.abort();
    setBusy(false);
  };
  const cancel = () => {
    abort();
    setError(undefined);
  };
  const run = async <T,>(
    operation: (signal: AbortSignal) => Promise<T>,
    success: (value: T) => void,
    failure?: (error: unknown) => void,
  ) => {
    pending.current?.abort();
    const controller = new AbortController();
    pending.current = controller;
    setBusy(true);
    setError(undefined);
    try {
      const value = await scope.run(
        () => operation(controller.signal),
        controller.signal,
      );
      if (!controller.signal.aborted) success(value);
    } catch (error) {
      if (!controller.signal.aborted) {
        setError(alertError(error));
        failure?.(error);
      }
    } finally {
      if (!controller.signal.aborted) setBusy(false);
    }
  };
  return { busy, error, run, cancel, abort };
}

export function RuleEditor({
  rule,
  sink,
  runtime,
  onSaved,
  onDeleted,
  onCancel,
}: {
  rule?: Rule;
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
  onSaved: (rule: Rule) => void;
  onDeleted: () => void;
  onCancel?: () => void;
}) {
  const [draft, setDraft] = useState(() => draftFor(rule?.spec));
  const [createId] = useState(() => crypto.randomUUID());
  const [attempt, setAttempt] = useState<Spec>();
  const [validation, setValidation] = useState<string>();
  const [needsRefresh, setNeedsRefresh] = useState(false);
  const [preview, setPreview] = useState<{
    title: string;
    result: Objects.O11yQueryMetricInstantResponse;
  }>();
  const [evaluation, setEvaluation] =
    useState<Objects.O11yAlertRuleEvaluationResponse>();
  const [time, setTime] = useState(() => Date.now().toString());
  const save = useOperation(),
    previewOperation = useOperation(),
    status = useOperation();
  const failure = (error: unknown) => {
    previewOperation.abort();
    status.abort();
    setPreview(undefined);
    setEvaluation(undefined);
    if (
      conflict(error) ||
      (typeof error === "object" &&
        error !== null &&
        "status" in error &&
        [401, 403, 404].includes(Number(error.status)))
    )
      setNeedsRefresh(true);
  };
  const saveFailure = (error: unknown) => {
    failure(error);
    // A definitive validation rejection created no rule; let the user correct the draft.
    // Ambiguous/network/server failures keep the original ID and frozen create definition.
    if (
      !rule &&
      typeof error === "object" &&
      error !== null &&
      "status" in error &&
      [400, 412].includes(Number(error.status))
    )
      setAttempt(undefined);
  };
  const retireReads = () => {
    previewOperation.cancel();
    status.cancel();
    setPreview(undefined);
    setEvaluation(undefined);
  };
  const retirePreview = () => {
    previewOperation.cancel();
    setPreview(undefined);
    setValidation(undefined);
  };
  const change = (field: keyof Draft, value: string) => {
    retirePreview();
    setDraft((previous) => ({ ...previous, [field]: value }));
  };
  const receive = (value: Rule) => {
    if (value.id !== (rule?.id ?? createId) || value.sinkId !== sink.id) {
      setNeedsRefresh(true);
      setValidation(
        "The service did not confirm this rule. Refresh alert rules before continuing.",
      );
      return;
    }
    onSaved(value);
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (save.busy || needsRefresh) return;
    try {
      const spec = attempt ?? alertSpec(draft);
      setValidation(undefined);
      retireReads();
      if (rule)
        void save.run(
          (signal) =>
            runtime.api.updateAlertRule(
              rule.id,
              { expectedRevision: rule.revision, spec },
              { signal },
            ),
          receive,
          saveFailure,
        );
      else {
        setAttempt(spec);
        void save.run(
          (signal) =>
            runtime.api.createAlertRule(
              createId,
              { sinkId: sink.id, spec },
              { signal },
            ),
          receive,
          saveFailure,
        );
      }
    } catch (error) {
      setValidation((error as Error).message);
    }
  };
  const previewDraft = () => {
    if (previewOperation.busy || save.busy) return;
    try {
      const spec = alertSpec(draft),
        timeUnixMillis = instantTime(time);
      setValidation(undefined);
      setPreview(undefined);
      void previewOperation.run(
        (signal) =>
          runtime.api.queryMetricInstant(
            sink.id,
            {
              metricName: spec.metricName,
              query: spec.query,
              serviceName: spec.serviceName,
              timeUnixMillis,
            },
            { signal },
          ),
        (result) => {
          if (result.tableId !== sink.metrics!.tableId) {
            retireReads();
            setNeedsRefresh(true);
            setValidation(
              "The preview destination changed. Refresh the sink before continuing.",
            );
            return;
          }
          setPreview({ title: "Draft query preview", result });
        },
        failure,
      );
    } catch (error) {
      setValidation((error as Error).message);
    }
  };
  const previewSaved = () => {
    if (!rule || previewOperation.busy || save.busy) return;
    try {
      const timeUnixMillis = instantTime(time);
      setValidation(undefined);
      setPreview(undefined);
      void previewOperation.run(
        (signal) =>
          runtime.api.previewAlertRule(rule.id, { timeUnixMillis }, { signal }),
        (response) => {
          if (
            response.ruleRevision !== rule.revision ||
            response.result.tableId !== sink.metrics!.tableId
          ) {
            retireReads();
            setNeedsRefresh(true);
            setValidation(
              "The saved rule or destination changed. Refresh alert rules before continuing.",
            );
            return;
          }
          setPreview({
            title: `Saved rule preview · revision ${response.ruleRevision}`,
            result: response.result,
          });
        },
        failure,
      );
    } catch (error) {
      setValidation((error as Error).message);
    }
  };
  const loadStatus = () => {
    if (!rule || status.busy) return;
    setEvaluation(undefined);
    void status.run(
      (signal) => runtime.api.getAlertRuleEvaluation(rule.id, { signal }),
      (value) => {
        if (value.ruleRevision !== rule.revision) {
          retireReads();
          setNeedsRefresh(true);
          setValidation(
            "The rule changed. Refresh alert rules to view its current evaluation status.",
          );
          return;
        }
        setEvaluation(value);
      },
      failure,
    );
  };
  const locked = save.busy || needsRefresh || Boolean(attempt);
  // A preview or status read keeps the last result on screen until its indicator is due.
  const showsPreviewWait = usePendingIndicator(previewOperation.busy);
  const showsStatusWait = usePendingIndicator(status.busy);
  return (
    <section
      className="alert-editor"
      aria-label={rule ? "Saved alert rule" : "New alert rule"}
    >
      <h3>{rule ? `Edit ${rule.spec.name}` : "New alert rule"}</h3>
      {rule ? (
        <p>
          Rule revision {rule.revision} · <code>{rule.id}</code>
        </p>
      ) : null}
      <p>
        Saving any edit, including enabling or disabling, resets evaluation
        state and pending timers.
      </p>
      <p className="hint">
        Vector presence is the condition, including 0, -0, NaN and infinities.
        Use a filtering comparison such as <code>temperature &gt; 10</code>; a{" "}
        <code>bool</code> comparison keeps false-valued samples present. Gauges,
        cumulative sums and classic cumulative histograms are supported.
      </p>
      {needsRefresh ? (
        <Callout tone="info" title="Refresh required">
          Refresh alert rules before another mutation. Your draft has not
          overwritten a newer revision.
        </Callout>
      ) : null}
      {validation ? (
        <Callout tone="error" title="Check alert settings">
          {validation}
        </Callout>
      ) : null}
      {save.error ? (
        <Callout tone="error" title="Could not save alert rule">
          {save.error}
        </Callout>
      ) : null}
      <form className="stack-form" onSubmit={submit}>
        <Field label="Alert rule name">
          <TextField
            required
            value={draft.name}
            disabled={locked}
            onChange={(event) => change("name", event.target.value)}
          />
        </Field>
        <Field label="Alert raw metric name">
          <TextField
            required
            value={draft.metricName}
            disabled={locked}
            onChange={(event) => change("metricName", event.target.value)}
          />
        </Field>
        <Field label="Alert resource service name (optional)">
          <TextField
            value={draft.serviceName}
            disabled={locked}
            onChange={(event) => change("serviceName", event.target.value)}
          />
        </Field>
        <p className="hint">
          Exact native resource service selection, separate from PromQL labels.
          Leave blank for all services; whitespace is preserved.
        </p>
        <Field label="Alert PromQL condition">
          <TextField
            required
            value={draft.query}
            disabled={locked}
            onChange={(event) => change("query", event.target.value)}
          />
        </Field>
        <div className="log-filters">
          <Field label="Evaluation interval (seconds)">
            <TextField
              inputMode="numeric"
              value={draft.interval}
              disabled={locked}
              onChange={(event) => change("interval", event.target.value)}
            />
          </Field>
          <Field label="Pending duration (seconds)">
            <TextField
              inputMode="numeric"
              value={draft.hold}
              disabled={locked}
              onChange={(event) => change("hold", event.target.value)}
            />
          </Field>
          <Field label="Rule enabled">
            <NativeSelect
              value={draft.enabled}
              disabled={locked}
              onChange={(event) => change("enabled", event.target.value)}
            >
              <option value="yes">Enabled</option>
              <option value="no">Disabled</option>
            </NativeSelect>
          </Field>
        </div>
        <div className="inline-actions">
          <Button
            type="submit"
            variant="primary"
            loading={save.busy}
            disabled={needsRefresh}
          >
            {rule
              ? "Save rule changes"
              : attempt
                ? "Retry create rule"
                : "Create alert rule"}
          </Button>
          {onCancel ? (
            <Button type="button" onClick={onCancel}>
              Cancel new rule
            </Button>
          ) : null}
        </div>
      </form>
      {attempt && !rule ? (
        <p className="hint">
          Retries keep the same rule ID and unchanged definition. If the outcome
          is unknown, refresh the rule list before starting a different rule.
        </p>
      ) : null}
      {rule ? (
        <div className="inline-actions">
          <Button
            disabled={save.busy || needsRefresh}
            onClick={() => {
              retireReads();
              void save.run(
                (signal) =>
                  runtime.api.updateAlertRule(
                    rule.id,
                    {
                      expectedRevision: rule.revision,
                      spec: { ...rule.spec, isEnabled: !rule.spec.isEnabled },
                    },
                    { signal },
                  ),
                receive,
                failure,
              );
            }}
          >
            {rule.spec.isEnabled ? "Disable saved rule" : "Enable saved rule"}
          </Button>
          <Button
            disabled={save.busy || needsRefresh}
            onClick={() => {
              retireReads();
              void save.run(
                (signal) =>
                  runtime.api.deleteAlertRule(
                    rule.id,
                    { expectedRevision: rule.revision },
                    { signal },
                  ),
                onDeleted,
                failure,
              );
            }}
          >
            Delete alert rule
          </Button>
        </div>
      ) : null}
      <div className="alert-preview">
        <Field label="Preview epoch milliseconds">
          <TextField
            value={time}
            onChange={(event) => {
              retirePreview();
              setTime(event.target.value);
            }}
          />
        </Field>
        <p className="hint">Preview at {alertTime(time)}</p>
        <div className="inline-actions">
          <Button
            onClick={() => {
              retirePreview();
              setTime(Date.now().toString());
            }}
          >
            Use current preview time
          </Button>
          <Button
            disabled={previewOperation.busy || save.busy || needsRefresh}
            onClick={previewDraft}
          >
            Preview draft query
          </Button>
          {rule ? (
            <Button
              disabled={previewOperation.busy || save.busy || needsRefresh}
              onClick={previewSaved}
            >
              Preview saved rule
            </Button>
          ) : null}
        </div>
        <p className="hint">
          Previews do not save rules, advance pending timers or change
          background evaluation state. Disabled rules can be previewed.
        </p>
        {showsPreviewWait ? (
          <p role="status">Evaluating preview…</p>
        ) : previewOperation.error ? (
          <Callout tone="error" title="Preview unavailable">
            {previewOperation.error}
          </Callout>
        ) : preview ? (
          <InstantVector title={preview.title} result={preview.result} />
        ) : null}
      </div>
      {rule ? (
        <section aria-label="Saved evaluation status">
          <h4>Saved evaluation status</h4>
          <Button
            disabled={status.busy || save.busy || needsRefresh}
            onClick={loadStatus}
          >
            Load evaluation status
          </Button>
          <p className="hint">
            Manual refresh only. This reads the saved worker state; it does not
            trigger evaluation.
          </p>
          {showsStatusWait ? (
            <p role="status">Loading evaluation status…</p>
          ) : status.error ? (
            <Callout tone="error" title="Evaluation status unavailable">
              {status.error}
            </Callout>
          ) : evaluation ? (
            <AlertEvaluation
              response={evaluation}
              isEnabled={rule.spec.isEnabled}
            />
          ) : status.busy ? null : (
            <p>Evaluation status has not been loaded.</p>
          )}
        </section>
      ) : null}
    </section>
  );
}
