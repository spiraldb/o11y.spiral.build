import { expect, it } from "vitest";

import { sinkPath, workspaceRoute } from "./routes.ts";

const id = "00000000-0000-4000-8000-000000000001";

it("gives each Settings sub-page its own address, with General at the plain path", () => {
  expect(sinkPath(id, "Manage")).toBe(`/explore/${id}/manage`);
  expect(sinkPath(id, "Manage", "general")).toBe(`/explore/${id}/manage`);
  expect(sinkPath(id, "Manage", "collector")).toBe(`/explore/${id}/manage/collector`);
  // A section only applies to Settings.
  expect(sinkPath(id, "Logs", "collector")).toBe(`/explore/${id}/logs`);

  expect(workspaceRoute(`/explore/${id}/manage`)).toEqual({
    kind: "sink",
    sinkId: id,
    view: "Manage",
  });
  for (const section of ["collector", "columns", "alerts"] as const)
    expect(workspaceRoute(`/explore/${id}/manage/${section}`)).toEqual({
      kind: "sink",
      sinkId: id,
      view: "Manage",
      section,
    });
});

it("treats unknown or misplaced Settings sections as unknown pages", () => {
  for (const path of [
    `/explore/${id}/manage/general`,
    `/explore/${id}/manage/Collector`,
    `/explore/${id}/manage/billing`,
    `/explore/${id}/logs/collector`,
    `/explore/not-a-sink/manage/collector`,
  ])
    expect(workspaceRoute(path)).toEqual({ kind: "unknown" });
});
