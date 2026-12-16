import { describe, expect, it, vi } from "vitest";
import type { O11yClient } from "@o11y/api";

import { PROJECT_SINK_REVISION, projectSinkKey, projectSinks } from "./directories.ts";

const sink = {
  projectId: "observability-12",
  tag: "k3x9",
  name: "brisk-heron",
  logsTableId: "01900000-0000-7000-8000-0000000000a1",
  metricsTableId: "01900000-0000-7000-8000-0000000000a3",
  logResourceColumns: [{ columnName: "attr_region", attributeKey: "cloud.region" }],
};

describe("Project sinks", () => {
  it("read the Tables main names after their signal and tag, with the sink's credential", async () => {
    const api = {
      getProjectSink: vi.fn(async () => sink),
      createProjectSinkQueryCredential: vi.fn(async () => ({ accessToken: "t" })),
    };
    const directory = projectSinks(api as unknown as O11yClient);
    const key = projectSinkKey(sink);
    // The rows carry the Project ID, which scans filter on.
    expect(directory.rowSinkId(key)).toBe(sink.projectId);
    expect(await directory.binding(key, "metrics")).toEqual({
      projectId: sink.projectId,
      branch: "main",
      path: "o11y_metrics_k3x9",
      tableId: sink.metricsTableId,
    });
    expect(api.getProjectSink).toHaveBeenCalledWith(sink.projectId, sink.tag, {
      signal: undefined,
    });
    expect(await directory.logSink(key)).toEqual({
      binding: {
        projectId: sink.projectId,
        branch: "main",
        path: "o11y_logs_k3x9",
        tableId: sink.logsTableId,
      },
      revision: PROJECT_SINK_REVISION,
      resourceColumns: sink.logResourceColumns,
    });
    await directory.credential(key);
    expect(api.createProjectSinkQueryCredential).toHaveBeenCalledWith(sink.projectId, sink.tag);
    // A sink without a traces Table answers as missing, as an app sink without traces does.
    await expect(directory.binding(key, "traces")).rejects.toMatchObject({ status: 404 });
  });
});
