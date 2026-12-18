import { describe, expect, it } from "vitest";

import { relayedClient } from "./session.ts";

const origin = "https://o11y.example";
const tableId = "0190f5a0-0000-7000-8000-000000000001";
const versionId = "0190f5a0-0000-7000-8000-000000000002";

/** A fetch that records each request and answers the Catalog read, refusing everything else. */
function recording() {
  const requests: Array<{ method: string; url: string; headers: Headers; body: string }> = [];
  const fetch: typeof globalThis.fetch = async (input, init) => {
    const request = new Request(input, init);
    requests.push({
      method: request.method,
      url: request.url,
      headers: request.headers,
      body: await request.text(),
    });
    if (request.url.includes("/branches/by-name"))
      return Response.json({ branchId: "branch", headCommitId: "commit" });
    return Response.json(
      { error: { kind: "notFound", message: "missing" } },
      { status: 404 },
    );
  };
  return { fetch, requests };
}

describe("relayedClient", () => {
  it("sends Catalog reads and ScanDAL requests to the Worker's /spiral routes without a token", async () => {
    const { fetch, requests } = recording();
    const client = relayedClient(origin, fetch);
    const head = await client.project("proj").branch("main");
    expect(head).toEqual({ projectId: "proj", branchId: "branch", commitId: "commit" });
    await expect(client.tableById({ resourceId: tableId, versionId }).schema()).rejects.toThrow();

    expect(requests.map(({ method, url }) => `${method} ${url}`)).toEqual([
      `GET ${origin}/spiral/api/catalog/projects/proj/branches/by-name?name=main`,
      `POST ${origin}/spiral/scandal/tables/describe`,
    ]);
    for (const { headers } of requests) expect(headers.has("authorization")).toBe(false);
    // ScanDAL resolves the Table's storage as the session's user: the browser sends no binding.
    expect(JSON.parse(requests[1]!.body)).toEqual({
      table: { resourceId: tableId, versionId },
    });
  });
});
