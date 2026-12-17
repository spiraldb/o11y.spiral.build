// Generated from service contract IR and OpenAPI. Do not edit.

import type { JsonValue } from "./runtime.ts";
export type { JsonValue } from "./runtime.ts";

export type ErrorEnvelope = { errorCode: string; errorInstanceId: string; errorName: string; parameters?: Record<string, string>; };

export type O11y = null;

export type O11yAddProjectSinkResourceColumnRequest = { attributeKey: string; };

export type O11yAlertCondition = "pending" | "firing" | "resolved" | (string & {});

export type O11yAlertEvaluationFailure = "invalid" | "not_found" | "inactive" | "unsupported" | "budget_exceeded" | "deadline_exceeded" | "unavailable" | "corrupt" | (string & {});

export type O11yAlertEvaluationHealth = "never" | "ok" | "error" | (string & {});

export type O11yAlertEvaluationState = { completedAtUnixMillis?: (string) | (null); error?: (O11yAlertEvaluationFailure) | (null); evaluationTimeUnixMillis?: (string) | (null); health: O11yAlertEvaluationHealth; infos: Array<string>; instances: Array<O11yAlertInstance>; lastSuccessTimeUnixMillis?: (string) | (null); missedEvaluations: string; source?: (O11yAlertSourceProvenance) | (null); warnings: Array<string>; };

export type O11yAlertInstance = { activeSinceUnixMillis: string; condition: O11yAlertCondition; firingSinceUnixMillis?: (string) | (null); labels: Record<string, string>; lastSeenUnixMillis: string; resolvedAtUnixMillis?: (string) | (null); value: string; };

export type O11yAlertRule = { id: O11yAlertRuleId; revision: O11yAlertRuleRevision; sinkId: O11ySinkId; spec: O11yAlertRuleSpec; };

export type O11yAlertRuleEvaluationResponse = { evaluation: O11yAlertEvaluationState; isEvaluating: boolean; nextEvaluationTimeUnixMillis: string; ruleRevision: O11yAlertRuleRevision; };

export type O11yAlertRuleId = string;

export type O11yAlertRuleRevision = string;

export type O11yAlertRuleSpec = { forSeconds: number; intervalSeconds: number; isEnabled: boolean; metricName: string; name: string; query: string; serviceName?: (string) | (null); };

export type O11yAlertRulesResponse = { rules: Array<O11yAlertRule>; };

export type O11yAlertSourceProvenance = { engine: string; mapping: string; protocolVersion: number; sinkRevision: O11ySinkRevision; tableId: string; versionId: string; };

export type O11yBrowserSession = { expiresAt: string; organizationId: string; userId: string; };

export type O11yConfigureLogResourceColumnRequest = { attributeKey: string; expectedRevision: O11ySinkRevision; };

export type O11yCreateAlertRuleRequest = { sinkId: O11ySinkId; spec: O11yAlertRuleSpec; };

export type O11yCreateSinkRequest = { allowedProducerIds: Array<string>; name: string; projectId: string; };

export type O11yDeleteAlertRuleRequest = { expectedRevision: O11yAlertRuleRevision; };

export type O11yDescribeMetricRequest = { metricName: string; serviceName?: (string) | (null); };

export type O11yDiscoverMetricNamesRequest = { endTimeUnixNano: string; limit?: (number) | (null); namePrefix?: (string) | (null); serviceName?: (string) | (null); startTimeUnixNano: string; };

export type O11yDiscoverMetricNamesResponse = { names: Array<string>; tableId: string; truncation?: (O11yMetricDiscoveryTruncation) | (null); versionId: string; };

export type O11yEditableSinkLifecycle = "active" | "suspended" | (string & {});

export type O11yEnableMetricsRequest = { expectedRevision: O11ySinkRevision; };

export type O11yEnableTracesRequest = { expectedRevision: O11ySinkRevision; };

export type O11yFailedSetupStep = { failure?: (O11ySetupStepFailure) | (null); signal?: (O11ySignal) | (null); step: O11ySetupStep; };

export type O11yFloat64Bits = string;

export type O11yForwarderKey = { alg: string; crv: string; kid: string; kty: string; x: string; y: string; };

export type O11yForwarderRoute = { keys: Array<O11yForwarderKey>; project: string; signals: Array<O11ySignal>; sink: string; workload: string; };

export type O11yForwarderSettings = { routes: Array<O11yForwarderRoute>; };

export type O11yGetLogOtlpRequest = { commitId: string; rowId: string; versionId: string; };

export type O11yGetLogOtlpResponse = { record: JsonValue; resource?: (JsonValue) | (null); resourceSchemaUrl: string; scope?: (JsonValue) | (null); scopeSchemaUrl: string; };

export type O11yHealthResponse = { status: O11yHealthStatus; version: string; };

export type O11yHealthStatus = "alive" | (string & {});

export type O11yIngestProposal = { request: O11yIngestRequest; studioUrl?: (string) | (null); };

export type O11yIngestRequest = { id: string; status: O11yIngestRequestStatus; };

export type O11yIngestRequestStatus = "pending" | "completed" | "rejected" | (string & {});

export type O11yListProjectSinksRequest = { pageSize?: (number) | (null); pageToken?: (string) | (null); };

export type O11yListSinksRequest = { pageSize?: (number) | (null); pageToken?: (string) | (null); };

export type O11yLogAttributeFilter = { attribute: O11yLogAttributeRef; operator: O11yLogAttributeOperator; value: O11yLogAttributeLiteral; };

export type O11yLogAttributeGap = "absent" | "non_scalar" | (string & {});

export type O11yLogAttributeLiteral = ({ bool: boolean; type: "bool"; }) | ({ double: string; type: "double"; }) | ({ int: string; type: "int"; }) | ({ string: string; type: "string"; }) | { type: string; [key: string]: unknown };

export type O11yLogAttributeOperator = "eq" | "neq" | "lt" | "lte" | "gt" | "gte" | (string & {});

export type O11yLogAttributeRef = { key: string; source: O11yLogAttributeSource; };

export type O11yLogAttributeSource = "record" | "resource" | "scope" | (string & {});

export type O11yLogAttributeValue = ({ bool: boolean; type: "bool"; }) | ({ bytes: string; type: "bytes"; }) | ({ double: string; type: "double"; }) | ({ gap: O11yLogAttributeGap; type: "gap"; }) | ({ int: string; type: "int"; }) | ({ string: string; type: "string"; }) | { type: string; [key: string]: unknown };

export type O11yLogFacet = { complete: boolean; otherCount: string; values: Array<O11yLogFacetValue>; };

export type O11yLogFacetValue = { count: string; value?: (string) | (null); };

export type O11yLogOrder = "newest_first" | (string & {});

export type O11yLogResourceColumn = { attributeKey: string; columnName: string; };

export type O11yLogResourceColumnsResponse = { columns: Array<O11yLogResourceColumn>; sinkRevision: O11ySinkRevision; tableId: string; versionId: string; };

export type O11yLogResourceFacet = { columnName: string; facet: O11yLogFacet; };

export type O11yLogResourceFilter = { columnName: string; value: string; };

export type O11yLogRow = { attributeValues: Array<O11yLogAttributeValue>; bodyText?: (string) | (null); eventName: string; flags: number; ingestedAtUnixNano: string; observedTimeUnixNano: string; resourceValues: Record<string, (string) | (null)>; rowId: string; serviceName?: (string) | (null); severityNumber: number; severityText: string; sinkRevision: O11ySinkRevision; spanId: string; timeUnixNano: string; traceId: string; };

export type O11yLogSeverityCounts = { debug: string; error: string; fatal: string; info: string; trace: string; unspecified: string; warn: string; };

export type O11yLogTruncation = "rows" | "response_bytes" | (string & {});

export type O11yLogVolumeBucket = { counts: O11yLogSeverityCounts; startTimeUnixNano: string; };

export type O11yLogsBinding = { branch: string; path: string; projectId: string; };

export type O11yLookupTraceRequest = { limit?: (number) | (null); traceId: string; };

export type O11yMetricDefinitionResponse = { aggregationTemporality?: (string) | (null); aliases: Array<string>; engine: string; family: O11yMetricFamily; isMonotonic?: (boolean) | (null); mapping: string; metricName: string; protocolVersion: number; tableId: string; unit: string; versionId: string; };

export type O11yMetricDiscoveryTruncation = "names" | "response_bytes" | (string & {});

export type O11yMetricFamily = "gauge" | "sum" | "histogram" | "exponential_histogram" | "summary" | (string & {});

export type O11yMetricInstantSample = { labels: Array<O11yMetricLabel>; timeUnixMillis: string; value: string; };

export type O11yMetricLabel = { name: string; value: string; };

export type O11yMetricNameDescriptor = { aggregationTemporality?: (number) | (null); family: O11yMetricFamily; isMonotonic?: (boolean) | (null); metricName: string; unit: string; };

export type O11yMetricOrder = "stored" | (string & {});

export type O11yMetricPoint = { aggregationTemporality?: (number) | (null); count?: (string) | (null); description: string; family: O11yMetricFamily; flags: number; ingestedAtUnixNano: string; isMonotonic?: (boolean) | (null); maxBits?: (O11yFloat64Bits) | (null); metricName: string; minBits?: (O11yFloat64Bits) | (null); seriesKey: string; serviceName?: (string) | (null); startTimeUnixNano: string; sumBits?: (O11yFloat64Bits) | (null); timeUnixNano: string; unit: string; valueDoubleBits?: (O11yFloat64Bits) | (null); valueInt?: (string) | (null); };

export type O11yMetricRangeSample = { timeUnixMillis: string; valueBits: O11yFloat64Bits; };

export type O11yMetricRangeSeries = { labels: Array<O11yMetricLabel>; samples: Array<O11yMetricRangeSample>; };

export type O11yMetricSpaceAggregation = "avg" | "min" | "max" | "sum" | (string & {});

export type O11yMetricTag = { key: string; source: O11yMetricTagSource; value: string; };

export type O11yMetricTagFilter = { negate?: (boolean) | (null); tag: O11yMetricTagRef; values: Array<string>; };

export type O11yMetricTagRef = { key: string; source: O11yMetricTagSource; };

export type O11yMetricTagSource = "resource" | "point" | (string & {});

export type O11yMetricTagValues = { tag: O11yMetricTagRef; values: Array<string>; valuesTruncated: boolean; };

export type O11yMetricTimeAggregation = "avg" | "min" | "max" | "sum" | "count" | "rate" | "increase" | (string & {});

export type O11yMetricTimeseries = { group: Array<O11yMetricTag>; points: Array<O11yMetricTimeseriesPoint>; seriesCount: number; };

export type O11yMetricTimeseriesPoint = { bucket: number; value: number; };

export type O11yMetricTruncation = "points" | "response_bytes" | (string & {});

export type O11yMetricsDestination = { binding: O11yLogsBinding; tableId: string; };

export type O11yMisconfiguredResourceColumn = { columnName: string; fault: O11yResourceColumnFault; };

export type O11yPreviewAlertRuleRequest = { timeUnixMillis: string; };

export type O11yPreviewAlertRuleResponse = { result: O11yQueryMetricInstantResponse; ruleRevision: O11yAlertRuleRevision; };

export type O11yProducerTrust = { audience?: (string) | (null); conditions: Array<O11yProducerTrustCondition>; issuer: string; };

export type O11yProducerTrustCondition = { key: string; value: string; };

export type O11yProjectSink = { logResourceColumns: Array<O11yLogResourceColumn>; logsTableId: string; metricsTableId?: (string) | (null); misconfiguredResourceColumn?: (O11yMisconfiguredResourceColumn) | (null); name: string; projectId: string; tag: string; tracesTableId?: (string) | (null); };

export type O11yProjectSinkAddress = { projectId: string; tag: string; };

export type O11yProjectSinkPage = { nextPageToken?: (string) | (null); sinks: Array<O11yProjectSink>; };

export type O11yQueryMetricInstantRequest = { metricName: string; query: string; serviceName?: (string) | (null); timeUnixMillis: string; };

export type O11yQueryMetricInstantResponse = { engine: string; infos: Array<string>; mapping: string; protocolVersion: number; tableId: string; vector: Array<O11yMetricInstantSample>; versionId: string; warnings: Array<string>; };

export type O11yQueryMetricRangeRequest = { endTimeUnixMillis: string; metricName: string; query: string; serviceName?: (string) | (null); startTimeUnixMillis: string; stepMillis: string; };

export type O11yQueryMetricRangeResponse = { engine: string; infos: Array<string>; mapping: string; protocolVersion: number; series: Array<O11yMetricRangeSeries>; tableId: string; versionId: string; warnings: Array<string>; };

export type O11yQueryMetricTimeseriesRequest = { endTimeUnixNano: string; filters: Array<O11yMetricTagFilter>; groupBy: Array<O11yMetricTagRef>; intervalNanos?: (string) | (null); metricName: string; serviceName?: (string) | (null); spaceAggregation?: (O11yMetricSpaceAggregation) | (null); startTimeUnixNano: string; timeAggregation?: (O11yMetricTimeAggregation) | (null); };

export type O11yQueryMetricTimeseriesResponse = { bucketCount: number; definition?: (O11yMetricNameDescriptor) | (null); intervalNanos: string; matchedSeries: number; series: Array<O11yMetricTimeseries>; spaceAggregation?: (O11yMetricSpaceAggregation) | (null); startTimeUnixNano: string; tableId: string; timeAggregation?: (O11yMetricTimeAggregation) | (null); versionId: string; };

export type O11yResourceColumnFault = "not_nullable_string" | "empty_key" | "key_too_long" | "control_character" | "duplicate" | "too_many" | (string & {});

export type O11ySearchLogsRequest = { attributeColumns?: (Array<O11yLogAttributeRef>) | (null); attributeFilters?: (Array<O11yLogAttributeFilter>) | (null); bodyContains?: (string) | (null); endTimeUnixNano: string; limit?: (number) | (null); minimumSeverity?: (number) | (null); resourceFilters?: (Array<O11yLogResourceFilter>) | (null); serviceName?: (string) | (null); spanId?: (string) | (null); startTimeUnixNano: string; traceId?: (string) | (null); };

export type O11ySearchLogsResponse = { commitId: string; order: O11yLogOrder; resourceColumns: Array<O11yLogResourceColumn>; rows: Array<O11yLogRow>; sinkRevision: O11ySinkRevision; tableId: string; truncation?: (O11yLogTruncation) | (null); versionId: string; };

export type O11ySearchMetricPointsRequest = { endTimeUnixNano: string; limit?: (number) | (null); metricName?: (string) | (null); seriesKey?: (string) | (null); serviceName?: (string) | (null); startTimeUnixNano: string; };

export type O11ySearchMetricPointsResponse = { order: O11yMetricOrder; points: Array<O11yMetricPoint>; tableId: string; truncation?: (O11yMetricTruncation) | (null); versionId: string; };

export type O11ySearchMetricSeriesRequest = { endTimeUnixNano: string; filters: Array<O11yMetricTagFilter>; metricName: string; serviceName?: (string) | (null); startTimeUnixNano: string; };

export type O11ySearchMetricSeriesResponse = { definitions: Array<O11yMetricNameDescriptor>; matchedSeries: number; tableId: string; tags: Array<O11yMetricTagValues>; totalSeries: number; versionId: string; };

export type O11ySearchTracesRequest = { endTimeUnixNano: string; limit?: (number) | (null); serviceName?: (string) | (null); startTimeUnixNano: string; };

export type O11ySearchTracesResponse = { order: O11yTraceOrder; spans: Array<O11ySpanRow>; tableId: string; truncation?: (O11yTraceTruncation) | (null); versionId: string; };

export type O11ySetupStep = "project" | "table" | "table_ingest" | "producer" | (string & {});

export type O11ySetupStepFailure = "table_schema_conflict" | "table_layout_invalid" | "table_initialization_expired" | "table_initialization_failed" | "table_name_taken" | (string & {});

export type O11ySignal = "logs" | "metrics" | "traces" | (string & {});

export type O11ySink = { allowedProducerIds: Array<string>; id: O11ySinkId; lifecycle: O11ySinkLifecycle; logsBinding: O11yLogsBinding; logsTableId: string; metrics?: (O11yMetricsDestination) | (null); name: string; revision: O11ySinkRevision; traces?: (O11yTraceDestination) | (null); };

export type O11ySinkId = string;

export type O11ySinkIngest = { folds: Array<O11yTableFold>; latestRequest?: (O11yIngestRequest) | (null); };

export type O11ySinkLifecycle = "active" | "suspended" | "deleted" | "uninstalled" | (string & {});

export type O11ySinkPage = { nextPageToken?: (string) | (null); sinks: Array<O11ySink>; };

export type O11ySinkProducer = { name: string; projectId: string; tag: string; trust: O11yProducerTrust; workloadId: string; };

export type O11ySinkReference = { id: O11ySinkId; revision: O11ySinkRevision; };

export type O11ySinkRevision = string;

export type O11ySinkSetup = { outcome?: (O11ySinkSetupOutcome) | (null); requestId: string; studioUrl?: (string) | (null); };

export type O11ySinkSetupEnded = Record<string, never>;

export type O11ySinkSetupFailure = { steps: Array<O11yFailedSetupStep>; };

export type O11ySinkSetupOutcome = ({ completed: O11ySinkProducer; type: "completed"; }) | ({ failed: O11ySinkSetupFailure; type: "failed"; }) | ({ rejected: O11ySinkSetupEnded; type: "rejected"; }) | ({ type: "unrecognized"; unrecognized: O11ySinkSetupEnded; }) | { type: string; [key: string]: unknown };

export type O11ySinkSetupRequest = { note?: (string) | (null); sink?: (O11yProjectSinkAddress) | (null); suggestedTrust?: (O11yProducerTrust) | (null); };

export type O11ySpanRow = { endTimeUnixNano: string; flags: number; ingestedAtUnixNano: string; kind: number; name: string; parentSpanId: string; serviceName?: (string) | (null); spanId: string; startTimeUnixNano: string; statusCode?: (number) | (null); statusMessage?: (string) | (null); traceId: string; };

export type O11ySummarizeLogsRequest = { attributeFilters?: (Array<O11yLogAttributeFilter>) | (null); bodyContains?: (string) | (null); bucketCount?: (number) | (null); endTimeUnixNano: string; excludeOwnFacetFilter?: (boolean) | (null); minimumSeverity?: (number) | (null); resourceFilters?: (Array<O11yLogResourceFilter>) | (null); serviceName?: (string) | (null); spanId?: (string) | (null); startTimeUnixNano: string; traceId?: (string) | (null); };

export type O11ySummarizeLogsResponse = { bucketWidthNanos: string; buckets: Array<O11yLogVolumeBucket>; matchedRows: string; resourceFacets: Array<O11yLogResourceFacet>; services: O11yLogFacet; severities: O11yLogSeverityCounts; sinkRevision: O11ySinkRevision; tableId: string; versionId: string; };

export type O11yTableFold = { foldTriggerId: string; maintenanceTriggerId: string; recordedAt: string; tableId: string; };

export type O11yTraceDestination = { binding: O11yLogsBinding; tableId: string; };

export type O11yTraceOrder = "stored" | (string & {});

export type O11yTraceTruncation = "spans" | "response_bytes" | (string & {});

export type O11yUpdateAlertRuleRequest = { expectedRevision: O11yAlertRuleRevision; spec: O11yAlertRuleSpec; };

export type O11yUpdateProjectSinkRequest = { name: string; };

export type O11yUpdateSinkRequest = { allowedProducerIds: Array<string>; expectedRevision: O11ySinkRevision; lifecycle: O11yEditableSinkLifecycle; name: string; };
