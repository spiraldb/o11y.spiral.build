// Delegated read access to a sink's Tables from the browser. The o11y service exchanges the
// signed-in session for a short-lived token that reads the sink's Project only; the SDK spends
// it on the stack API and ScanDAL. The session's rotating grant never reaches this code.
import { Client, type Table } from "@spiraldb/sdk";
import type * as Wire from "./types.ts";

import { deadlineExceeded, notFound, unavailable } from "./errors.ts";

/** Renew a credential this long before it expires, so no request carries a nearly dead token. */
export const RENEW_BEFORE_MS = 60_000;
/** How long one browser query may run, as the service allowed it. */
export const QUERY_DEADLINE_MS = 20_000;

interface Credential {
  accessToken: string;
  apiUrl: string;
  scandalUrl: string;
  expiresAt: number;
}

export interface SessionEvents {
  /** Called whenever the signed-in session changes, including sign-out and another tab's sign-in. */
  subscribe(listener: () => void): () => void;
}

/** The configured location of one signal's Table. */
export interface TableBinding {
  projectId: string;
  branch: string;
  path: string;
  tableId: string;
}

export type SignalName = "logs" | "traces" | "metrics";

/**
 * The configured Table of one signal of an active or suspended sink. A sink in another state,
 * or one without the signal, answers as missing, as the service answered.
 */
export function sinkBinding(sink: Wire.Sink, signal: SignalName): TableBinding {
  if (sink.lifecycle !== "active" && sink.lifecycle !== "suspended") throw notFound();
  const destination =
    signal === "logs"
      ? { binding: sink.logsBinding, tableId: sink.logsTableId }
      : signal === "traces"
        ? sink.traces
        : sink.metrics;
  if (!destination) throw notFound();
  return { ...destination.binding, tableId: destination.tableId };
}

/** A sink's logs Table and its resource columns at one sink revision. */
export interface LogSink {
  binding: TableBinding;
  revision: string;
  resourceColumns: Wire.LogResourceColumn[];
}

/**
 * Where a kind of sink keeps its configuration: the read credential for its Project, and the
 * Tables its signals bind. `sinkId` is the key the browser names the sink by.
 */
export interface SinkDirectory {
  /** The value the sink's rows carry as `sink_id`, which every scan filters on. */
  rowSinkId(sinkId: string): string;
  credential(sinkId: string): Promise<Wire.QueryCredential>;
  /** The configured Table of one signal; a sink without it answers as missing. */
  binding(sinkId: string, signal: SignalName, abort?: AbortSignal): Promise<TableBinding>;
  logSink(sinkId: string, abort?: AbortSignal): Promise<LogSink>;
  /** Time-bucketed metric values, which the service computes for the sink. */
  queryMetricTimeseries(
    sinkId: string,
    request: Wire.QueryMetricTimeseriesRequest,
    options?: { signal?: AbortSignal },
  ): Promise<Wire.QueryMetricTimeseriesResponse>;
}

export class BrowserQueries {
  private readonly credentials = new Map<string, Promise<Credential>>();
  private readonly clients = new Map<string, { key: string; client: Client }>();
  private generation = 0;

  constructor(
    private readonly directory: SinkDirectory,
    session: SessionEvents,
    private readonly now: () => number = Date.now,
  ) {
    // A credential belongs to the session that requested it; drop every one when it changes.
    session.subscribe(() => {
      this.generation += 1;
      this.credentials.clear();
      this.clients.clear();
    });
  }

  /** The current delegated token for `sinkId`, requested again shortly before it expires. */
  private async credential(sinkId: string): Promise<Credential> {
    const cached = this.credentials.get(sinkId);
    if (cached) {
      const credential = await cached.catch(() => undefined);
      if (credential && credential.expiresAt - RENEW_BEFORE_MS > this.now()) return credential;
      if (this.credentials.get(sinkId) !== cached) return this.credential(sinkId);
    }
    const generation = this.generation;
    const requested = this.directory.credential(sinkId).then(
      (value: Wire.QueryCredential): Credential => ({
        accessToken: value.accessToken,
        apiUrl: value.apiUrl,
        scandalUrl: value.scandalUrl,
        expiresAt: this.now() + value.expiresInSeconds * 1000,
      }),
    );
    // One request at a time per sink; a failed one is not cached.
    if (generation === this.generation) this.credentials.set(sinkId, requested);
    requested.catch(() => {
      if (this.credentials.get(sinkId) === requested) this.credentials.delete(sinkId);
    });
    return requested;
  }

  /**
   * An SDK client that reads with the sink's delegated token. Each tab requests its own
   * credentials: they do not rotate, so tabs need no coordination beyond the session events
   * that clear them.
   */
  async client(sinkId: string): Promise<Client> {
    const generation = this.generation;
    const { apiUrl, scandalUrl } = await this.credential(sinkId);
    const key = `${apiUrl} ${scandalUrl}`;
    const cached = this.clients.get(sinkId);
    if (cached?.key === key) return cached.client;
    const client = new Client({
      apiUrl,
      token: async () => (await this.credential(sinkId)).accessToken,
      scandal: { url: scandalUrl },
    });
    // The SDK keeps the ScanDAL capability it exchanged in its client, so a client made for one
    // session never serves the next.
    if (generation === this.generation) this.clients.set(sinkId, { key, client });
    return client;
  }

  /** The configured Table of one signal of `sinkId`. */
  binding(sinkId: string, signal: SignalName, abort?: AbortSignal): Promise<TableBinding> {
    return this.directory.binding(sinkId, signal, abort);
  }

  /** The value the sink's rows carry as `sink_id`. */
  rowSinkId(sinkId: string): string {
    return this.directory.rowSinkId(sinkId);
  }

  /** The sink's logs Table and its resource columns. */
  logSink(sinkId: string, abort?: AbortSignal): Promise<LogSink> {
    return this.directory.logSink(sinkId, abort);
  }

  /**
   * The Table bound at the binding's path on the branch head now, with the branch head's
   * commit. A Table other than the configured one answers as missing.
   */
  async resolve(
    sinkId: string,
    binding: TableBinding,
    signal?: AbortSignal,
  ): Promise<{ table: Table; commitId: string }> {
    const project = (await this.client(sinkId)).project(binding.projectId);
    const head = await project.branch(binding.branch, signal);
    const table = await project.table(head, binding.path.split("/"), signal);
    if (!table || table.identity.resourceId !== binding.tableId) throw notFound();
    return { table, commitId: head.commitId };
  }

  /** The Table at `path` as of an exact Project commit. */
  async resolveAt(
    sinkId: string,
    binding: TableBinding,
    commitId: string,
    signal?: AbortSignal,
  ): Promise<Table> {
    const project = (await this.client(sinkId)).project(binding.projectId);
    const table = await project.table(
      { projectId: binding.projectId, branchId: "", commitId },
      binding.path.split("/"),
      signal,
    );
    if (!table || table.identity.resourceId !== binding.tableId) throw notFound();
    return table;
  }
}

/** The status-bearing failures of Spiral reads, as the service reported them. */
export function storageError(error: unknown): unknown {
  if (error && typeof error === "object" && "errorName" in error) return error;
  const status =
    error && typeof error === "object" && "status" in error ? error.status : undefined;
  if (status === 401 || status === 403 || status === 404) return notFound();
  if (error instanceof DOMException && error.name === "AbortError") return error;
  return unavailable();
}

/**
 * Run `query` with the service's deadline. The signal aborts outstanding reads at the deadline
 * or when the caller's signal aborts.
 */
export async function withDeadline<T>(
  query: (signal: AbortSignal, deadline: number) => Promise<T>,
  outer?: AbortSignal,
  now: () => number = Date.now,
): Promise<T> {
  const deadline = now() + QUERY_DEADLINE_MS;
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(deadlineExceeded()), QUERY_DEADLINE_MS);
  const forward = () => controller.abort(outer?.reason);
  outer?.addEventListener("abort", forward, { once: true });
  try {
    return await Promise.race([
      query(controller.signal, deadline),
      new Promise<never>((_, reject) =>
        controller.signal.addEventListener("abort", () => reject(controller.signal.reason), {
          once: true,
        }),
      ),
    ]);
  } catch (error) {
    throw storageError(error);
  } finally {
    clearTimeout(timer);
    outer?.removeEventListener("abort", forward);
  }
}
