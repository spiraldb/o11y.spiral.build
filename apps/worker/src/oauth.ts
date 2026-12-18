import * as oidc from "openid-client";
import { createRemoteJWKSet, importJWK, jwtVerify, type JWK } from "jose";

import { SCANDAL_AUDIENCE, type Settings } from "./config.ts";

/**
 * A token request that may have reached the issuer but has no answer to act on: the network, a
 * timeout or the issuer's own outage. The session it was for stays; the person tries again.
 */
export class Unavailable extends Error {}

/** The issuer refused the grant or the token, for good: the session it belonged to has ended. */
export class Rejected extends Error {}

/** Sorts a failed token request or verification into one of the two errors above. */
export function classify(error: unknown): Unavailable | Rejected {
  if (error instanceof Unavailable || error instanceof Rejected) return error;
  const status = statusOf(error);
  if (status !== undefined) {
    if (status >= 500 || status === 408 || status === 429) return new Unavailable("The issuer is unavailable.", { cause: error });
    if (error instanceof oidc.ResponseBodyError && ["temporarily_unavailable", "server_error"].includes(error.error))
      return new Unavailable("The issuer is unavailable.", { cause: error });
    return new Rejected("The issuer refused the request.", { cause: error });
  }
  // Errors with no response, such as a failed connection or an abort, leave the grant as it was.
  return new Unavailable("The issuer could not be reached.", { cause: error });
}

function statusOf(error: unknown): number | undefined {
  if (error instanceof oidc.ResponseBodyError) return error.status;
  if (error instanceof oidc.AuthorizationResponseError) return 400;
  if (error instanceof oidc.WWWAuthenticateChallengeError) return error.status;
  const cause = (error as { cause?: unknown } | undefined)?.cause;
  if (cause instanceof Response) return cause.status;
  // openid-client's checks of a response it did receive, such as a malformed token response.
  if (error instanceof oidc.ClientError) return 400;
  return undefined;
}

/** The RFC 8707 resources a session's tokens are for: the stack API and ScanDAL. */
export function resources(settings: Settings): URLSearchParams {
  return new URLSearchParams([
    ["resource", settings.api],
    ["resource", SCANDAL_AUDIENCE],
  ]);
}

const configurations = new Map<string, Promise<oidc.Configuration>>();
const keySets = new Map<string, ReturnType<typeof createRemoteJWKSet>>();

/** Forgets discovered issuers and key sets: for tests, which start each case afresh. */
export function resetOAuthCaches() {
  configurations.clear();
  keySets.clear();
}

function loopback(url: string) {
  return ["localhost", "127.0.0.1", "[::1]"].includes(new URL(url).hostname);
}

async function clientAuthentication(settings: Settings): Promise<oidc.ClientAuth> {
  if (!settings.clientKey) return oidc.None();
  const jwk = JSON.parse(settings.clientKey) as JWK;
  if (!jwk.kid || !jwk.alg) throw new Error("SPIRAL_CLIENT_KEY must name its kid and alg.");
  const key = await importJWK(jwk, jwk.alg);
  if (!(key instanceof CryptoKey)) throw new Error("SPIRAL_CLIENT_KEY must be an asymmetric private key.");
  return oidc.PrivateKeyJwt({ key, kid: jwk.kid });
}

/** The issuer's metadata and this app's client, discovered once per isolate. */
export function configuration(settings: Settings): Promise<oidc.Configuration> {
  const key = `${settings.issuer} ${settings.clientId} ${settings.clientKey ? "key" : "public"}`;
  let found = configurations.get(key);
  if (!found) {
    found = (async () => {
      const auth = await clientAuthentication(settings);
      return oidc.discovery(new URL(settings.issuer), settings.clientId, undefined, auth, {
        execute: loopback(settings.issuer) ? [oidc.allowInsecureRequests] : [],
      });
    })();
    found.catch(() => configurations.delete(key));
    configurations.set(key, found);
  }
  return found;
}

/** A client of the same issuer under another client ID with no authentication, such as an installation. */
export async function publicClient(settings: Settings, clientId: string): Promise<oidc.Configuration> {
  const app = await configuration(settings);
  const client = new oidc.Configuration(app.serverMetadata(), clientId, undefined, oidc.None());
  if (loopback(settings.issuer)) oidc.allowInsecureRequests(client);
  return client;
}

/** Who an access token is for, read from its verified claims. */
export interface Identity {
  userId: string;
  organizationId: string;
  /** When the token expires, in seconds since the epoch. */
  expiresAt: number;
}

/**
 * Verifies an access token the issuer just gave this app for a user: the issuer's signature, its
 * lifetime, the stack API among its audiences, this app as its client, and a user and Organization.
 */
export async function verifyAccess(
  settings: Settings,
  config: oidc.Configuration,
  token: string,
  expiresIn?: number,
): Promise<Identity> {
  const metadata = config.serverMetadata();
  if (!metadata.jwks_uri) throw new Rejected("The issuer publishes no keys.");
  let keys = keySets.get(metadata.jwks_uri);
  if (!keys) {
    keys = createRemoteJWKSet(new URL(metadata.jwks_uri));
    keySets.set(metadata.jwks_uri, keys);
  }
  let payload;
  try {
    ({ payload } = await jwtVerify(token, keys, { issuer: metadata.issuer, audience: settings.api }));
  } catch (error) {
    // A key set that cannot be fetched is the issuer's outage; any other failure is the token's.
    const code = (error as { code?: string }).code;
    if (error instanceof TypeError || code === "ERR_JWKS_TIMEOUT" || code === "ERR_JOSE_GENERIC") throw new Unavailable("The issuer's keys are unavailable.", { cause: error });
    throw new Rejected("The access token is not valid.", { cause: error });
  }
  const { sub, org_id: organizationId, client_id: clientId, exp } = payload as Record<string, unknown>;
  if (typeof sub !== "string" || !sub || typeof organizationId !== "string" || !organizationId || clientId !== settings.clientId || typeof exp !== "number")
    throw new Rejected("The access token is not a user's token for this app.");
  const now = Math.floor(Date.now() / 1000);
  const expiresAt = Math.min(exp, expiresIn === undefined ? exp : now + expiresIn);
  if (expiresAt <= now) throw new Rejected("The access token has expired.");
  return { userId: sub, organizationId, expiresAt };
}
