// Generated from service contract IR and OpenAPI. Do not edit.
import { RawClient } from "./runtime.ts";
import type { CallOptions, ClientOptions } from "./runtime.ts";
import { decodeO11yError } from "./errors.ts";
import type * as Types from "./types.ts";

export class O11yClient extends RawClient {
  constructor(baseUrl: string | URL, options: ClientOptions = {}) {
    super(baseUrl, options, decodeO11yError);
  }

  /** GET /api/health. */
  getHealth(options: CallOptions = {}): Promise<Types.O11yHealthResponse> {
    return this.request<Types.O11yHealthResponse>("GET", `/api/health`, undefined, { ...options, authenticated: false });
  }
}
