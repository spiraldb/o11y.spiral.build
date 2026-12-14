// Generated from service contract IR. Do not edit.
import type { ErrorEnvelope } from "./runtime.ts";
import { ServiceError, decodeErrorParameters, decodeErrorInstanceId } from "./runtime.ts";

/** Base class for O11y HTTP service errors. */
export class O11yServiceError extends ServiceError {}

export class O11yConflictError extends O11yServiceError {
  readonly kind = "known" as const;
  readonly errorName = "O11Y:Conflict" as const;
  readonly errorCode = "CONFLICT" as const;
  readonly retryable = false as const;
  declare readonly status: 409;
  readonly parameters: Record<string, never>;
  constructor(envelope: ErrorEnvelope, parameters: Record<string, never>) {
    super(409, envelope);
    this.parameters = parameters;
    this.name = "O11yConflictError";
  }
}

export class O11yDeadlineExceededError extends O11yServiceError {
  readonly kind = "known" as const;
  readonly errorName = "O11Y:DeadlineExceeded" as const;
  readonly errorCode = "TIMEOUT" as const;
  readonly retryable = false as const;
  declare readonly status: 504;
  readonly parameters: Record<string, never>;
  constructor(envelope: ErrorEnvelope, parameters: Record<string, never>) {
    super(504, envelope);
    this.parameters = parameters;
    this.name = "O11yDeadlineExceededError";
  }
}

export class O11yIngestSetupRefusedError extends O11yServiceError {
  readonly kind = "known" as const;
  readonly errorName = "O11Y:IngestSetupRefused" as const;
  readonly errorCode = "FAILED_PRECONDITION" as const;
  readonly retryable = false as const;
  declare readonly status: 412;
  readonly parameters: Record<string, never>;
  constructor(envelope: ErrorEnvelope, parameters: Record<string, never>) {
    super(412, envelope);
    this.parameters = parameters;
    this.name = "O11yIngestSetupRefusedError";
  }
}

export class O11yInvalidArgumentError extends O11yServiceError {
  readonly kind = "known" as const;
  readonly errorName = "O11Y:InvalidArgument" as const;
  readonly errorCode = "INVALID_ARGUMENT" as const;
  readonly retryable = false as const;
  declare readonly status: 400;
  readonly parameters: Record<string, never>;
  constructor(envelope: ErrorEnvelope, parameters: Record<string, never>) {
    super(400, envelope);
    this.parameters = parameters;
    this.name = "O11yInvalidArgumentError";
  }
}

export class O11yNotFoundError extends O11yServiceError {
  readonly kind = "known" as const;
  readonly errorName = "O11Y:NotFound" as const;
  readonly errorCode = "NOT_FOUND" as const;
  readonly retryable = false as const;
  declare readonly status: 404;
  readonly parameters: Record<string, never>;
  constructor(envelope: ErrorEnvelope, parameters: Record<string, never>) {
    super(404, envelope);
    this.parameters = parameters;
    this.name = "O11yNotFoundError";
  }
}

export class O11yQueryBudgetExceededError extends O11yServiceError {
  readonly kind = "known" as const;
  readonly errorName = "O11Y:QueryBudgetExceeded" as const;
  readonly errorCode = "FAILED_PRECONDITION" as const;
  readonly retryable = false as const;
  declare readonly status: 412;
  readonly parameters: Record<string, never>;
  constructor(envelope: ErrorEnvelope, parameters: Record<string, never>) {
    super(412, envelope);
    this.parameters = parameters;
    this.name = "O11yQueryBudgetExceededError";
  }
}

export class O11yUnauthenticatedError extends O11yServiceError {
  readonly kind = "known" as const;
  readonly errorName = "O11Y:Unauthenticated" as const;
  readonly errorCode = "UNAUTHENTICATED" as const;
  readonly retryable = false as const;
  declare readonly status: 401;
  readonly parameters: Record<string, never>;
  constructor(envelope: ErrorEnvelope, parameters: Record<string, never>) {
    super(401, envelope);
    this.parameters = parameters;
    this.name = "O11yUnauthenticatedError";
  }
}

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

export class O11yUnsupportedQueryError extends O11yServiceError {
  readonly kind = "known" as const;
  readonly errorName = "O11Y:UnsupportedQuery" as const;
  readonly errorCode = "FAILED_PRECONDITION" as const;
  readonly retryable = false as const;
  declare readonly status: 412;
  readonly parameters: Record<string, never>;
  constructor(envelope: ErrorEnvelope, parameters: Record<string, never>) {
    super(412, envelope);
    this.parameters = parameters;
    this.name = "O11yUnsupportedQueryError";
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

export type O11yKnownError = O11yConflictError | O11yDeadlineExceededError | O11yIngestSetupRefusedError | O11yInvalidArgumentError | O11yNotFoundError | O11yQueryBudgetExceededError | O11yUnauthenticatedError | O11yUnavailableError | O11yUnsupportedQueryError;
export type O11yError = O11yKnownError | O11yUnknownError;

/** Decode a O11y error, retaining the original envelope on unknown variants. */
export function decodeO11yError(status: number, envelope: ErrorEnvelope): O11yError {
  const parameters = envelope.parameters ?? {};
  switch (envelope.errorName) {
    case "O11Y:Conflict":
      if (status === 409 && envelope.errorCode === "CONFLICT" && decodeErrorInstanceId(envelope.errorInstanceId) !== undefined) {
        const decoded = decodeErrorParameters(parameters, {  });
        if (decoded !== undefined) return new O11yConflictError(envelope, decoded as Record<string, never>);
      }
      break;
    case "O11Y:DeadlineExceeded":
      if (status === 504 && envelope.errorCode === "TIMEOUT" && decodeErrorInstanceId(envelope.errorInstanceId) !== undefined) {
        const decoded = decodeErrorParameters(parameters, {  });
        if (decoded !== undefined) return new O11yDeadlineExceededError(envelope, decoded as Record<string, never>);
      }
      break;
    case "O11Y:IngestSetupRefused":
      if (status === 412 && envelope.errorCode === "FAILED_PRECONDITION" && decodeErrorInstanceId(envelope.errorInstanceId) !== undefined) {
        const decoded = decodeErrorParameters(parameters, {  });
        if (decoded !== undefined) return new O11yIngestSetupRefusedError(envelope, decoded as Record<string, never>);
      }
      break;
    case "O11Y:InvalidArgument":
      if (status === 400 && envelope.errorCode === "INVALID_ARGUMENT" && decodeErrorInstanceId(envelope.errorInstanceId) !== undefined) {
        const decoded = decodeErrorParameters(parameters, {  });
        if (decoded !== undefined) return new O11yInvalidArgumentError(envelope, decoded as Record<string, never>);
      }
      break;
    case "O11Y:NotFound":
      if (status === 404 && envelope.errorCode === "NOT_FOUND" && decodeErrorInstanceId(envelope.errorInstanceId) !== undefined) {
        const decoded = decodeErrorParameters(parameters, {  });
        if (decoded !== undefined) return new O11yNotFoundError(envelope, decoded as Record<string, never>);
      }
      break;
    case "O11Y:QueryBudgetExceeded":
      if (status === 412 && envelope.errorCode === "FAILED_PRECONDITION" && decodeErrorInstanceId(envelope.errorInstanceId) !== undefined) {
        const decoded = decodeErrorParameters(parameters, {  });
        if (decoded !== undefined) return new O11yQueryBudgetExceededError(envelope, decoded as Record<string, never>);
      }
      break;
    case "O11Y:Unauthenticated":
      if (status === 401 && envelope.errorCode === "UNAUTHENTICATED" && decodeErrorInstanceId(envelope.errorInstanceId) !== undefined) {
        const decoded = decodeErrorParameters(parameters, {  });
        if (decoded !== undefined) return new O11yUnauthenticatedError(envelope, decoded as Record<string, never>);
      }
      break;
    case "O11Y:Unavailable":
      if (status === 503 && envelope.errorCode === "UNAVAILABLE" && decodeErrorInstanceId(envelope.errorInstanceId) !== undefined) {
        const decoded = decodeErrorParameters(parameters, {  });
        if (decoded !== undefined) return new O11yUnavailableError(envelope, decoded as Record<string, never>);
      }
      break;
    case "O11Y:UnsupportedQuery":
      if (status === 412 && envelope.errorCode === "FAILED_PRECONDITION" && decodeErrorInstanceId(envelope.errorInstanceId) !== undefined) {
        const decoded = decodeErrorParameters(parameters, {  });
        if (decoded !== undefined) return new O11yUnsupportedQueryError(envelope, decoded as Record<string, never>);
      }
      break;
  }
  return new O11yUnknownError(status, envelope);
}

/** Narrow a O11y error received through a generic transport. */
export function classifyO11yError(error: ServiceError): O11yError {
  return error instanceof O11yUnknownError || error instanceof O11yConflictError || error instanceof O11yDeadlineExceededError || error instanceof O11yIngestSetupRefusedError || error instanceof O11yInvalidArgumentError || error instanceof O11yNotFoundError || error instanceof O11yQueryBudgetExceededError || error instanceof O11yUnauthenticatedError || error instanceof O11yUnavailableError || error instanceof O11yUnsupportedQueryError ? error : decodeO11yError(error.status, error.envelope);
}
