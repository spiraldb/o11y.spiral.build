import { useEffect, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import type { Objects } from "@o11y/api";
import { Button, Callout, Status } from "@spiraldb/react/controls";
import { useSpiralQueryScope } from "@spiraldb/react/spiral";

import type { BrowserRuntime } from "./auth.ts";
import { errorMessage } from "./errors.ts";
import { useScopedQuery } from "./queries.ts";

type Sink = Objects.O11ySink;
type SinkIngest = Objects.O11ySinkIngest;

/** The sink's signal Tables, in display order. */
function sinkTables(sink: Sink) {
  return [
    { signal: "Logs", tableId: sink.logsTableId, path: sink.logsBinding.path },
    ...(sink.traces ? [{ signal: "Traces", tableId: sink.traces.tableId, path: sink.traces.binding.path }] : []),
    ...(sink.metrics ? [{ signal: "Metrics", tableId: sink.metrics.tableId, path: sink.metrics.binding.path }] : []),
  ];
}

/** Tables of the sink without a recorded fold. */
export function unfoldedTables(sink: Sink, ingest: SinkIngest) {
  return sinkTables(sink).filter(
    (table) => !ingest.folds.some((fold) => fold.tableId === table.tableId),
  );
}

function proposalMessage(error: unknown): string {
  const status =
    error && typeof error === "object" && "status" in error ? error.status : undefined;
  if (status === 412)
    return "Spiral refused the request. This app's installation must reach the sink's Project.";
  if (status === 409)
    return "Every Table of this sink is already set up. Reload to see it.";
  return errorMessage(error);
}

export function useSinkIngest(sink: Sink, runtime: BrowserRuntime) {
  return useScopedQuery(
    ["sink-ingest", sink.id],
    (signal) => runtime.api.getSinkIngest(sink.id, { signal }),
    true,
    // Coming back from Studio refocuses the tab; read the request's outcome then.
    { refetchOnWindowFocus: true, retry: false },
  );
}

/**
 * Ingest setup: proposes the fold and maintenance Automations of the sink's Tables as one
 * Spiral Action, which the user approves in Studio. Until a Table's fold is recorded, each
 * request commits its rows directly.
 */
export function IngestSetup({
  sink,
  runtime,
  editable,
}: {
  sink: Sink;
  runtime: BrowserRuntime;
  editable: boolean;
}) {
  const ingest = useSinkIngest(sink, runtime);
  const scope = useSpiralQueryScope();
  const cache = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const pending = useRef<AbortController | undefined>(undefined);
  useEffect(() => () => pending.current?.abort(), [sink.id]);
  if (ingest.isPending) return <p role="status">Checking ingest setup…</p>;
  if (ingest.isError)
    return (
      <Callout tone="error" title="Could not read ingest setup">
        <p>{errorMessage(ingest.error)}</p>
        <Button onClick={() => void ingest.refetch()}>Retry</Button>
      </Callout>
    );
  const missing = unfoldedTables(sink, ingest.data);
  const request = ingest.data.latestRequest;
  const isPending = request?.status === "pending";
  const propose = async () => {
    if (pending.current) return;
    const controller = new AbortController();
    pending.current = controller;
    const { signal } = controller;
    setBusy(true);
    setError(undefined);
    try {
      const proposal = await scope.run(
        () => runtime.api.proposeSinkIngest(sink.id, { signal }),
        signal,
      );
      if (signal.aborted) return;
      if (proposal.studioUrl) {
        window.location.assign(proposal.studioUrl);
        return;
      }
      await cache.invalidateQueries({ queryKey: [...scope.key, "o11y", "sink-ingest", sink.id] });
    } catch (caught) {
      if (!signal.aborted) setError(proposalMessage(caught));
    } finally {
      pending.current = undefined;
      setBusy(false);
    }
  };
  return (
    <div className="ingest-setup">
      <ul className="settings-list" aria-label="Ingest setup by Table">
        {sinkTables(sink).map((table) => {
          const isFolded = !missing.some((item) => item.tableId === table.tableId);
          return (
            <li key={table.tableId} className="settings-list-item">
              <div className="settings-list-main">
                <strong>{table.signal}</strong>
                <span><code>{table.path}</code></span>
                <span>
                  {isFolded
                    ? "Spiral schedules publication to main every minute."
                    : "Each request commits directly to main."}
                </span>
              </div>
              <div className="settings-list-action">
                <Status tone="ok">
                  {isFolded ? "Scheduled" : "Direct"}
                </Status>
              </div>
            </li>
          );
        })}
      </ul>
      {missing.length ? (
        <div className="inline-actions">
          {editable ? (
            <Button variant="primary" loading={busy} onClick={() => void propose()}>
              {isPending ? "Continue in Studio" : "Set up ingest"}
            </Button>
          ) : null}
          {isPending ? (
            <span className="muted">Waiting for approval in Studio.</span>
          ) : request?.status === "rejected" ? (
            <span className="muted">
              The last request was not approved: it was declined, expired or failed.
            </span>
          ) : null}
        </div>
      ) : null}
      {error ? (
        <Callout tone="error" title="Could not propose ingest setup">
          <p>{error}</p>
        </Callout>
      ) : null}
    </div>
  );
}
