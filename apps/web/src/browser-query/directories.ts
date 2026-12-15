// The two kinds of sink the browser reads. The app's own sinks are records in o11y's database;
// sinks on the hosted collector are Projects whose main branch names their signal Tables.
import type { O11yClient } from "@o11y/api";

import { notFound } from "./errors.ts";
import { sinkBinding, type LogSink, type SignalName, type SinkDirectory } from "./session.ts";
import type * as Wire from "./types.ts";

/** The branch the hosted collector writes; its signal Tables are named after the signal. */
const PROJECT_SINK_BRANCH = "main";
/**
 * A Project sink has no app revision: its configuration is its Tables' schemas, and its rows
 * carry no sink revision. Reads report this one.
 */
export const PROJECT_SINK_REVISION = "0";

/** Sinks addressed by their ID in o11y's database. */
export function appSinks(api: O11yClient): SinkDirectory {
  return {
    credential: (sinkId) => api.createQueryCredential(sinkId),
    binding: async (sinkId, signal, abort) =>
      sinkBinding(await api.getSink(sinkId, { signal: abort }), signal),
    async logSink(sinkId, abort): Promise<LogSink> {
      const [sink, columns] = await Promise.all([
        api.getSink(sinkId, { signal: abort }),
        api.listLogResourceColumns(sinkId, { signal: abort }),
      ]);
      return {
        binding: sinkBinding(sink, "logs"),
        revision: columns.sinkRevision,
        resourceColumns: columns.columns.map(({ columnName, attributeKey }) => ({
          columnName,
          attributeKey,
        })),
      };
    },
    queryMetricTimeseries: (sinkId, request, options) =>
      api.queryMetricTimeseries(sinkId, request, options),
  };
}

/** Sinks on the hosted collector, addressed by their Project ID, which their rows carry. */
export function projectSinks(api: O11yClient): SinkDirectory {
  const read = (projectId: string, abort?: AbortSignal) =>
    api.getProjectSink(projectId, { signal: abort });
  return {
    credential: (projectId) => api.createProjectSinkQueryCredential(projectId),
    binding: async (projectId, signal, abort) =>
      projectSinkBinding(await read(projectId, abort), signal),
    async logSink(projectId, abort): Promise<LogSink> {
      const sink = await read(projectId, abort);
      return {
        binding: projectSinkBinding(sink, "logs"),
        revision: PROJECT_SINK_REVISION,
        resourceColumns: sink.logResourceColumns,
      };
    },
    queryMetricTimeseries: (projectId, request, options) =>
      api.queryProjectSinkMetricTimeseries(projectId, request, options),
  };
}

export function projectSinkBinding(sink: Wire.ProjectSink, signal: SignalName) {
  const tableId =
    signal === "logs"
      ? sink.logsTableId
      : signal === "traces"
        ? sink.tracesTableId
        : sink.metricsTableId;
  if (!tableId) throw notFound();
  return { projectId: sink.projectId, branch: PROJECT_SINK_BRANCH, path: signal, tableId };
}
