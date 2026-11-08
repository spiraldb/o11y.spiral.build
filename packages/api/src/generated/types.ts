// Generated from service contract IR and OpenAPI. Do not edit.

export type ErrorEnvelope = { errorCode: string; errorInstanceId: string; errorName: string; parameters?: Record<string, string>; };

export type O11y = null;

export type O11yHealthResponse = { status: O11yHealthStatus; version: string; };

export type O11yHealthStatus = "alive" | (string & {});

export type O11ySignal = "logs" | "metrics" | "traces" | (string & {});

export type O11ySinkId = string;

export type O11ySinkReference = { id: O11ySinkId; revision: O11ySinkRevision; };

export type O11ySinkRevision = string;
