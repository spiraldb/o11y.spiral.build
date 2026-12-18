import * as oidc from "openid-client";

import { DEMO_SCOPES, SCANDAL_AUDIENCE, type Settings } from "./config.ts";
import { Unavailable, classify, configuration, publicClient } from "./oauth.ts";

const JWT_BEARER = "urn:ietf:params:oauth:grant-type:jwt-bearer";
const TOKEN_EXCHANGE = "urn:ietf:params:oauth:grant-type:token-exchange";
const ACCESS_TOKEN = "urn:ietf:params:oauth:token-type:access_token";

interface Cached {
  token: string;
  expiresAt: number;
}

/** Narrowed demo tokens by the Projects they name, and the installation token they come from. */
const narrowed = new Map<string, Promise<Cached>>();
const installations = new Map<string, Promise<Cached>>();

export function resetDemoCaches() {
  narrowed.clear();
  installations.clear();
}

/** Whether the visitor's reads can reach this Project: only a listed demo Project. */
export function isDemoProject(settings: Settings, projectId: string): boolean {
  return settings.demo?.projects.some((project) => project.id === projectId) ?? false;
}

/**
 * A token for a visitor's reads of `projectIds`: the app's installation in Spiral's Organization,
 * exchanged (ADR 087) for one restricted to those Projects and to read scopes. Every Project must
 * be on the configured demo list, checked here, where the restriction is built, so a faulty
 * check elsewhere can never name another Project, even one the installation can read.
 */
export async function demoToken(settings: Settings, projectIds: readonly string[]): Promise<string> {
  const demo = settings.demo;
  const wanted = [...new Set(projectIds)].sort();
  if (!demo || !settings.clientKey || !wanted.length || !wanted.every((id) => isDemoProject(settings, id)))
    throw new NotDemo();
  const key = wanted.join(" ");
  const token = await cached(narrowed, key, async () => {
    const installation = await cached(installations, demo.installationId, () => installationToken(settings, demo.installationId));
    const client = await publicClient(settings, demo.installationId);
    const restrictions = wanted.map((resourceId) => ({ resource_id: resourceId, scopes: DEMO_SCOPES }));
    const issued = await oidc.genericGrantRequest(client, TOKEN_EXCHANGE, audiences(settings, {
      subject_token: installation.token,
      subject_token_type: ACCESS_TOKEN,
      requested_token_type: ACCESS_TOKEN,
      authorization_details: JSON.stringify([{ type: "spiral:access", restrictions }]),
    }));
    return lifetime(issued, installation.expiresAt);
  });
  return token.token;
}

/** A request outside the demo Projects, which the visitor sees as a missing resource. */
export class NotDemo extends Error {}

/**
 * The installation's own token: the app authenticates with `private_key_jwt` for an app token, and
 * presents it as the installation's JWT-bearer assertion, as the Rust SDK's trusted issuer does.
 */
async function installationToken(settings: Settings, installationId: string): Promise<Cached> {
  const app = await oidc.clientCredentialsGrant(await configuration(settings), new URLSearchParams([["resource", settings.api]]));
  const client = await publicClient(settings, installationId);
  const issued = await oidc.genericGrantRequest(client, JWT_BEARER, audiences(settings, { assertion: app.access_token }));
  return lifetime(issued);
}

function audiences(settings: Settings, parameters: Record<string, string>): URLSearchParams {
  const form = new URLSearchParams(parameters);
  form.append("resource", settings.api);
  form.append("resource", SCANDAL_AUDIENCE);
  return form;
}

function lifetime(issued: oidc.TokenEndpointResponse, notAfter = Infinity): Cached {
  const now = Math.floor(Date.now() / 1000);
  return { token: issued.access_token, expiresAt: Math.min(now + (issued.expires_in ?? 300), notAfter) };
}

/** A token from `cache` with at least a minute left, or a fresh one from `issue`. */
async function cached(cache: Map<string, Promise<Cached>>, key: string, issue: () => Promise<Cached>): Promise<Cached> {
  const now = Math.floor(Date.now() / 1000);
  const found = cache.get(key);
  if (found) {
    const value = await found.catch(() => undefined);
    if (value && value.expiresAt - now > 60) return value;
  }
  const fresh = issue().catch((error: unknown) => {
    cache.delete(key);
    const sorted = classify(error);
    // A refused exchange is the deployment's fault, not the visitor's: report it as unavailable.
    throw sorted instanceof Unavailable ? sorted : new Unavailable("Demo access is not available.", { cause: error });
  });
  cache.set(key, fresh);
  return fresh;
}
