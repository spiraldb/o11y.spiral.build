import { context, propagation, SpanKind, SpanStatusCode, trace } from "@opentelemetry/api";

/** The operation owns replay decisions when a request is part of a larger retry loop. */
export type RetryOwner = "transport" | { operation: string };

/** Outbound request policy; credentials and endpoint restrictions remain with the caller. */
export type HttpPolicy = {
  retryOwner?: RetryOwner;
  /** IPC adapters delegate wire observation and retries to a named native host. */
  observeRequests?: boolean;
  timeoutMs?: number;
  maxRetries?: number;
  /** Signed object reads can observe locally without adding CORS request headers. */
  propagateTrace?: boolean;
};

type OwnedFetch = typeof fetch & { [policyKey]?: { send: typeof fetch; policy: HttpPolicy } };
const policyKey = Symbol.for("spiral.http.policy");
const requestPolicyKey = Symbol.for("spiral.http.request-policy");
type RequestPolicy = { retryOwner: RetryOwner };
type PolicyInit = RequestInit & { [requestPolicyKey]?: RequestPolicy };
const retryableStatus = new Set([408, 429, 500, 502, 503, 504]);
const tracer = trace.getTracer("spiral.http");

/** Install shared tracing and exactly one retry owner, including on a supplied transport. */
export function withHttpPolicy(send: typeof fetch, policy?: HttpPolicy): typeof fetch {
  const existing = (send as OwnedFetch)[policyKey];
  if (existing && policy === undefined) return send;
  send = existing?.send ?? send;
  policy ??= {};
  const { retryOwner = "transport", timeoutMs = 60_000, maxRetries = 10, propagateTrace = true, observeRequests = true } = policy;
  if (!Number.isFinite(timeoutMs) || timeoutMs <= 0 || !Number.isSafeInteger(maxRetries) || maxRetries < 0) {
    throw new TypeError("Invalid HTTP deadline or retry limit");
  }
  if (retryOwner !== "transport" && !retryOwner.operation.trim()) throw new TypeError("Name the HTTP retry owner");
  if (!observeRequests && retryOwner === "transport") throw new TypeError("Name the native HTTP policy owner");
  const wrapped: typeof fetch = async (input, init: PolicyInit = {}) => {
    if (!observeRequests) return send(input, init);
    const inherited = init[requestPolicyKey];
    if (inherited) {
      if (retryOwner !== "transport") inherited.retryOwner = retryOwner;
      return send(input, init);
    }
    const requestPolicy: RequestPolicy = { retryOwner };
    const method = (init.method ?? (input instanceof Request ? input.method : "GET")).toUpperCase();
    const source = input instanceof Request ? input.url : String(input);
    const url = new URL(source, globalThis.location?.href);
    const parentSignal = init.signal ?? (input instanceof Request ? input.signal : undefined);
    const signal = AbortSignal.any([...(parentSignal ? [parentSignal] : []), AbortSignal.timeout(timeoutMs)]);
    const deadline = Date.now() + timeoutMs;
    const replayable = !(init.body instanceof ReadableStream) && !(input instanceof Request && input.body !== null);
    const allowRetries = retryOwner === "transport" && replayable && ["GET", "HEAD", "PUT"].includes(method);
    for (let attempt = 0; ; attempt++) {
      signal.throwIfAborted();
      let response: Response | undefined;
      try {
        response = await tracer.startActiveSpan("http.request", {
          kind: SpanKind.CLIENT,
          attributes: {
            "http.request.method": method,
            "server.address": url.hostname,
            "url.scheme": url.protocol.slice(0, -1),
            "url.path": url.pathname,
            "http.request.resend_count": attempt,
          },
        }, async (span) => {
          const headers = new Headers(init.headers ?? (input instanceof Request ? input.headers : undefined));
          if (propagateTrace) propagation.inject(context.active(), headers, { set: (carrier, key, value) => carrier.set(key, value) });
          try {
            const result = await abortable(send(input, { ...init, headers, signal, [requestPolicyKey]: requestPolicy } as PolicyInit), signal);
            span.setAttribute("http.response.status_code", result.status);
            if (result.status >= 400) {
              span.setAttribute("error.type", String(result.status));
              span.setStatus({ code: SpanStatusCode.ERROR });
            }
            return result;
          } catch (error) {
            span.setAttribute("error.type", signal.aborted ? "cancelled" : "transport");
            span.setStatus({ code: SpanStatusCode.ERROR });
            throw error;
          } finally { span.end(); }
        });
        if (!allowRetries || requestPolicy.retryOwner !== "transport" || !retryableStatus.has(response.status) || attempt >= maxRetries) return response;
      } catch (error) {
        signal.throwIfAborted();
        if (!allowRetries || requestPolicy.retryOwner !== "transport" || attempt >= maxRetries || !(error instanceof TypeError)) throw error;
      }
      const retryAfter = response?.headers.get("retry-after");
      const requestedDelay = retryAfter === null || retryAfter === undefined ? undefined
        : /^\d+$/.test(retryAfter) ? Number(retryAfter) * 1000 : Math.max(0, Date.parse(retryAfter) - Date.now());
      const backoff = Math.min(300_000, 100 * 2 ** attempt);
      const delay = requestedDelay !== undefined && Number.isFinite(requestedDelay) ? requestedDelay : Math.random() * backoff;
      if (Date.now() + delay >= deadline && response) return response;
      await response?.body?.cancel().catch(() => {});
      console.debug("Retrying HTTP request", { method, host: url.hostname, path: url.pathname, attempt: attempt + 1, delayMs: delay });
      await retryDelay(delay, signal);
    }
  };
  Object.defineProperty(wrapped, policyKey, { value: { send, policy } });
  return wrapped;
}

function abortable<T>(request: Promise<T>, signal: AbortSignal): Promise<T> {
  return new Promise((resolve, reject) => {
    const abort = () => reject(signal.reason);
    signal.addEventListener("abort", abort, { once: true });
    request.then(resolve, reject).finally(() => signal.removeEventListener("abort", abort));
    if (signal.aborted) abort();
  });
}

function retryDelay(milliseconds: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    const abort = () => { clearTimeout(timer); reject(signal.reason); };
    const timer = setTimeout(() => { signal.removeEventListener("abort", abort); resolve(); }, milliseconds);
    signal.addEventListener("abort", abort, { once: true });
    if (signal.aborted) { signal.removeEventListener("abort", abort); abort(); }
  });
}

/** Default request transport; resolve the host's fetch implementation at call time. */
export const httpFetch: typeof fetch = withHttpPolicy((input, init) => globalThis.fetch(input, init));
