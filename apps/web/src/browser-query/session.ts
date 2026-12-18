// Reads of a sink's Tables from the browser with the signed-in user's authority. The browser
// holds no Spiral token: the SDK sends its Catalog reads and ScanDAL requests to this origin with
// the session cookie, and the app's Worker relays them with the session's access token.
import { Client, type Table } from "@spiraldb/sdk";
import type * as Wire from "./types.ts";

import { deadlineExceeded, notFound, unavailable } from "./errors.ts";

/** How long one browser query may run, as the service allowed it. */
export const QUERY_DEADLINE_MS = 20_000;
/** Where the app's Worker relays Spiral's platform requests, with the token the page never holds. */
export const SPIRAL_RELAY_PATH = "/spiral";
/** Where the app's Worker relays the ScanDAL operations of Table reads. */
export const SCANDAL_RELAY_PATH = `${SPIRAL_RELAY_PATH}/scandal`;

/**
 * An SDK client for `origin` whose requests `fetch` sends with the session cookie: platform and
 * Catalog requests to the Worker's `/spiral` routes, and Table reads to its ScanDAL relay.
 */
export function relayedClient(origin: string, fetch: typeof globalThis.fetch): Client {
  const endpoint = `${origin}${SCANDAL_RELAY_PATH}`;
  return new Client({
    apiUrl: `${origin}${SPIRAL_RELAY_PATH}`,
    fetch,
    scandal: {
      // The Worker authenticates each request with the session's token, and ScanDAL resolves a
      // Table's storage as that user, so a read carries neither a capability nor a storage
      // binding and its access never needs renewing here.
      access: async () => ({ endpoint, capability: "", expiresAt: Number.MAX_SAFE_INTEGER }),
    },
  });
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
 * Where a kind of sink keeps its configuration: the Tables its signals bind. `sinkId` is the
 * key the browser names the sink by.
 */
export interface SinkDirectory {
  /** The value the sink's rows carry as `sink_id`, which every scan filters on. */
  rowSinkId(sinkId: string): string;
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
  constructor(
    private readonly directory: SinkDirectory,
    private readonly client: Client,
  ) {}

  /** The value the sink's rows carry as `sink_id`. */
  rowSinkId(sinkId: string): string {
    return this.directory.rowSinkId(sinkId);
  }

  /** The configured Table of one signal of `sinkId`. */
  binding(sinkId: string, signal: SignalName, abort?: AbortSignal): Promise<TableBinding> {
    return this.directory.binding(sinkId, signal, abort);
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
    binding: TableBinding,
    signal?: AbortSignal,
  ): Promise<{ table: Table; commitId: string }> {
    const project = this.client.project(binding.projectId);
    const head = await project.branch(binding.branch, signal);
    const table = await project.table(head, binding.path.split("/"), signal);
    if (!table || table.identity.resourceId !== binding.tableId) throw notFound();
    return { table, commitId: head.commitId };
  }

  /** The Table at `path` as of an exact Project commit. */
  async resolveAt(
    binding: TableBinding,
    commitId: string,
    signal?: AbortSignal,
  ): Promise<Table> {
    const project = this.client.project(binding.projectId);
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
