// Log, trace and metric reads, run in the browser against the sink's Tables with the signed-in
// user's authority, through the o11y service's relay. PromQL, metric definitions and
// time-bucketed values, alerts and configuration stay on the service.
import type { Client } from "@spiraldb/sdk";

import { getLogOtlp, searchLogs, summarizeLogs, type QueryOptions } from "./logs.ts";
import { discoverMetricNames, searchMetricPoints, searchMetricSeries } from "./metrics.ts";
import { BrowserQueries, type SinkDirectory } from "./session.ts";
import { lookupTrace, searchTraces } from "./traces.ts";
import type * as Wire from "./types.ts";

export type { QueryOptions };
export { appSinks, projectSinks } from "./directories.ts";
export { relayedClient } from "./session.ts";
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
  lookupTrace(
    sinkId: string,
    request: Wire.LookupTraceRequest,
    options?: QueryOptions,
  ): Promise<Wire.SearchTracesResponse>;
  searchTraces(
    sinkId: string,
    request: Wire.SearchTracesRequest,
    options?: QueryOptions,
  ): Promise<Wire.SearchTracesResponse>;
  searchMetricPoints(
    sinkId: string,
    request: Wire.SearchMetricPointsRequest,
    options?: QueryOptions,
  ): Promise<Wire.SearchMetricPointsResponse>;
  discoverMetricNames(
    sinkId: string,
    request: Wire.DiscoverMetricNamesRequest,
    options?: QueryOptions,
  ): Promise<Wire.DiscoverMetricNamesResponse>;
  searchMetricSeries(
    sinkId: string,
    request: Wire.SearchMetricSeriesRequest,
    options?: QueryOptions,
  ): Promise<Wire.SearchMetricSeriesResponse>;
  /** Time-bucketed metric values, computed by the service. */
  queryMetricTimeseries(
    sinkId: string,
    request: Wire.QueryMetricTimeseriesRequest,
    options?: QueryOptions,
  ): Promise<Wire.QueryMetricTimeseriesResponse>;
}

/**
 * The reads of one kind of sink, which `directory` addresses, through `client`, an SDK client of
 * the relay ({@link relayedClient}).
 */
export function signalQueries(directory: SinkDirectory, client: Client): SignalQueries {
  const queries = new BrowserQueries(directory, client);
  return {
    queryMetricTimeseries: (sinkId, request, options) =>
      directory.queryMetricTimeseries(sinkId, request, options),
    searchLogs: (sinkId, request, options) => searchLogs(queries, sinkId, request, options),
    summarizeLogs: (sinkId, request, options) => summarizeLogs(queries, sinkId, request, options),
    getLogOtlp: (sinkId, request, options) => getLogOtlp(queries, sinkId, request, options),
    lookupTrace: (sinkId, request, options) => lookupTrace(queries, sinkId, request, options),
    searchTraces: (sinkId, request, options) => searchTraces(queries, sinkId, request, options),
    searchMetricPoints: (sinkId, request, options) =>
      searchMetricPoints(queries, sinkId, request, options),
    discoverMetricNames: (sinkId, request, options) =>
      discoverMetricNames(queries, sinkId, request, options),
    searchMetricSeries: (sinkId, request, options) =>
      searchMetricSeries(queries, sinkId, request, options),
  };
}
