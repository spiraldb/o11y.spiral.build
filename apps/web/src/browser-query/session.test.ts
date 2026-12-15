import { describe, expect, it, vi } from "vitest";
import type { O11yClient } from "@o11y/api";

import { BrowserQueries, RENEW_BEFORE_MS } from "./session.ts";

function setup() {
  let clock = 1_000_000;
  let issued = 0;
  const pending: Array<() => void> = [];
  let hold = false;
  const createQueryCredential = vi.fn(async (sinkId: string) => {
    issued += 1;
    const token = `${sinkId}-${issued}`;
    if (hold) await new Promise<void>((resolve) => pending.push(resolve));
    return {
      accessToken: token,
      apiUrl: "https://api.example",
      scandalUrl: "https://scandal.example",
      expiresInSeconds: 600,
    };
  });
  const listeners = new Set<() => void>();
  const queries = new BrowserQueries(
    { createQueryCredential } as unknown as O11yClient,
    {
      subscribe(listener) {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    },
    () => clock,
  );
  return {
    queries,
    createQueryCredential,
    advance: (ms: number) => (clock += ms),
    sessionChanged: () => listeners.forEach((listener) => listener()),
    hold: (value: boolean) => (hold = value),
    release: () => pending.splice(0).forEach((resolve) => resolve()),
  };
}

/** The token the SDK client would send now. */
async function token(queries: BrowserQueries, sinkId: string) {
  const client = await queries.client(sinkId);
  return (client as unknown as { connectionOptions: { token: () => Promise<string> } })
    .connectionOptions.token();
}

describe("BrowserQueries credentials", () => {
  it("reuses a credential until shortly before it expires, then renews it", async () => {
    const { queries, createQueryCredential, advance } = setup();
    expect(await token(queries, "a")).toBe("a-1");
    advance(600_000 - RENEW_BEFORE_MS - 1);
    expect(await token(queries, "a")).toBe("a-1");
    advance(1);
    expect(await token(queries, "a")).toBe("a-2");
    expect(createQueryCredential).toHaveBeenCalledTimes(2);
  });

  it("requests one credential at a time per sink, and one per sink", async () => {
    const { queries, createQueryCredential, hold, release } = setup();
    hold(true);
    const first = Promise.all([queries.client("a"), queries.client("a"), queries.client("b")]);
    await Promise.resolve();
    release();
    const [one, two, other] = await first;
    expect(one).toBe(two);
    expect(other).not.toBe(one);
    expect(createQueryCredential).toHaveBeenCalledTimes(2);
  });

  it("does not keep a failed request", async () => {
    const { queries, createQueryCredential } = setup();
    createQueryCredential.mockRejectedValueOnce(new Error("unavailable"));
    await expect(queries.client("a")).rejects.toThrow("unavailable");
    expect(await token(queries, "a")).toBe("a-1");
    expect(createQueryCredential).toHaveBeenCalledTimes(2);
  });

  it("drops credentials and SDK clients when the session changes, even mid-request", async () => {
    const { queries, sessionChanged, hold, release } = setup();
    const before = await queries.client("a");
    sessionChanged();
    const after = await queries.client("a");
    // A new client: the old one holds the previous session's ScanDAL capability.
    expect(after).not.toBe(before);
    expect(await token(queries, "a")).toBe("a-2");

    hold(true);
    const racing = queries.client("a");
    await Promise.resolve();
    sessionChanged();
    release();
    const stale = await racing;
    hold(false);
    expect(await queries.client("a")).not.toBe(stale);
  });
});
