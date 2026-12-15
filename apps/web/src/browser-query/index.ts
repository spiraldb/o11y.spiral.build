// Log, trace and metric-point reads, run in the browser against the sink's Tables with the
// signed-in user's delegated authority. PromQL, alerts and configuration stay on the service.
import type { O11yClient } from "@o11y/api";

import { getLogOtlp, searchLogs, summarizeLogs, type QueryOptions } from "./logs.ts";
import { BrowserQueries, type SessionEvents } from "./session.ts";
import type * as Wire from "./types.ts";

export type { QueryOptions };
export type * as Wire from "./types.ts";

/** The reads views make, each answering with the shape the service answered with. */
export interface SignalQueries {
  searchLogs(
    sinkId: string,
    request: Wire.SearchLogsRequest,
    options?: QueryOptions,
  ): Promise<Wire.SearchLogsResponse>;
  summarizeLogs(
    sinkId: string,
    request: Wire.SummarizeLogsRequest,
    options?: QueryOptions,
  ): Promise<Wire.SummarizeLogsResponse>;
  getLogOtlp(
    sinkId: string,
    request: Wire.GetLogOtlpRequest,
    options?: QueryOptions,
  ): Promise<Wire.GetLogOtlpResponse>;
}

export function signalQueries(api: O11yClient, session: SessionEvents): SignalQueries {
  const queries = new BrowserQueries(api, session);
  return {
    searchLogs: (sinkId, request, options) => searchLogs(queries, sinkId, request, options),
    summarizeLogs: (sinkId, request, options) => summarizeLogs(queries, sinkId, request, options),
    getLogOtlp: (sinkId, request, options) => getLogOtlp(queries, sinkId, request, options),
  };
}
