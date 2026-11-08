import { describe, expect, it, vi } from "vitest";

import { HttpError, O11yClient } from "./generated/index.ts";

describe("generated application client", () => {
  it("calls the liveness route without forwarding a configured bearer token", async () => {
    const fetch = vi.fn<typeof globalThis.fetch>(async () =>
      new Response(JSON.stringify({ status: "alive", version: "0.1.0-dev" }), {
        headers: { "content-type": "application/json" },
      }),
    );
    const client = new O11yClient("https://o11y.example.test", {
      fetch,
      token: "test-token-for-authenticated-endpoints-only",
    });
    const response = await client.getHealth();
    expect(response.status).toBe("alive");
    expect(fetch).toHaveBeenCalledOnce();
    const [url, options] = fetch.mock.calls[0];
    expect(String(url)).toBe("https://o11y.example.test/api/health");
    expect(new Headers(options?.headers).has("authorization")).toBe(false);
    expect(options?.redirect).toBe("error");
  });

  it("surfaces a missing deployment route instead of inventing successful data", async () => {
    const client = new O11yClient("https://o11y.example.test", {
      fetch: async () => new Response("missing", { status: 404 }),
    });
    await expect(client.getHealth()).rejects.toBeInstanceOf(HttpError);
  });
});
