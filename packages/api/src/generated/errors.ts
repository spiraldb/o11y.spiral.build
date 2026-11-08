// Generated from service contract IR. Do not edit.
import type { ErrorEnvelope } from "./runtime.ts";
import { ServiceError, decodeErrorParameters, decodeErrorInstanceId } from "./runtime.ts";

/** Base class for O11y HTTP service errors. */
export class O11yServiceError extends ServiceError {}

export class O11yUnavailableError extends O11yServiceError {
  readonly kind = "known" as const;
  readonly errorName = "O11Y:Unavailable" as const;
  readonly errorCode = "UNAVAILABLE" as const;
  readonly retryable = false as const;
  declare readonly status: 503;
  readonly parameters: Record<string, never>;
  constructor(envelope: ErrorEnvelope, parameters: Record<string, never>) {
    super(503, envelope);
    this.parameters = parameters;
    this.name = "O11yUnavailableError";
  }
}

export class O11yUnknownError extends O11yServiceError {
  readonly kind = "unknown" as const;
  readonly retryable = false as const;
  get errorName(): string { return this.envelope.errorName; }
  get errorCode(): string { return this.envelope.errorCode; }
  get parameters(): Record<string, string> { return this.envelope.parameters ?? {}; }
  constructor(status: number, envelope: ErrorEnvelope) {
    super(status, envelope);
    this.name = "O11yUnknownError";
  }
}

export type O11yKnownError = O11yUnavailableError;
export type O11yError = O11yKnownError | O11yUnknownError;

/** Decode a O11y error, retaining the original envelope on unknown variants. */
export function decodeO11yError(status: number, envelope: ErrorEnvelope): O11yError {
  const parameters = envelope.parameters ?? {};
  switch (envelope.errorName) {
    case "O11Y:Unavailable":
      if (status === 503 && envelope.errorCode === "UNAVAILABLE" && decodeErrorInstanceId(envelope.errorInstanceId) !== undefined) {
        const decoded = decodeErrorParameters(parameters, {  });
        if (decoded !== undefined) return new O11yUnavailableError(envelope, decoded as Record<string, never>);
      }
      break;
  }
  return new O11yUnknownError(status, envelope);
}

/** Narrow a O11y error received through a generic transport. */
export function classifyO11yError(error: ServiceError): O11yError {
  return error instanceof O11yUnknownError || error instanceof O11yUnavailableError ? error : decodeO11yError(error.status, error.envelope);
}
