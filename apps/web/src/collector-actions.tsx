import { useEffect, useEffectEvent, useRef, useState } from "react";
import { Link, useLocation, useNavigate } from "react-router";
import type { Objects } from "@o11y/api";
import { Button, Callout } from "@spiraldb/react/controls";
import { useSpiralQueryScope } from "@spiraldb/react/spiral";

import type { BrowserRuntime } from "./auth.ts";
import { errorMessage } from "./errors.ts";
import { sinkPath } from "./routes.ts";

type Sink = Objects.O11ySink;

type PendingProducer = {
  requestId: string;
  sinkId: string;
  expectedRevision: string;
};

const uuid = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/i;
const storageKey = (state: string) => `o11y.collector-action.${state}`;

/** Match the exact request and state recorded in this tab before leaving for Studio. */
export function collectorReturn(search: string, storage: Pick<Storage, "getItem">) {
  const params = new URLSearchParams(search);
  const states = params.getAll("state");
  const requests = params.getAll("request_id");
  if (states.length !== 1 || requests.length !== 1) return;
  const [state] = states;
  const [requestId] = requests;
  if (!uuid.test(state) || !uuid.test(requestId)) return;
  try {
    const stored: Partial<PendingProducer> | null = JSON.parse(storage.getItem(storageKey(state)) ?? "null");
    if (
      stored?.requestId === requestId &&
      typeof stored.sinkId === "string" &&
      uuid.test(stored.sinkId) &&
      typeof stored.expectedRevision === "string" &&
      /^\d+$/.test(stored.expectedRevision)
    ) {
      return { state, requestId, sinkId: stored.sinkId, expectedRevision: stored.expectedRevision };
    }
  } catch {
    // No readable record in this tab.
  }
}

function readCollectorReturn(search: string) {
  try {
    return collectorReturn(search, window.sessionStorage);
  } catch {
    return undefined;
  }
}

function studioLink(value: string): string {
  const url = new URL(value);
  const loopback = ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);
  if (
    (url.protocol !== "https:" && !(url.protocol === "http:" && loopback)) ||
    url.username || url.password
  ) throw new Error("Invalid Studio URL");
  return url.href;
}

export function StartCollectorProducer({ sink, runtime }: { sink: Sink; runtime: BrowserRuntime }) {
  const scope = useSpiralQueryScope();
  const attempt = useRef<{ state: string; revision: string } | undefined>(undefined);
  const pending = useRef<AbortController | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);
  useEffect(() => () => pending.current?.abort(), []);
  const start = async () => {
    if (pending.current) return;
    const controller = new AbortController();
    pending.current = controller;
    setBusy(true);
    setError(false);
    if (attempt.current?.revision !== sink.revision) {
      attempt.current = { state: crypto.randomUUID(), revision: sink.revision };
    }
    const { state } = attempt.current;
    try {
      const response = await scope.run(
        () => runtime.api.startCollectorProducer(sink.id, { state }, { signal: controller.signal }),
        controller.signal,
      );
      if (controller.signal.aborted) return;
      const url = studioLink(response.studioUrl);
      window.sessionStorage.setItem(storageKey(state), JSON.stringify({
        requestId: response.requestId,
        sinkId: sink.id,
        expectedRevision: sink.revision,
      } satisfies PendingProducer));
      window.location.assign(url);
    } catch {
      if (!controller.signal.aborted) setError(true);
    } finally {
      if (!controller.signal.aborted) {
        pending.current = undefined;
        setBusy(false);
      }
    }
  };
  return (
    <>
      <Button onClick={() => void start()} loading={busy}>Configure Workload in Spiral</Button>
      {error ? (
        <Callout tone="error" title="Could not start Workload setup">
          Retry or use the manual steps below.
        </Callout>
      ) : null}
    </>
  );
}

export function CollectorProducerReturn({
  runtime,
  onSaved,
}: {
  runtime: BrowserRuntime;
  onSaved: (sink: Sink) => void;
}) {
  const { search } = useLocation();
  const navigate = useNavigate();
  const scope = useSpiralQueryScope();
  const [retry, setRetry] = useState(0);
  const [error, setError] = useState<string>();
  const attempt = readCollectorReturn(search);
  const complete = useEffectEvent(async (signal: AbortSignal) => {
    if (!attempt) return;
    setError(undefined);
    try {
      const result = await scope.run(
        () => runtime.api.completeCollectorProducer(
          attempt.sinkId, attempt.requestId, { expectedRevision: attempt.expectedRevision }, { signal },
        ),
        signal,
      );
      if (signal.aborted) return;
      if (result.sink.id !== attempt.sinkId || !result.sink.allowedProducerIds.includes(result.workloadId)) {
        throw new Error("Unexpected Workload setup result");
      }
      window.sessionStorage.removeItem(storageKey(attempt.state));
      onSaved(result.sink);
      navigate(sinkPath(attempt.sinkId, "Manage", "collector"), {
        replace: true,
        state: { collectorProducer: result.workloadId },
      });
    } catch (failure) {
      if (!signal.aborted) setError(errorMessage(failure));
    }
  });
  useEffect(() => {
    if (!scope.enabled || !attempt?.requestId) return;
    const controller = new AbortController();
    void complete(controller.signal);
    return () => controller.abort();
  }, [scope.enabled, attempt?.requestId, retry]);

  if (!attempt) {
    return (
      <Callout tone="error" title="This Workload setup could not be matched">
        <p>Open the Collector settings and start again in this tab.</p>
        <Link to="/">Back to workspace</Link>
      </Callout>
    );
  }
  if (error) {
    return (
      <Callout tone="error" title="Workload setup did not complete">
        <p>{error} You can return to the sink and use manual setup.</p>
        <Button onClick={() => setRetry((value) => value + 1)}>Retry</Button>
        <Link to={sinkPath(attempt.sinkId, "Manage", "collector")}>Back to Collector settings</Link>
      </Callout>
    );
  }
  return <p role="status">Checking the approved Workload…</p>;
}
