import { useEffect, useRef, useState, type FormEvent } from "react";
import type { Objects } from "@o11y/api";
import { Button, Callout, Field, TextField } from "@spiraldb/react/controls";
import { useSpiralQueryScope } from "@spiraldb/react/spiral";

import type { BrowserRuntime } from "./auth.ts";
import { errorMessage } from "./errors.ts";
import { validateResourceColumn } from "./log-resource-column-policy.ts";
import { explicitQueryPolicy, useScopedQuery } from "./queries.ts";

export function LogResourceColumns({
  sink,
  runtime,
  onRevisionSaved,
}: {
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
  onRevisionSaved: () => void;
}) {
  const [expanded, setExpanded] = useState(false);
  return (
    <section className="panel">
      <details onToggle={(event) => setExpanded(event.currentTarget.open)}>
        <summary>Resource string columns</summary>
        {expanded ? (
          <ColumnEditor
            sink={sink}
            runtime={runtime}
            onRevisionSaved={onRevisionSaved}
          />
        ) : null}
      </details>
    </section>
  );
}

function ColumnEditor({
  sink,
  runtime,
  onRevisionSaved,
}: {
  sink: Objects.O11ySink;
  runtime: BrowserRuntime;
  onRevisionSaved: () => void;
}) {
  const scope = useSpiralQueryScope();
  const [invocation, setInvocation] = useState(() => crypto.randomUUID());
  const list = useScopedQuery(
    ["log-resource-columns", sink.id, invocation],
    (signal) => runtime.api.listLogResourceColumns(sink.id, { signal }),
    true,
    explicitQueryPolicy,
  );
  const [confirmed, setConfirmed] =
    useState<Objects.O11yLogResourceColumnsResponse>();
  const [columnName, setColumnName] = useState("");
  const [attributeKey, setAttributeKey] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const [needsRefresh, setNeedsRefresh] = useState(false);
  const [success, setSuccess] = useState<string>();
  const pending = useRef<AbortController | undefined>(undefined);
  useEffect(() => () => pending.current?.abort(), []);
  const data = confirmed ?? list.data;
  const refresh = () => {
    pending.current?.abort();
    setBusy(false);
    setConfirmed(undefined);
    setError(undefined);
    setSuccess(undefined);
    setNeedsRefresh(false);
    setInvocation(crypto.randomUUID());
  };
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (!data || busy || needsRefresh) return;
    setError(undefined);
    setSuccess(undefined);
    try {
      validateResourceColumn(
        columnName,
        attributeKey,
        new Map(
          data.columns.map((column) => [
            column.columnName,
            column.attributeKey,
          ]),
        ),
      );
    } catch (error) {
      setError(
        error instanceof Error ? error.message : "Check the column definition.",
      );
      return;
    }
    const controller = new AbortController();
    pending.current?.abort();
    pending.current = controller;
    setBusy(true);
    try {
      const response = await scope.run(
        () =>
          runtime.api.configureLogResourceColumn(
            sink.id,
            columnName,
            { expectedRevision: data.sinkRevision, attributeKey },
            { signal: controller.signal },
          ),
        controller.signal,
      );
      if (controller.signal.aborted) return;
      if (
        response.tableId !== sink.logsTableId ||
        !response.columns.some(
          (column) =>
            column.columnName === columnName &&
            column.attributeKey === attributeKey,
        )
      ) {
        setNeedsRefresh(true);
        setError(
          "The service did not confirm this column. Refresh columns before retrying.",
        );
        return;
      }
      setConfirmed(response);
      setSuccess(`Configured ${columnName} for future accepted requests.`);
      setColumnName("");
      setAttributeKey("");
      onRevisionSaved();
    } catch (error) {
      if (!controller.signal.aborted) {
        setError(errorMessage(error));
        if (
          error &&
          typeof error === "object" &&
          "status" in error &&
          error.status === 409
        )
          setNeedsRefresh(true);
      }
    } finally {
      if (!controller.signal.aborted) setBusy(false);
    }
  };
  return (
    <>
      <p>
        Add a native string column from an exact resource attribute key. This
        applies to future accepted requests; existing data is not backfilled.
      </p>
      <p className="hint">
        Missing or non-string values become null; empty strings stay empty.
        Original OTLP fields remain retained. In-flight requests can still use
        an earlier revision.
      </p>
      {list.isPending && !confirmed ? (
        <p role="status">Loading resource columns…</p>
      ) : list.isError && !confirmed ? (
        <Callout tone="error" title="Could not load resource columns">
          <p>{errorMessage(list.error)}</p>
          <Button onClick={refresh}>Refresh columns</Button>
        </Callout>
      ) : data ? (
        data.tableId !== sink.logsTableId || data.columns.length > 16 ? (
          <Callout tone="error" title="Column configuration unavailable">
            <p>
              The returned configuration does not match the supported logs
              destination.
            </p>
            <Button onClick={refresh}>Refresh columns</Button>
          </Callout>
        ) : (
          <>
            {data.columns.length ? (
              <table className="log-table">
                <caption>Configured resource string columns</caption>
                <thead>
                  <tr>
                    <th scope="col">Column</th>
                    <th scope="col">Resource attribute key</th>
                  </tr>
                </thead>
                <tbody>
                  {data.columns.map((column) => (
                    <tr key={column.columnName}>
                      <td>{column.columnName}</td>
                      <td>
                        <code style={{ whiteSpace: "pre-wrap" }}>
                          {JSON.stringify(column.attributeKey)}
                        </code>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            ) : (
              <p>No resource string columns configured.</p>
            )}
            <p>{data.columns.length} of 16 columns configured.</p>
            <details>
              <summary>Column configuration details</summary>
              <dl>
                <dt>Sink revision</dt>
                <dd>{data.sinkRevision}</dd>
                <dt>Table</dt>
                <dd>{data.tableId}</dd>
                <dt>Version</dt>
                <dd>{data.versionId}</dd>
              </dl>
            </details>
            <Button
              type="button"
              variant="ghost"
              onClick={refresh}
              disabled={busy}
            >
              Refresh columns
            </Button>
            {data.columns.length >= 16 ? (
              <Callout title="Column limit reached">
                This sink supports at most 16 resource string columns.
              </Callout>
            ) : (
              <form
                className="stack-form"
                onSubmit={(event) => void submit(event)}
              >
                <Field
                  label="Log column name"
                  hint="attr_ followed by a lowercase letter, then lowercase letters, digits or underscores; up to 64 bytes."
                >
                  <TextField
                    mono
                    value={columnName}
                    disabled={busy}
                    onChange={(event) => setColumnName(event.target.value)}
                    placeholder="attr_team"
                    required
                  />
                </Field>
                <Field
                  label="Resource attribute key"
                  hint="Exact, case sensitive; whitespace is preserved. Up to 1,024 UTF-8 bytes."
                >
                  <TextField
                    mono
                    value={attributeKey}
                    disabled={busy}
                    onChange={(event) => setAttributeKey(event.target.value)}
                    placeholder="deployment.team"
                    required
                  />
                </Field>
                <Button
                  type="submit"
                  loading={busy}
                  disabled={busy || needsRefresh}
                >
                  Add resource column
                </Button>
              </form>
            )}
            {error ? (
              <Callout tone="error" title="Could not configure resource column">
                <p>{error}</p>
                {needsRefresh ? (
                  <p>
                    Refresh columns, review the current definitions, then try
                    again.
                  </p>
                ) : null}
              </Callout>
            ) : null}
            {success ? <p role="status">{success}</p> : null}
          </>
        )
      ) : null}
    </>
  );
}
