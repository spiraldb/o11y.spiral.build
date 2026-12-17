// @vitest-environment jsdom
// @vitest-environment-options {"url":"https://o11y.spiral.build/","referrer":"https://example.com/private"}
import { afterEach, expect, it, vi } from "vitest";

import { trackPageview } from "./analytics.ts";

afterEach(() => {
  vi.unstubAllEnvs();
  vi.unstubAllGlobals();
});

it("sends only fixed page paths, even on setup returns and repeated renders", async () => {
  vi.stubEnv("PROD", true);
  const events: Record<string, unknown>[] = [];
  vi.stubGlobal("fetch", async (_url: string, { body }: { body: string }) => {
    events.push(JSON.parse(body));
    return new Response(null, { status: 202 });
  });

  const sink = "/explore/00000000-0000-4000-8000-000000000001";
  await trackPageview(`${sink}/logs`);
  await trackPageview(`${sink}/logs`);
  await trackPageview("/ingest-setup");
  await trackPageview("/oauth/callback");
  await trackPageview(`${sink}/manage/private`);
  await trackPageview(`${sink}/manage/collector`);
  await trackPageview("/docs/");

  expect(events.filter((event) => event.n === "pageview")).toEqual(
    ["/explore/logs", "/explore/manage/collector", "/docs"].map((path) => ({
      n: "pageview",
      d: "o11y.spiral.build",
      u: location.origin + path,
      v: expect.any(Number),
    })),
  );
});

it("stays off in development and on other hosts", async () => {
  const fetch = vi.fn();
  vi.stubGlobal("fetch", fetch);
  vi.stubEnv("PROD", false);
  await trackPageview("/setup");
  vi.stubEnv("PROD", true);
  vi.stubGlobal("location", new URL("https://o11y.spiral.build.example.com/"));
  await trackPageview("/");
  expect(fetch).not.toHaveBeenCalled();
});
