import { useEffect, useRef, useState, type FormEvent } from "react";
import type { Objects } from "@o11y/api";
import { Button, Callout, Card, Field, TextField } from "@spiraldb/react/controls";
import { useSpiralQueryScope } from "@spiraldb/react/spiral";

import type { BrowserRuntime } from "./auth.ts";
import { errorMessage } from "./errors.ts";

/** The hosted collector fills at most this many resource columns. */
export const MAX_PROJECT_RESOURCE_COLUMNS = 16;
const MAX_KEY_BYTES = 1024;
const PREFIX = "resource.";

/**
 * Why the collector could not map `key`, or undefined if it can. Mirrors the service and the
 * collector, which refuse an empty, overlong or control-character key.
 */
export function attributeKeyProblem(key: string): string | undefined {
  if (!key) return "Enter a resource attribute key.";
  if (new TextEncoder().encode(key).length > MAX_KEY_BYTES)
    return `The key is longer than ${MAX_KEY_BYTES} bytes.`;
  if (/[\u0000-\u001f\u007f-\u009f]/.test(key)) return "The key contains a control character.";
  return undefined;
}

const FAULTS: Record<string, string> = {
  not_nullable_string: "it is not a nullable string column",
  empty_key: "its name has no attribute key after resource.",
  key_too_long: "its attribute key is longer than 1,024 bytes",
  control_character: "its attribute key contains a control character",
  duplicate: "another column has the same name",
  too_many: "it is past the 16th resource column",
};

/**
 * Says that the hosted collector writes no logs to this sink until the named column is fixed
 * or dropped. Shown in the Manage and Logs views.
 */
export function MisconfiguredResourceColumnNotice({
  column,
  onManage,
}: {
  column: Objects.O11yMisconfiguredResourceColumn;
  onManage?: () => void;
}) {
  const reason = FAULTS[column.fault] ?? `the collector reports ${JSON.stringify(column.fault)}`;
  return (
    <Callout tone="error" title="The collector is not writing logs to this sink">
      <p>
        Fix or drop the logs column <code>{column.columnName}</code>: {reason}. The hosted
        collector refuses to write logs until it is fixed, and no resource columns are mapped.
      </p>
      {onManage ? <Button onClick={onManage}>Manage sink</Button> : null}
    </Callout>
  );
}

/**
 * The resource columns of a sink on the hosted collector. A column named `resource.<key>` on
 * the logs Table is the whole mapping: adding one changes the Table's schema with the user's
 * own authority, and the collector fills it from the next schema it reads.
 */
export function ProjectResourceColumns({
  runtime,
  sink,
  onChanged,
}: {
  runtime: BrowserRuntime;
  sink: Objects.O11yProjectSink;
  onChanged: (sink: Objects.O11yProjectSink) => void;
}) {
  const scope = useSpiralQueryScope();
  const [key, setKey] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const [added, setAdded] = useState<string>();
  const pending = useRef<AbortController | undefined>(undefined);
  useEffect(() => () => pending.current?.abort(), []);
  const columns = sink.logResourceColumns;
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (busy) return;
    setError(undefined);
    setAdded(undefined);
    const problem = attributeKeyProblem(key);
    if (problem) return setError(problem);
    const controller = new AbortController();
    pending.current?.abort();
    pending.current = controller;
    setBusy(true);
    try {
      const updated = await scope.run(
        () =>
          runtime.api.addProjectSinkResourceColumn(
            sink.projectId,
            { attributeKey: key },
            { signal: controller.signal },
          ),
        controller.signal,
      );
      if (controller.signal.aborted) return;
      setAdded(`${PREFIX}${key}`);
      setKey("");
      onChanged(updated);
    } catch (error) {
      if (controller.signal.aborted) return;
      setError(
        error && typeof error === "object" && "status" in error && error.status === 409
          ? "The logs Table cannot take this column: it already maps 16, or one of its resource columns is not a nullable string."
          : errorMessage(error),
      );
    } finally {
      if (!controller.signal.aborted) setBusy(false);
    }
  };
  return (
    <Card title="Resource columns">
      <p className="hint">
        A logs column named <code>{PREFIX}&lt;attribute key&gt;</code> holds that resource
        attribute&apos;s string value, so you can filter and group logs by it. Earlier rows hold
        null.
      </p>
      {sink.misconfiguredResourceColumn ? (
        <MisconfiguredResourceColumnNotice column={sink.misconfiguredResourceColumn} />
      ) : columns.length ? (
        <ul className="settings-list" aria-label="Resource columns">
          {columns.map((column) => (
            <li key={column.columnName} className="settings-list-item">
              <div className="settings-list-main">
                <code>{column.columnName}</code>
              </div>
            </li>
          ))}
        </ul>
      ) : (
        <p>No resource columns.</p>
      )}
      {sink.misconfiguredResourceColumn ? null : columns.length >= MAX_PROJECT_RESOURCE_COLUMNS ? (
        <Callout title="Column limit reached">
          A sink maps at most {MAX_PROJECT_RESOURCE_COLUMNS} resource columns.
        </Callout>
      ) : (
        <form className="stack-form" onSubmit={(event) => void submit(event)}>
          <Field label="Resource attribute key" hint="The exact OTLP key, such as k8s.namespace.name.">
            <TextField
              mono
              value={key}
              disabled={busy}
              onChange={(event) => setKey(event.target.value)}
              placeholder="k8s.namespace.name"
            />
          </Field>
          <Button type="submit" disabled={busy}>
            {busy ? "Adding…" : "Add column"}
          </Button>
        </form>
      )}
      {error ? (
        <Callout tone="error" title="Could not add the column">
          <p>{error}</p>
        </Callout>
      ) : null}
      {added ? <p role="status">Added {added}.</p> : null}
    </Card>
  );
}
