import { withHttpPolicy } from "./http-policy.ts";
/** An opaque JSON value. Precision-sensitive integers must use decimal strings. */
export type JsonValue = null | boolean | number | string | JsonValue[] | { [key: string]: JsonValue };

/** A service error envelope, including unknown future fields and error names. */
export interface ErrorEnvelope {
  errorCode: string;
  errorName: string;
  errorInstanceId: string;
  parameters?: Record<string, string>;
  [key: string]: unknown;
}

/** A service response carrying a structured error. */
export class ServiceError extends Error {
  readonly status: number;
  readonly envelope: ErrorEnvelope;

  constructor(status: number, envelope: ErrorEnvelope) {
    super(envelope.errorName);
    this.name = "ServiceError";
    this.status = status;
    this.envelope = envelope;
  }
}

/** A non-success response without a valid service error envelope. */
export class HttpError extends Error {
  readonly status: number;
  readonly body: string;

  constructor(status: number, body: string) {
    super(`Spiral request failed with HTTP ${status}`);
    this.name = "HttpError";
    this.status = status;
    this.body = body;
  }
}

/** A request failed before an HTTP response was received. */
export class TransportError extends Error {
  constructor(cause: unknown) {
    super("Spiral request transport failed", { cause });
    this.name = "TransportError";
  }
}

/** A response did not match its declared format or size bound. */
export class DecodeError extends Error {
  constructor(cause: unknown) {
    super("Spiral response did not match its declared format", { cause });
    this.name = "DecodeError";
  }
}

/** Decode an opaque continuation token without retaining or reporting it. */
export function continuationToken(value: unknown, sent: unknown): string | undefined {
  if (value === undefined || value === null) return undefined;
  if (typeof value !== "string" || value.length === 0 || value === sent) {
    throw new DecodeError(new TypeError("invalid or nonadvancing pagination token"));
  }
  return value;
}

export type TokenProvider = () => string | undefined | Promise<string | undefined>;

export interface ClientOptions {
  fetch?: typeof fetch;
  token?: string | TokenProvider;
  headers?: HeadersInit;
  cache?: RequestCache;
  /** Redirects fail by default; opt in only for a deliberate transport policy. */
  redirect?: RequestRedirect;
  maxResponseBytes?: number;
}

export type HttpMethod = "GET" | "POST" | "PUT" | "PATCH" | "DELETE";

export interface CallOptions {
  /** Generated methods set this according to the endpoint authentication contract. */
  authenticated?: boolean;
  signal?: AbortSignal;
  headers?: HeadersInit;
}

export type ServiceErrorFactory = (status: number, envelope: ErrorEnvelope) => ServiceError;
export type ErrorParameterSpec = "string" | "boolean" | "int32" | "uint32" | "int64" | "uint64" | "int64-string" | "uint64-string" | "float64" | "json";

export type QueryValue = string | number | boolean | null | undefined;
export type Query = Record<string, QueryValue | readonly QueryValue[]>;

/** Percent-encode one route variable without allowing dot-segment traversal. */
export function encodePathSegment(value: string): string {
  if (value === "." || value === "..") {
    throw new TypeError("dot segments are not valid route variables");
  }
  return encodeURIComponent(value).replace(/[!'()*]/g, (character) =>
    `%${character.charCodeAt(0).toString(16).toUpperCase()}`,
  );
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isStringMap(value: unknown): value is Record<string, string> {
  return isRecord(value) && Object.values(value).every((entry) => typeof entry === "string");
}

/** Decode a namespaced error while tolerating future envelope fields. */
export function decodeErrorEnvelope(value: unknown): ErrorEnvelope | undefined {
  if (!isRecord(value)) return undefined;
  if (
    typeof value.errorCode !== "string" ||
    typeof value.errorName !== "string" ||
    typeof value.errorInstanceId !== "string" ||
    (value.parameters !== undefined && !isStringMap(value.parameters))
  ) {
    return undefined;
  }
  const envelope: ErrorEnvelope = {
    ...value,
    errorCode: value.errorCode,
    errorName: value.errorName,
    errorInstanceId: value.errorInstanceId,
  };
  if (value.parameters !== undefined) envelope.parameters = value.parameters;
  return envelope;
}

function parseIntegerParameter(value: string, signed: boolean): bigint | undefined {
  if (value.length > 20) return undefined;
  if (!(signed ? /^-?[0-9]+$/ : /^[0-9]+$/).test(value)) {
    return undefined;
  }
  const integer = BigInt(value);
  const minimum = signed ? -(1n << 63n) : 0n;
  const maximum = signed ? (1n << 63n) - 1n : (1n << 64n) - 1n;
  return integer >= minimum && integer <= maximum ? integer : undefined;
}

/** Decode a known error's parameters using the generated wire descriptors. */
export function decodeErrorParameters(
  parameters: Record<string, string> | undefined,
  specification: Record<string, ErrorParameterSpec>,
): Record<string, unknown> | undefined {
  const decoded: Record<string, unknown> = {};
  for (const [name, wireType] of Object.entries(specification)) {
    const raw = parameters?.[name];
    if (raw === undefined) return undefined;
    if (wireType === "string") {
      decoded[name] = raw;
    } else if (wireType === "int64" || wireType === "uint64" || wireType === "int64-string" || wireType === "uint64-string") {
      const integer = parseIntegerParameter(raw, wireType === "int64" || wireType === "int64-string");
      if (integer === undefined) return undefined;
      decoded[name] = wireType.endsWith("-string") ? integer.toString() : integer;
    } else {
      let value: unknown;
      try {
        if (wireType === "boolean" && raw !== "true" && raw !== "false") return undefined;
        if ((wireType === "int32" || wireType === "uint32") && !(wireType === "uint32" ? /^[0-9]+$/ : /^-?[0-9]+$/).test(raw)) return undefined;
        value = JSON.parse(raw);
        if (wireType === "boolean" && typeof value !== "boolean") return undefined;
        if (wireType === "float64" && (typeof value !== "number" || !Number.isFinite(value))) return undefined;
        if (wireType === "int32" || wireType === "uint32") {
          const minimum = wireType === "int32" ? -2147483648 : 0;
          const maximum = wireType === "int32" ? 2147483647 : 4294967295;
          if (typeof value !== "number" || !Number.isInteger(value) || value < minimum || value > maximum) return undefined;
        }
      } catch {
        return undefined;
      }
      decoded[name] = value;
    }
  }
  return decoded;
}

function uuidText(value: string): boolean {
  return /^[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}$/.test(value);
}

/** Decode the UUID representation of a known service error instance. */
export function decodeErrorInstanceId(value: unknown): string | undefined {
  return typeof value === "string" && uuidText(value) ? value : undefined;
}

async function readResponseText(response: Response, maximum: number): Promise<string> {
  const declaredLength = response.headers.get("content-length");
  if (declaredLength !== null && Number(declaredLength) > maximum) {
    await response.body?.cancel();
    throw new RangeError("Spiral response exceeds the configured size limit");
  }
  if (!response.body) return response.text();
  const reader = response.body.getReader();
  const decoder = new TextDecoder("utf-8", { fatal: true });
  let size = 0;
  const chunks: string[] = [];
  let complete = false;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) {
        complete = true;
        return chunks.join("") + decoder.decode();
      }
      size += value.byteLength;
      if (size > maximum) throw new RangeError("Spiral response exceeds the configured size limit");
      chunks.push(decoder.decode(value, { stream: true }));
    }
  } finally {
    try {
      if (!complete) await reader.cancel();
    } finally {
      reader.releaseLock();
    }
  }
}

/** Binary upload accepted by generated streaming service methods. */
export type StreamUpload = Uint8Array | ReadableStream<Uint8Array>;

/** Add an operation's JSON request to `headers` as base64url without padding, as the contract binds it. */
export function withHeaderRequest(headers: HeadersInit | undefined, name: string, request: unknown): Headers {
  const merged = new Headers(headers);
  let binary = "";
  for (const byte of new TextEncoder().encode(JSON.stringify(request))) binary += String.fromCharCode(byte);
  merged.set(name, btoa(binary).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, ""));
  return merged;
}

/** A one-shot response whose body is consumed with HTTP backpressure.
 *
 * Cancel an unfinished stream or break its async iterator to release its source.
 * Stream errors propagate to consumers; partial data must never be retried as a
 * complete response. Arrow consumers must validate complete IPC framing.
 */
export class HttpStream implements AsyncIterable<Uint8Array> {
  readonly status: number;
  readonly headers: Headers;
  readonly body: ReadableStream<Uint8Array>;

  constructor(response: Response) {
    if (!response.body) throw new DecodeError("streaming response has no body");
    this.status = response.status;
    this.headers = response.headers;
    this.body = response.body;
  }

  /** Cancel this stream before acquiring a reader. */
  cancel(reason?: unknown): Promise<void> {
    return this.body.cancel(reason);
  }

  /** Iterate chunks; early exit cancels the unfinished response. */
  async *[Symbol.asyncIterator](): AsyncIterator<Uint8Array> {
    const reader = this.body.getReader();
    let complete = false;
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) { complete = true; return; }
        yield value;
      }
    } finally {
      try {
        if (!complete) await reader.cancel();
      } finally {
        reader.releaseLock();
      }
    }
  }
}

/** Shared fetch transport for generated service methods. */
export class RawClient {
  private readonly baseUrl: URL;
  private readonly fetchImpl: typeof fetch;
  private readonly token: string | TokenProvider | undefined;
  private readonly headers: Headers;
  private readonly cache: RequestCache | undefined;
  private readonly redirect: RequestRedirect;
  private readonly maxResponseBytes: number;
  private readonly serviceErrorFactory: ServiceErrorFactory;

  constructor(
    baseUrl: string | URL,
    options: ClientOptions = {},
    serviceErrorFactory: ServiceErrorFactory = (status, envelope) => new ServiceError(status, envelope),
  ) {
    const url = new URL(baseUrl);
    if (url.search || url.hash) throw new TypeError("baseUrl must not contain a query or fragment");
    url.pathname = `${url.pathname.replace(/\/*$/, "")}/`;
    this.baseUrl = url;
    const fetchImpl = options.fetch ?? fetch;
    this.fetchImpl = withHttpPolicy(fetchImpl);
    this.token = options.token;
    this.headers = new Headers(options.headers);
    this.serviceErrorFactory = serviceErrorFactory;
    this.cache = options.cache;
    this.redirect = options.redirect ?? "error";
    this.maxResponseBytes = options.maxResponseBytes ?? 32 * 1024 * 1024;
    if (!Number.isSafeInteger(this.maxResponseBytes) || this.maxResponseBytes <= 0) {
      throw new TypeError("maxResponseBytes must be a positive safe integer");
    }
  }

  private async send(
    method: HttpMethod,
    path: string,
    request: unknown,
    options: CallOptions,
    requestMediaType: string = "application/json",
    accept: string = "application/json",
  ): Promise<Response> {
    if (!path.startsWith("/")) throw new TypeError("service path must start with /");
    const url = new URL(path.slice(1), this.baseUrl);
    if (url.origin !== this.baseUrl.origin || !url.pathname.startsWith(this.baseUrl.pathname)) {
      throw new TypeError("service path escaped the configured base URL");
    }

    if (method === "GET" && request !== undefined) {
      if (!isRecord(request)) throw new TypeError("GET query must be an object");
      for (const [key, value] of Object.entries(request)) {
        const values = Array.isArray(value) ? value : [value];
        for (const item of values) {
          if (item === undefined || item === null) continue;
          if (typeof item !== "string" && typeof item !== "number" && typeof item !== "boolean") {
            throw new TypeError(`GET query field ${key} must be scalar`);
          }
          url.searchParams.append(key, String(item));
        }
      }
    }

    const headers = new Headers(this.headers);
    new Headers(options.headers).forEach((value, key) => headers.set(key, value));
    const token = options.authenticated === false ? undefined : typeof this.token === "function" ? await this.token() : this.token;
    if (options.authenticated === false) headers.delete("authorization");
    if (token !== undefined) headers.set("authorization", `Bearer ${token}`);
    headers.set("accept", accept);
    const init: RequestInit & { duplex?: "half" } = { method, headers };
    if (options.signal !== undefined) init.signal = options.signal;
    if (this.cache !== undefined) init.cache = this.cache;
    init.redirect = this.redirect;
    if (method !== "GET" && request !== undefined) {
      headers.set("content-type", requestMediaType);
      if (requestMediaType === "application/json") {
        init.body = JSON.stringify(request);
      } else {
        init.body = request as BodyInit;
        if (request instanceof ReadableStream) init.duplex = "half";
      }
    }

    let response: Response;
    try {
      response = await this.fetchImpl(url, init);
    } catch (error) {
      throw new TransportError(error);
    }
    return response;
  }

  private async decode<T>(response: Response): Promise<T> {
    let body: string;
    try {
      body = await readResponseText(response, response.ok ? this.maxResponseBytes : Math.min(this.maxResponseBytes, 64 * 1024));
    } catch (error) {
      throw new DecodeError(error);
    }
    let decoded: unknown;
    try {
      decoded = JSON.parse(body);
    } catch (error) {
      if (response.ok) throw new DecodeError(error);
      throw new HttpError(response.status, body);
    }
    if (!response.ok) {
      const envelope = decodeErrorEnvelope(decoded);
      if (envelope !== undefined) throw this.serviceErrorFactory(response.status, envelope);
      throw new HttpError(response.status, body);
    }
    return decoded as T;
  }

  /** Send one JSON request using the route and DTO selected by the generated client. */
  async request<T>(method: HttpMethod, path: string, request?: unknown, options: CallOptions = {}): Promise<T> {
    return this.decode<T>(await this.send(method, path, request, options));
  }

  /** Upload an owned binary body and decode its JSON response. */
  async requestBody<T>(method: Exclude<HttpMethod, "GET">, path: string, body: StreamUpload, mediaType: string, options: CallOptions = {}): Promise<T> {
    return this.decode<T>(await this.send(method, path, body, options, mediaType));
  }

  /** Return response headers and an unbuffered binary body. */
  async requestStream(
    method: HttpMethod, path: string, request: unknown, responseMediaType: string,
    options: CallOptions = {}, requestMediaType: string = "application/json",
  ): Promise<HttpStream> {
    const response = await this.send(method, path, request, options, requestMediaType, responseMediaType);
    if (!response.ok) return this.decode<never>(response);
    const contentType = response.headers.get("content-type")?.split(";")[0]?.trim().toLowerCase();
    if (contentType !== responseMediaType.toLowerCase()) {
      await response.body?.cancel();
      throw new DecodeError("streaming response has unexpected content type");
    }
    return new HttpStream(response);
  }

}
