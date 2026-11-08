// Generated from service contract IR and OpenAPI. Do not edit.
import { RawClient, continuationToken, encodePathSegment } from "./runtime.ts";
import type { CallOptions, ClientOptions } from "./runtime.ts";
import { decodeO11yError } from "./errors.ts";
import type * as Types from "./types.ts";

export class O11yClient extends RawClient {
  constructor(baseUrl: string | URL, options: ClientOptions = {}) {
    super(baseUrl, options, decodeO11yError);
  }

  /** PUT /api/sinks/{sink_id}/logs/columns/{column_name}. */
  configureLogResourceColumn(sinkId: Types.O11ySinkId, columnName: string, request: Types.O11yConfigureLogResourceColumnRequest, options: CallOptions = {}): Promise<Types.O11yLogResourceColumnsResponse> {
    return this.request<Types.O11yLogResourceColumnsResponse>("PUT", `/api/sinks/${encodePathSegment(String(sinkId))}/logs/columns/${encodePathSegment(String(columnName))}`, request, { ...options, authenticated: true });
  }

  /** PUT /api/sinks/{sink_id}. */
  createSink(sinkId: Types.O11ySinkId, request: Types.O11yCreateSinkRequest, options: CallOptions = {}): Promise<Types.O11ySink> {
    return this.request<Types.O11ySink>("PUT", `/api/sinks/${encodePathSegment(String(sinkId))}`, request, { ...options, authenticated: true });
  }

  /** POST /api/sinks/{sink_id}/metrics/definition. */
  describeMetric(sinkId: Types.O11ySinkId, request: Types.O11yDescribeMetricRequest, options: CallOptions = {}): Promise<Types.O11yMetricDefinitionResponse> {
    return this.request<Types.O11yMetricDefinitionResponse>("POST", `/api/sinks/${encodePathSegment(String(sinkId))}/metrics/definition`, request, { ...options, authenticated: true });
  }

  /** POST /api/sinks/{sink_id}/metrics/names/search. */
  discoverMetricNames(sinkId: Types.O11ySinkId, request: Types.O11yDiscoverMetricNamesRequest, options: CallOptions = {}): Promise<Types.O11yDiscoverMetricNamesResponse> {
    return this.request<Types.O11yDiscoverMetricNamesResponse>("POST", `/api/sinks/${encodePathSegment(String(sinkId))}/metrics/names/search`, request, { ...options, authenticated: true });
  }

  /** PUT /api/sinks/{sink_id}/metrics. */
  enableMetrics(sinkId: Types.O11ySinkId, request: Types.O11yEnableMetricsRequest, options: CallOptions = {}): Promise<Types.O11ySink> {
    return this.request<Types.O11ySink>("PUT", `/api/sinks/${encodePathSegment(String(sinkId))}/metrics`, request, { ...options, authenticated: true });
  }

  /** PUT /api/sinks/{sink_id}/traces. */
  enableTraces(sinkId: Types.O11ySinkId, request: Types.O11yEnableTracesRequest, options: CallOptions = {}): Promise<Types.O11ySink> {
    return this.request<Types.O11ySink>("PUT", `/api/sinks/${encodePathSegment(String(sinkId))}/traces`, request, { ...options, authenticated: true });
  }

  /** GET /api/health. */
  getHealth(options: CallOptions = {}): Promise<Types.O11yHealthResponse> {
    return this.request<Types.O11yHealthResponse>("GET", `/api/health`, undefined, { ...options, authenticated: false });
  }

  /** GET /api/sinks/{sink_id}. */
  getSink(sinkId: Types.O11ySinkId, options: CallOptions = {}): Promise<Types.O11ySink> {
    return this.request<Types.O11ySink>("GET", `/api/sinks/${encodePathSegment(String(sinkId))}`, undefined, { ...options, authenticated: true });
  }

  /** GET /api/sinks/{sink_id}/logs/columns. */
  listLogResourceColumns(sinkId: Types.O11ySinkId, options: CallOptions = {}): Promise<Types.O11yLogResourceColumnsResponse> {
    return this.request<Types.O11yLogResourceColumnsResponse>("GET", `/api/sinks/${encodePathSegment(String(sinkId))}/logs/columns`, undefined, { ...options, authenticated: true });
  }

  /** POST /api/sinks/list. */
  listSinks(request: Types.O11yListSinksRequest, options: CallOptions = {}): Promise<Types.O11ySinkPage> {
    return this.request<Types.O11ySinkPage>("POST", `/api/sinks/list`, request, { ...options, authenticated: true });
  }

  /** Lazily fetch pages, preserving filters and forwarding opaque continuation tokens. */
  async *listSinksPages(request: Types.O11yListSinksRequest, options: CallOptions = {}): AsyncGenerator<Types.O11ySinkPage> {
    const pageRequest = structuredClone(request ?? {}) as NonNullable<Types.O11yListSinksRequest>;
    while (true) {
      const page = await this.listSinks(pageRequest, options);
      const nextToken = continuationToken(page["nextPageToken"], pageRequest["pageToken"]);
      yield page;
      if (nextToken === undefined) return;
      pageRequest["pageToken"] = nextToken;
    }
  }

  /** Lazily yield typed items across pages, including empty intermediate pages. */
  async *listSinksItems(request: Types.O11yListSinksRequest, options: CallOptions = {}): AsyncGenerator<Types.O11ySink> {
    for await (const page of this.listSinksPages(request, options)) {
      yield* page["sinks"];
    }
  }

  /** POST /api/sinks/{sink_id}/traces/lookup. */
  lookupTrace(sinkId: Types.O11ySinkId, request: Types.O11yLookupTraceRequest, options: CallOptions = {}): Promise<Types.O11ySearchTracesResponse> {
    return this.request<Types.O11ySearchTracesResponse>("POST", `/api/sinks/${encodePathSegment(String(sinkId))}/traces/lookup`, request, { ...options, authenticated: true });
  }

  /** POST /api/sinks/{sink_id}/metrics/query/range. */
  queryMetricRange(sinkId: Types.O11ySinkId, request: Types.O11yQueryMetricRangeRequest, options: CallOptions = {}): Promise<Types.O11yQueryMetricRangeResponse> {
    return this.request<Types.O11yQueryMetricRangeResponse>("POST", `/api/sinks/${encodePathSegment(String(sinkId))}/metrics/query/range`, request, { ...options, authenticated: true });
  }

  /** POST /api/sinks/{sink_id}/logs/search. */
  searchLogs(sinkId: Types.O11ySinkId, request: Types.O11ySearchLogsRequest, options: CallOptions = {}): Promise<Types.O11ySearchLogsResponse> {
    return this.request<Types.O11ySearchLogsResponse>("POST", `/api/sinks/${encodePathSegment(String(sinkId))}/logs/search`, request, { ...options, authenticated: true });
  }

  /** POST /api/sinks/{sink_id}/metrics/points/search. */
  searchMetricPoints(sinkId: Types.O11ySinkId, request: Types.O11ySearchMetricPointsRequest, options: CallOptions = {}): Promise<Types.O11ySearchMetricPointsResponse> {
    return this.request<Types.O11ySearchMetricPointsResponse>("POST", `/api/sinks/${encodePathSegment(String(sinkId))}/metrics/points/search`, request, { ...options, authenticated: true });
  }

  /** POST /api/sinks/{sink_id}/traces/search. */
  searchTraces(sinkId: Types.O11ySinkId, request: Types.O11ySearchTracesRequest, options: CallOptions = {}): Promise<Types.O11ySearchTracesResponse> {
    return this.request<Types.O11ySearchTracesResponse>("POST", `/api/sinks/${encodePathSegment(String(sinkId))}/traces/search`, request, { ...options, authenticated: true });
  }

  /** PATCH /api/sinks/{sink_id}. */
  updateSink(sinkId: Types.O11ySinkId, request: Types.O11yUpdateSinkRequest, options: CallOptions = {}): Promise<Types.O11ySink> {
    return this.request<Types.O11ySink>("PATCH", `/api/sinks/${encodePathSegment(String(sinkId))}`, request, { ...options, authenticated: true });
  }
}
