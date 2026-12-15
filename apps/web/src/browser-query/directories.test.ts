import { describe, expect, it, vi } from "vitest";
import type { O11yClient } from "@o11y/api";

import { PROJECT_SINK_REVISION, projectSinks } from "./directories.ts";

const sink = {
  projectId: "observability-12",
  logsTableId: "01900000-0000-7000-8000-0000000000a1",
  metricsTableId: "01900000-0000-7000-8000-0000000000a3",
  logResourceColumns: [{ columnName: "attr_region", attributeKey: "cloud.region" }],
};

describe("Project sinks", () => {
  it("read the Tables main names after their signal, with the Project's credential", async () => {
    const api = {
      getProjectSink: vi.fn(async () => sink),
      createProjectSinkQueryCredential: vi.fn(async () => ({ accessToken: "t" })),
    };
    const directory = projectSinks(api as unknown as O11yClient);
    expect(await directory.binding(sink.projectId, "metrics")).toEqual({
      projectId: sink.projectId,
      branch: "main",
      path: "metrics",
      tableId: sink.metricsTableId,
    });
    expect(await directory.logSink(sink.projectId)).toEqual({
      binding: { projectId: sink.projectId, branch: "main", path: "logs", tableId: sink.logsTableId },
      revision: PROJECT_SINK_REVISION,
      resourceColumns: sink.logResourceColumns,
    });
    await directory.credential(sink.projectId);
    expect(api.createProjectSinkQueryCredential).toHaveBeenCalledWith(sink.projectId);
    // A sink without a traces Table answers as missing, as an app sink without traces does.
    await expect(directory.binding(sink.projectId, "traces")).rejects.toMatchObject({ status: 404 });
  });
});
