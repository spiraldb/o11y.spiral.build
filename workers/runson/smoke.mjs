// Run the built Rust Worker in workerd. No Cloudflare account, network egress or real keys.
import assert from "node:assert/strict";
import { gzipSync } from "node:zlib";
import { Miniflare, Response, convertV4MiniflareOptions } from "miniflare";

const key = "ab".repeat(32);
const protobuf = "application/x-protobuf";
const headers = { "x-ingest-key": key, "content-type": protobuf };
const payload = Buffer.from([10, 0]);
const calls = [];
let status = 200;
let media = protobuf;

const gateway = {
  compatibilityDate: "2026-12-01",
  modules: [
    {
      type: "ESModule",
      path: "entry.js",
      contents: `
        import Gateway from "./build/index.js";
        export default {
          fetch(request, env, ctx) {
            const oidc = {
              async getToken() {
                if (request.headers.has("fail-token")) throw Error("private details");
                return "test-oidc";
              }
            };
            return new Gateway(ctx, { ...env, SPIRAL_OIDC: oidc }).fetch(request);
          }
        };
      `,
    },
    { type: "ESModule", path: "build/index.js" },
    { type: "CompiledWasm", path: "build/index_bg.wasm" },
  ],
  bindings: { INGEST_KEY: key, PROJECT_ID: "proj_A", SINK_TAG: "abcd", WORKLOAD_ID: "work_B" },
  ratelimits: { INGEST_LIMIT: { namespace_id: "10421", simple: { limit: 50, period: 60 } } },
  outboundService: async (request) => {
    calls.push({ url: request.url, headers: request.headers, body: Buffer.from(await request.arrayBuffer()) });
    return new Response(payload, {
      status,
      headers: {
        "content-type": media, "retry-after": "3", "set-cookie": "private",
        location: "https://redirect.invalid/",
      },
    });
  },
};
const mf = new Miniflare(convertV4MiniflareOptions(gateway));
const post = (path, extra = {}, body = payload) =>
  mf.dispatchFetch("https://example.org" + path, { method: "POST", headers: { ...headers, ...extra }, body });

try {
  for (const [expected, path, extra, body] of [
    [404, "/v1/logs?project=other"], [404, "/other"],
    [401, "/v1/logs", { "x-ingest-key": "wrong" }],
    [415, "/v1/logs", { "content-type": "application/json" }],
    [400, "/v1/logs", { "content-encoding": "gzip" }],
    [413, "/v1/logs", {}, Buffer.alloc(1048577)],
    [413, "/v1/logs", { "content-encoding": "gzip" }, gzipSync(Buffer.alloc(1048577))],
    [503, "/v1/logs", { "fail-token": "1" }],
  ]) {
    const response = await post(path, extra, body);
    const message = await response.text();
    assert.equal(response.status, expected, message);
    assert(!message.includes("private details"));
  }
  const get = await mf.dispatchFetch("https://example.org/v1/logs");
  assert.equal(get.status, 405);
  assert.equal(get.headers.get("allow"), "POST");
  assert.equal(calls.length, 0);

  for (const signal of ["logs", "metrics", "traces"]) {
    const response = await post("/v1/" + signal, {
      authorization: "Bearer untrusted", cookie: "untrusted", "content-encoding": "gzip",
    }, gzipSync(payload));
    assert.equal(response.status, 200);
    assert.deepEqual(Buffer.from(await response.arrayBuffer()), payload);
    assert.equal(response.headers.get("set-cookie"), null);
    const call = calls.at(-1);
    assert.equal(call.url, "https://o11y.spiral.build/projects/proj_A/sinks/abcd/workloads/work_B/v1/" + signal);
    assert.deepEqual(call.body, payload);
    assert.equal(call.headers.get("authorization"), "Bearer test-oidc");
    assert.equal(call.headers.get("content-type"), protobuf);
    for (const name of ["x-ingest-key", "cookie", "content-encoding"]) assert(!call.headers.has(name));
  }
  for (status of [422, 429, 503, 307]) {
    const response = await post("/v1/logs");
    assert.equal(response.status, status === 307 ? 502 : status);
    if (status === 429) assert.equal(response.headers.get("retry-after"), "3");
    await response.arrayBuffer();
  }
  assert.equal(calls.length, 7);
  status = 200;
  media = "text/html";
  assert.equal((await post("/v1/logs")).status, 502);
} finally {
  await mf.dispose();
}

// The limiter must reject locally, without sending another request to the sink.
media = protobuf;
gateway.ratelimits.INGEST_LIMIT.simple.limit = 1;
const limited = new Miniflare(convertV4MiniflareOptions(gateway));
try {
  const before = calls.length;
  const send = () => limited.dispatchFetch("https://example.org/v1/logs", { method: "POST", headers, body: payload });
  const first = await send();
  assert.equal(first.status, 200);
  await first.arrayBuffer();
  const busy = await send();
  assert.equal(busy.status, 429);
  assert.equal(busy.headers.get("retry-after"), "10");
  assert.equal(calls.length, before + 1);
} finally {
  await limited.dispose();
}
console.log("RunsOn Worker smoke test passed");
