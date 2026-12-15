// Browser queries fail with the same error classes the o11y service returned for them, so the
// UI handles both alike.
import {
  O11yDeadlineExceededError,
  O11yInvalidArgumentError,
  O11yNotFoundError,
  O11yQueryBudgetExceededError,
  O11yUnauthenticatedError,
  O11yUnavailableError,
  type ErrorEnvelope,
} from "@o11y/api";

function envelope(errorCode: string, errorName: string): ErrorEnvelope {
  return { errorCode, errorName, errorInstanceId: crypto.randomUUID() };
}

export const invalidArgument = () =>
  new O11yInvalidArgumentError(envelope("INVALID_ARGUMENT", "O11Y:InvalidArgument"), {});
export const notFound = () => new O11yNotFoundError(envelope("NOT_FOUND", "O11Y:NotFound"), {});
export const unavailable = () =>
  new O11yUnavailableError(envelope("UNAVAILABLE", "O11Y:Unavailable"), {});
export const unauthenticated = () =>
  new O11yUnauthenticatedError(envelope("UNAUTHENTICATED", "O11Y:Unauthenticated"), {});
export const deadlineExceeded = () =>
  new O11yDeadlineExceededError(envelope("TIMEOUT", "O11Y:DeadlineExceeded"), {});
export const queryBudgetExceeded = () =>
  new O11yQueryBudgetExceededError(
    envelope("FAILED_PRECONDITION", "O11Y:QueryBudgetExceeded"),
    {},
  );
