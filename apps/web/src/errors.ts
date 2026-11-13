import { AuthError } from "@spiraldb/sdk";

function httpStatus(error: unknown) {
  return error && typeof error === "object" && "status" in error ? error.status : undefined;
}

export function isAccessDenied(error: unknown): boolean {
  const status = httpStatus(error);
  return status === 401 || status === 403 || status === 404;
}

export function errorMessage(error: unknown): string {
  const status = httpStatus(error);
  if (status === 401)
    return "Your session is no longer authorized. Sign in again.";
  if (status === 404 || status === 403)
    return "This resource is unavailable or you do not have access.";
  if (status === 409)
    return "The configuration changed. Refresh it and try again.";
  if (status === 429) return "Too many requests. Wait a moment and try again.";
  if (typeof status === "number" && status >= 500)
    return "The service is unavailable. Try again shortly.";
  if (status === 400)
    return "The request was not accepted. Check the fields and try again.";
  return "The request could not complete. Check your connection and try again.";
}

export function authMessage(error: unknown): string {
  if (!(error instanceof AuthError))
    return "Sign-in could not complete. Start again with Spiral.";
  switch (error.code) {
    case "state_mismatch":
      return "This sign-in response expired or did not match this tab. Start again with Spiral.";
    case "issuer_mismatch":
      return "The sign-in response came from an unexpected authorization server. Start again from this Application.";
    case "network":
      return "Spiral sign-in could not be reached. Check your connection and try again.";
    case "storage_unavailable":
      return "Allow session storage in this browser to finish sign-in.";
    case "refresh_failed":
    case "invalid_grant":
      return "Your session could not be renewed. Sign in again with Spiral.";
    case "authorization_failed":
      return "Spiral did not authorize sign-in. Check Application and Organization approval, then try again.";
    default:
      return "Sign-in could not complete. Start again with Spiral.";
  }
}
