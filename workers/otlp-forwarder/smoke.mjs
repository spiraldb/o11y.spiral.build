// Run the built Rust Worker in workerd. No Cloudflare account, network egress or real keys.
import { generateKeyPairSync, sign } from "node:crypto";
import assert from "node:assert/strict";
import { gzipSync } from "node:zlib";
import { Miniflare, Response, convertV4MiniflareOptions } from "miniflare";

const pair = () => generateKeyPairSync("ec", { namedCurve: "P-256" });
const a = pair(), b = pair(), c = pair();
const publicJwk = (p, kid = "current") => ({
  ...p.publicKey.export({ format: "jwk" }), kid, alg: "ES256",
});
const now = Math.floor(Date.now() / 1000);
const encode = (value) => Buffer.from(JSON.stringify(value)).toString("base64url");
const jwt = (p = a, claims = {}, header = {}) => {
  const signed = encode({ alg: "ES256", typ: "otlp-ingest+jwt", kid: "current", ...header }) + "." +
    encode({ iss: "work_A", aud: "urn:example:otlp",
      project: "proj_A", sink: "abcd", signals: ["logs", "metrics", "traces"],
      iat: now - 5, exp: now + 3600, ...claims });
  return signed + "." + sign("sha256", Buffer.from(signed), {
    key: p.privateKey, dsaEncoding: "ieee-p1363",
  }).toString("base64url");
};
const key = jwt();
const other = jwt(b, { iss: "work_B", project: "proj_B" });
const unbound = jwt(c, { iss: "work_C", sink: "0001" });
const routes = [
  { keys: [publicJwk(a)], project: "proj_A", sink: "abcd", workload: "work_A", signals: ["logs", "metrics", "traces"] },
  { keys: [publicJwk(b)], project: "proj_B", sink: "abcd", workload: "work_B", signals: ["logs"] },
  { keys: [publicJwk(c)], project: "proj_A", sink: "0001", workload: "work_C", signals: ["logs"] },
];
let lookups = 0;
let settingsAvailable = true;
const protobuf = "application/x-protobuf";
const headers = { "x-ingest-key": key, "content-type": protobuf };
const payload = Buffer.from([10, 0]);
const calls = [];
let status = 200;
const statusQueue = [];
let media = protobuf;
const oidcTag = (auth) => (auth?.startsWith("Bearer ") ? auth.split(".").at(-1) : null);

const gateway = {
  compatibilityDate: "2026-12-01",
  modules: [
    {
      type: "ESModule",
      path: "entry.js",
      contents: `
        import Gateway from "./build/index.js";
        const clock = Date.now;
        const minted = {};
        const b64 = (v) => btoa(JSON.stringify(v)).replace(/=+$/, "").replace(/\\+/g, "-").replace(/\\//g, "_");
        export default {
          fetch(request, env, ctx) {
            Date.now = () => clock() + Number(request.headers.get("test-time-offset") || 0);
            const oidc = (id) => ({
              async getToken() {
                if (request.headers.has("fail-token")) throw Error("private details");
                const seq = (minted[id] = (minted[id] || 0) + 1);
                const exp = Math.floor(Date.now() / 1000) + 300;
                return b64({ alg: "RS256" }) + "." + b64({ id, seq, exp }) + ".sig-" + id + "-" + seq;
              }
            });
            return new Gateway(ctx, {
              ...env,
              O11Y_SETTINGS_OIDC: oidc("config"),
              SPIRAL_OIDC_work_A: oidc("A"),
              SPIRAL_OIDC_work_B: oidc("B"),
            }).fetch(request);
          }
        };
      `,
    },
    { type: "ESModule", path: "build/index.js" },
    { type: "CompiledWasm", path: "build/index_bg.wasm" },
  ],
  bindings: { INGEST_AUDIENCE: "urn:example:otlp" },
  ratelimits: { INGEST_LIMIT: { namespace_id: "10421", simple: { limit: 50, period: 60 } } },
  outboundService: async (request) => {
    if (request.url === "https://o11y.spiral.build/api/otlp-forwarder/settings") {
      lookups++;
      assert.equal(request.method, "GET");
      assert.match(oidcTag(request.headers.get("authorization")) ?? "", /^sig-config-\d+$/);
      assert(!request.headers.has("x-ingest-key"));
      if (!settingsAvailable) return new Response(null, { status: 503 });
      return Response.json({ routes });
    }
    calls.push({ url: request.url, headers: request.headers, body: Buffer.from(await request.arrayBuffer()) });
    return new Response(payload, {
      status: statusQueue.length ? statusQueue.shift() : status,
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
    ...[jwt(b), jwt(a, { aud: "https://auth.spiraldb.com" }), jwt(a, { exp: now }),
        jwt(a, { iat: now + 300 }), jwt(a, { exp: now + 31 * 86400 }),
        jwt(a, { project: "proj_B" }), jwt(a, { sink: "0001" }),
        jwt(a, { iss: "work_B", project: "proj_B" }), jwt(a, {}, { kid: "missing" }),
        jwt(a, {}, { alg: "HS256" }), jwt(a, {}, { typ: "JWT" }),
        jwt(a, {}, { jku: "https://attacker.invalid/" }),
    ].map(value => [401, "/v1/logs", { "x-ingest-key": value }]),
    [403, "/v1/traces", { "x-ingest-key": jwt(a, { signals: ["logs"] }) }],
    [403, "/v1/traces", { "x-ingest-key": other }],
    [503, "/v1/logs", { "x-ingest-key": unbound }],
    [415, "/v1/logs", { "content-type": "application/json" }],
    [400, "/v1/logs", { "content-encoding": "gzip" }],
    [400, "/v1/logs", { "content-encoding": "gzip" }, Buffer.alloc(0)],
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
    assert.equal(call.url, "https://o11y.spiral.build/projects/proj_A/sinks/abcd/workloads/work_A/v1/" + signal);
    assert.deepEqual(call.body, payload);
    assert.equal(oidcTag(call.headers.get("authorization")), "sig-A-1");
    assert.equal(call.headers.get("content-type"), protobuf);
    for (const name of ["x-ingest-key", "cookie", "content-encoding"]) assert(!call.headers.has(name));
  }
  // The caller cannot use headers to cross Projects or select another Workload.
  const second = await post("/v1/logs", {
    "x-ingest-key": other, "x-o11y-project": "proj_A", "x-o11y-workload": "work_A",
  });
  assert.equal(second.status, 200);
  await second.arrayBuffer();
  const routed = calls.at(-1);
  assert.equal(routed.url, "https://o11y.spiral.build/projects/proj_B/sinks/abcd/workloads/work_B/v1/logs");
  assert.equal(oidcTag(routed.headers.get("authorization")), "sig-B-1");
  assert(!routed.headers.has("x-o11y-workload"));
  assert(!routed.headers.has("x-o11y-project"));

  // A cached OIDC assertion that intake rejects with 401 is evicted and retried once with a fresh token.
  statusQueue.push(401, 200);
  const recovered = await post("/v1/logs");
  assert.equal(recovered.status, 200);
  await recovered.arrayBuffer();
  assert.equal(oidcTag(calls.at(-2).headers.get("authorization")), "sig-A-1");
  assert.equal(oidcTag(calls.at(-1).headers.get("authorization")), "sig-A-2");

  // Persistent 401 retries once for the cached token, then stops and does not cache the rejected token.
  for (status of [401, 422, 429, 503, 307]) {
    const response = await post("/v1/logs");
    assert.equal(response.status, status === 307 ? 502 : status);
    if (status === 429) assert.equal(response.headers.get("retry-after"), "3");
    await response.arrayBuffer();
  }
  assert.equal(oidcTag(calls.at(-1).headers.get("authorization")), "sig-A-4");
  status = 200;
  media = "text/html";
  const bogus = await post("/v1/logs");
  assert.equal(bogus.status, 502);
  assert.equal(bogus.headers.get("retry-after"), null);
  await bogus.arrayBuffer();
  media = protobuf;
  const empty = await post("/v1/logs", {}, Buffer.alloc(0));
  assert.equal(empty.status, 200);
  await empty.arrayBuffer();
  assert.equal(calls.at(-1).body.length, 0);
  assert.equal(oidcTag(calls.at(-1).headers.get("authorization")), "sig-A-4");
  // Approaching exp refreshes the cached OIDC assertion without refreshing settings.
  const refreshed = await post("/v1/logs", { "test-time-offset": "241000" });
  assert.equal(refreshed.status, 200);
  await refreshed.arrayBuffer();
  assert.equal(oidcTag(calls.at(-1).headers.get("authorization")), "sig-A-5");
  assert.equal(lookups, 1, "one cached settings fetch, even with unknown key IDs");
  const beforeExpiry = calls.length;
  settingsAvailable = false;
  assert.equal((await post("/v1/logs", { "test-time-offset": "301000" })).status, 503);
  assert.equal((await post("/v1/logs", { "test-time-offset": "302000" })).status, 503);
  assert.equal(lookups, 2, "back off during an outage");
  assert.equal(calls.length, beforeExpiry, "expired settings cannot authorize forwarding");
  settingsAvailable = true;
  const removed = routes.shift();
  assert.equal((await post("/v1/logs", { "test-time-offset": "307000" })).status, 401);
  assert.equal(lookups, 3, "a removed key stops authorizing exports on refresh");
  routes.unshift(removed);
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
  const independent = await limited.dispatchFetch("https://example.org/v1/logs", {
    method: "POST", headers: { ...headers, "x-ingest-key": other }, body: payload,
  });
  assert.equal(independent.status, 200);
  await independent.arrayBuffer();
  assert.equal(calls.length, before + 2);
} finally {
  await limited.dispose();
}
// New isolates must reject removed keys and invalid configuration.
for (const [replacement, expected] of [[[], 401], [[routes[0], routes[0]], 503]]) {
  routes.splice(0, routes.length, ...replacement);
  const cold = new Miniflare(convertV4MiniflareOptions(gateway));
  try {
    const response = await cold.dispatchFetch("https://example.org/v1/logs", { method: "POST", headers, body: payload });
    assert.equal(response.status, expected);
    await response.arrayBuffer();
  } finally {
    await cold.dispose();
  }
}
console.log("OTLP forwarder smoke test passed");
