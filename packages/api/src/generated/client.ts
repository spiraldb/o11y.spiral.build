// Generated from service contract IR and OpenAPI. Do not edit.
import { RawClient, continuationToken, encodePathSegment } from "./runtime.ts";
import type { CallOptions, ClientOptions } from "./runtime.ts";
import { decodeO11yError } from "./errors.ts";
import type * as Types from "./types.ts";

export class O11yClient extends RawClient {
  constructor(baseUrl: string | URL, options: ClientOptions = {}) {
    super(baseUrl, options, decodeO11yError);
  }

  /** POST /api/projects/{project_id}/sinks/{tag}/resource-columns. */
  addProjectSinkResourceColumn(projectId: string, tag: string, request: Types.O11yAddProjectSinkResourceColumnRequest, options: CallOptions = {}): Promise<Types.O11yProjectSink> {
    return this.request<Types.O11yProjectSink>("POST", `/api/projects/${encodePathSegment(String(projectId))}/sinks/${encodePathSegment(String(tag))}/resource-columns`, request, { ...options, authenticated: true });
  }

  /** PUT /api/sinks/{sink_id}/logs/columns/{column_name}. */
  configureLogResourceColumn(sinkId: Types.O11ySinkId, columnName: string, request: Types.O11yConfigureLogResourceColumnRequest, options: CallOptions = {}): Promise<Types.O11yLogResourceColumnsResponse> {
    return this.request<Types.O11yLogResourceColumnsResponse>("PUT", `/api/sinks/${encodePathSegment(String(sinkId))}/logs/columns/${encodePathSegment(String(columnName))}`, request, { ...options, authenticated: true });
  }

  /** PUT /api/alert-rules/{rule_id}. */
  createAlertRule(ruleId: Types.O11yAlertRuleId, request: Types.O11yCreateAlertRuleRequest, options: CallOptions = {}): Promise<Types.O11yAlertRule> {
    return this.request<Types.O11yAlertRule>("PUT", `/api/alert-rules/${encodePathSegment(String(ruleId))}`, request, { ...options, authenticated: true });
  }

  /** POST /api/projects/{project_id}/sinks/{tag}/query-credentials. */
  createProjectSinkQueryCredential(projectId: string, tag: string, options: CallOptions = {}): Promise<Types.O11yQueryCredential> {
    return this.request<Types.O11yQueryCredential>("POST", `/api/projects/${encodePathSegment(String(projectId))}/sinks/${encodePathSegment(String(tag))}/query-credentials`, undefined, { ...options, authenticated: true });
  }

  /** POST /api/sinks/{sink_id}/query-credentials. */
  createQueryCredential(sinkId: Types.O11ySinkId, options: CallOptions = {}): Promise<Types.O11yQueryCredential> {
    return this.request<Types.O11yQueryCredential>("POST", `/api/sinks/${encodePathSegment(String(sinkId))}/query-credentials`, undefined, { ...options, authenticated: true });
  }

  /** PUT /api/sinks/{sink_id}. */
  createSink(sinkId: Types.O11ySinkId, request: Types.O11yCreateSinkRequest, options: CallOptions = {}): Promise<Types.O11ySink> {
    return this.request<Types.O11ySink>("PUT", `/api/sinks/${encodePathSegment(String(sinkId))}`, request, { ...options, authenticated: true });
  }

  /** DELETE /api/alert-rules/{rule_id}. */
  deleteAlertRule(ruleId: Types.O11yAlertRuleId, request: Types.O11yDeleteAlertRuleRequest, options: CallOptions = {}): Promise<null> {
    return this.request<null>("DELETE", `/api/alert-rules/${encodePathSegment(String(ruleId))}`, request, { ...options, authenticated: true });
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

  /** DELETE /api/browser/session. */
  endBrowserSession(options: CallOptions = {}): Promise<null> {
    return this.request<null>("DELETE", `/api/browser/session`, undefined, { ...options, authenticated: false });
  }

  /** GET /api/alert-rules/{rule_id}. */
  getAlertRule(ruleId: Types.O11yAlertRuleId, options: CallOptions = {}): Promise<Types.O11yAlertRule> {
    return this.request<Types.O11yAlertRule>("GET", `/api/alert-rules/${encodePathSegment(String(ruleId))}`, undefined, { ...options, authenticated: true });
  }

  /** GET /api/alert-rules/{rule_id}/evaluation. */
  getAlertRuleEvaluation(ruleId: Types.O11yAlertRuleId, options: CallOptions = {}): Promise<Types.O11yAlertRuleEvaluationResponse> {
    return this.request<Types.O11yAlertRuleEvaluationResponse>("GET", `/api/alert-rules/${encodePathSegment(String(ruleId))}/evaluation`, undefined, { ...options, authenticated: true });
  }

  /** GET /api/browser/session. */
  getBrowserSession(options: CallOptions = {}): Promise<Types.O11yBrowserSession> {
    return this.request<Types.O11yBrowserSession>("GET", `/api/browser/session`, undefined, { ...options, authenticated: true });
  }

  /** GET /api/health. */
  getHealth(options: CallOptions = {}): Promise<Types.O11yHealthResponse> {
    return this.request<Types.O11yHealthResponse>("GET", `/api/health`, undefined, { ...options, authenticated: false });
  }

  /** POST /api/sinks/{sink_id}/logs/otlp. */
  getLogOtlp(sinkId: Types.O11ySinkId, request: Types.O11yGetLogOtlpRequest, options: CallOptions = {}): Promise<Types.O11yGetLogOtlpResponse> {
    return this.request<Types.O11yGetLogOtlpResponse>("POST", `/api/sinks/${encodePathSegment(String(sinkId))}/logs/otlp`, request, { ...options, authenticated: true });
  }

  /** GET /api/projects/{project_id}/sinks/{tag}. */
  getProjectSink(projectId: string, tag: string, options: CallOptions = {}): Promise<Types.O11yProjectSink> {
    return this.request<Types.O11yProjectSink>("GET", `/api/projects/${encodePathSegment(String(projectId))}/sinks/${encodePathSegment(String(tag))}`, undefined, { ...options, authenticated: true });
  }

  /** GET /api/readiness. */
  getReadiness(options: CallOptions = {}): Promise<null> {
    return this.request<null>("GET", `/api/readiness`, undefined, { ...options, authenticated: false });
  }

  /** GET /api/sinks/{sink_id}. */
  getSink(sinkId: Types.O11ySinkId, options: CallOptions = {}): Promise<Types.O11ySink> {
    return this.request<Types.O11ySink>("GET", `/api/sinks/${encodePathSegment(String(sinkId))}`, undefined, { ...options, authenticated: true });
  }

  /** GET /api/sinks/{sink_id}/ingest. */
  getSinkIngest(sinkId: Types.O11ySinkId, options: CallOptions = {}): Promise<Types.O11ySinkIngest> {
    return this.request<Types.O11ySinkIngest>("GET", `/api/sinks/${encodePathSegment(String(sinkId))}/ingest`, undefined, { ...options, authenticated: true });
  }

  /** GET /api/sinks/{sink_id}/alert-rules. */
  listAlertRules(sinkId: Types.O11ySinkId, options: CallOptions = {}): Promise<Types.O11yAlertRulesResponse> {
    return this.request<Types.O11yAlertRulesResponse>("GET", `/api/sinks/${encodePathSegment(String(sinkId))}/alert-rules`, undefined, { ...options, authenticated: true });
  }

  /** GET /api/sinks/{sink_id}/logs/columns. */
  listLogResourceColumns(sinkId: Types.O11ySinkId, options: CallOptions = {}): Promise<Types.O11yLogResourceColumnsResponse> {
    return this.request<Types.O11yLogResourceColumnsResponse>("GET", `/api/sinks/${encodePathSegment(String(sinkId))}/logs/columns`, undefined, { ...options, authenticated: true });
  }

  /** POST /api/project-sinks/list. */
  listProjectSinks(request: Types.O11yListProjectSinksRequest, options: CallOptions = {}): Promise<Types.O11yProjectSinkPage> {
    return this.request<Types.O11yProjectSinkPage>("POST", `/api/project-sinks/list`, request, { ...options, authenticated: true });
  }

  /** Lazily fetch pages, preserving filters and forwarding opaque continuation tokens. */
  async *listProjectSinksPages(request: Types.O11yListProjectSinksRequest, options: CallOptions = {}): AsyncGenerator<Types.O11yProjectSinkPage> {
    const pageRequest = structuredClone(request ?? {}) as NonNullable<Types.O11yListProjectSinksRequest>;
    while (true) {
      const page = await this.listProjectSinks(pageRequest, options);
      const nextToken = continuationToken(page["nextPageToken"], pageRequest["pageToken"]);
      yield page;
      if (nextToken === undefined) return;
      pageRequest["pageToken"] = nextToken;
    }
  }

  /** Lazily yield typed items across pages, including empty intermediate pages. */
  async *listProjectSinksItems(request: Types.O11yListProjectSinksRequest, options: CallOptions = {}): AsyncGenerator<Types.O11yProjectSink> {
    for await (const page of this.listProjectSinksPages(request, options)) {
      yield* page["sinks"];
    }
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

  /** POST /api/alert-rules/{rule_id}/preview. */
  previewAlertRule(ruleId: Types.O11yAlertRuleId, request: Types.O11yPreviewAlertRuleRequest, options: CallOptions = {}): Promise<Types.O11yPreviewAlertRuleResponse> {
    return this.request<Types.O11yPreviewAlertRuleResponse>("POST", `/api/alert-rules/${encodePathSegment(String(ruleId))}/preview`, request, { ...options, authenticated: true });
  }

  /** POST /api/sinks/{sink_id}/ingest/requests. */
  proposeSinkIngest(sinkId: Types.O11ySinkId, options: CallOptions = {}): Promise<Types.O11yIngestProposal> {
    return this.request<Types.O11yIngestProposal>("POST", `/api/sinks/${encodePathSegment(String(sinkId))}/ingest/requests`, undefined, { ...options, authenticated: true });
  }

  /** POST /api/sinks/{sink_id}/metrics/query/instant. */
  queryMetricInstant(sinkId: Types.O11ySinkId, request: Types.O11yQueryMetricInstantRequest, options: CallOptions = {}): Promise<Types.O11yQueryMetricInstantResponse> {
    return this.request<Types.O11yQueryMetricInstantResponse>("POST", `/api/sinks/${encodePathSegment(String(sinkId))}/metrics/query/instant`, request, { ...options, authenticated: true });
  }

  /** POST /api/sinks/{sink_id}/metrics/query/range. */
  queryMetricRange(sinkId: Types.O11ySinkId, request: Types.O11yQueryMetricRangeRequest, options: CallOptions = {}): Promise<Types.O11yQueryMetricRangeResponse> {
    return this.request<Types.O11yQueryMetricRangeResponse>("POST", `/api/sinks/${encodePathSegment(String(sinkId))}/metrics/query/range`, request, { ...options, authenticated: true });
  }

  /** POST /api/sinks/{sink_id}/metrics/timeseries. */
  queryMetricTimeseries(sinkId: Types.O11ySinkId, request: Types.O11yQueryMetricTimeseriesRequest, options: CallOptions = {}): Promise<Types.O11yQueryMetricTimeseriesResponse> {
    return this.request<Types.O11yQueryMetricTimeseriesResponse>("POST", `/api/sinks/${encodePathSegment(String(sinkId))}/metrics/timeseries`, request, { ...options, authenticated: true });
  }

  /** POST /api/projects/{project_id}/sinks/{tag}/metrics/timeseries. */
  queryProjectSinkMetricTimeseries(projectId: string, tag: string, request: Types.O11yQueryMetricTimeseriesRequest, options: CallOptions = {}): Promise<Types.O11yQueryMetricTimeseriesResponse> {
    return this.request<Types.O11yQueryMetricTimeseriesResponse>("POST", `/api/projects/${encodePathSegment(String(projectId))}/sinks/${encodePathSegment(String(tag))}/metrics/timeseries`, request, { ...options, authenticated: true });
  }

  /** PATCH /api/projects/{project_id}/sinks/{tag}. */
  renameProjectSink(projectId: string, tag: string, request: Types.O11yUpdateProjectSinkRequest, options: CallOptions = {}): Promise<Types.O11yProjectSink> {
    return this.request<Types.O11yProjectSink>("PATCH", `/api/projects/${encodePathSegment(String(projectId))}/sinks/${encodePathSegment(String(tag))}`, request, { ...options, authenticated: true });
  }

  /** POST /api/browser/session. */
  restoreBrowserSession(options: CallOptions = {}): Promise<Types.O11yBrowserSession> {
    return this.request<Types.O11yBrowserSession>("POST", `/api/browser/session`, undefined, { ...options, authenticated: true });
  }

  /** POST /api/sinks/{sink_id}/logs/search. */
  searchLogs(sinkId: Types.O11ySinkId, request: Types.O11ySearchLogsRequest, options: CallOptions = {}): Promise<Types.O11ySearchLogsResponse> {
    return this.request<Types.O11ySearchLogsResponse>("POST", `/api/sinks/${encodePathSegment(String(sinkId))}/logs/search`, request, { ...options, authenticated: true });
  }

  /** POST /api/sinks/{sink_id}/metrics/points/search. */
  searchMetricPoints(sinkId: Types.O11ySinkId, request: Types.O11ySearchMetricPointsRequest, options: CallOptions = {}): Promise<Types.O11ySearchMetricPointsResponse> {
    return this.request<Types.O11ySearchMetricPointsResponse>("POST", `/api/sinks/${encodePathSegment(String(sinkId))}/metrics/points/search`, request, { ...options, authenticated: true });
  }

  /** POST /api/sinks/{sink_id}/metrics/series/search. */
  searchMetricSeries(sinkId: Types.O11ySinkId, request: Types.O11ySearchMetricSeriesRequest, options: CallOptions = {}): Promise<Types.O11ySearchMetricSeriesResponse> {
    return this.request<Types.O11ySearchMetricSeriesResponse>("POST", `/api/sinks/${encodePathSegment(String(sinkId))}/metrics/series/search`, request, { ...options, authenticated: true });
  }

  /** POST /api/sinks/{sink_id}/traces/search. */
  searchTraces(sinkId: Types.O11ySinkId, request: Types.O11ySearchTracesRequest, options: CallOptions = {}): Promise<Types.O11ySearchTracesResponse> {
    return this.request<Types.O11ySearchTracesResponse>("POST", `/api/sinks/${encodePathSegment(String(sinkId))}/traces/search`, request, { ...options, authenticated: true });
  }

  /** POST /api/project-sink-setups/{attempt_id}. */
  setUpProjectSink(attemptId: string, request: Types.O11ySinkSetupRequest, options: CallOptions = {}): Promise<Types.O11ySinkSetup> {
    return this.request<Types.O11ySinkSetup>("POST", `/api/project-sink-setups/${encodePathSegment(String(attemptId))}`, request, { ...options, authenticated: true });
  }

  /** POST /api/sinks/{sink_id}/logs/summary. */
  summarizeLogs(sinkId: Types.O11ySinkId, request: Types.O11ySummarizeLogsRequest, options: CallOptions = {}): Promise<Types.O11ySummarizeLogsResponse> {
    return this.request<Types.O11ySummarizeLogsResponse>("POST", `/api/sinks/${encodePathSegment(String(sinkId))}/logs/summary`, request, { ...options, authenticated: true });
  }

  /** PATCH /api/alert-rules/{rule_id}. */
  updateAlertRule(ruleId: Types.O11yAlertRuleId, request: Types.O11yUpdateAlertRuleRequest, options: CallOptions = {}): Promise<Types.O11yAlertRule> {
    return this.request<Types.O11yAlertRule>("PATCH", `/api/alert-rules/${encodePathSegment(String(ruleId))}`, request, { ...options, authenticated: true });
  }

  /** PATCH /api/sinks/{sink_id}. */
  updateSink(sinkId: Types.O11ySinkId, request: Types.O11yUpdateSinkRequest, options: CallOptions = {}): Promise<Types.O11ySink> {
    return this.request<Types.O11ySink>("PATCH", `/api/sinks/${encodePathSegment(String(sinkId))}`, request, { ...options, authenticated: true });
  }
}
