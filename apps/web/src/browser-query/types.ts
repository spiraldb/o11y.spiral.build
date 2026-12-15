// Wire shapes of the browser queries: the shapes the o11y service answered with, so views
// read browser results exactly as they read service responses.
import type { Objects } from "@o11y/api";

export type GetLogOtlpRequest = Objects.O11yGetLogOtlpRequest;
export type GetLogOtlpResponse = Objects.O11yGetLogOtlpResponse;
export type LogAttributeFilter = Objects.O11yLogAttributeFilter;
export type LogAttributeRef = Objects.O11yLogAttributeRef;
export type LogAttributeValue = Objects.O11yLogAttributeValue;
export type LogFacet = Objects.O11yLogFacet;
export type LogFacetValue = Objects.O11yLogFacetValue;
export type LogOrder = Objects.O11yLogOrder;
export type LogResourceColumn = Objects.O11yLogResourceColumn;
export type LogResourceFacet = Objects.O11yLogResourceFacet;
export type LogResourceFilter = Objects.O11yLogResourceFilter;
export type LogRow = Objects.O11yLogRow;
export type LogSeverityCounts = Objects.O11yLogSeverityCounts;
export type LogTruncation = Objects.O11yLogTruncation;
export type LogVolumeBucket = Objects.O11yLogVolumeBucket;
export type QueryCredential = Objects.O11yQueryCredential;
export type SearchLogsRequest = Objects.O11ySearchLogsRequest;
export type SearchLogsResponse = Objects.O11ySearchLogsResponse;
export type SummarizeLogsRequest = Objects.O11ySummarizeLogsRequest;
export type SummarizeLogsResponse = Objects.O11ySummarizeLogsResponse;
