// The two kinds of sink the browser reads. The app's own sinks are records in o11y's database;
// Project sinks are sets of signal Tables on a Project's main branch, named after their tag.
import type { O11yClient } from "@o11y/api";

import { notFound } from "./errors.ts";
import { sinkBinding, type LogSink, type SignalName, type SinkDirectory } from "./session.ts";
import type * as Wire from "./types.ts";

/** The branch the o11y intake writes. */
const PROJECT_SINK_BRANCH = "main";
/**
 * A Project sink has no app revision: its configuration is its Tables' schemas, and its rows
 * carry no sink revision. Reads report this one.
 */
export const PROJECT_SINK_REVISION = "0";

/** Sinks addressed by their ID in o11y's database. */
export function appSinks(api: O11yClient): SinkDirectory {
  return {
    rowSinkId: (sinkId) => sinkId,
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

/**
 * The key a Project sink goes by where the browser names a sink with one string: its Project ID
 * and tag. A tag never holds a slash, so the last one separates them.
 */
export function projectSinkKey({ projectId, tag }: { projectId: string; tag: string }): string {
  return `${projectId}/${tag}`;
}

function projectSinkAddress(key: string): { projectId: string; tag: string } {
  const slash = key.lastIndexOf("/");
  if (slash < 0) throw notFound();
  return { projectId: key.slice(0, slash), tag: key.slice(slash + 1) };
}

/** A Project sink's `signal` Table: named after the signal and the sink's tag. */
export function projectSinkTable(signal: SignalName, tag: string): string {
  return `o11y_${signal}_${tag}`;
}

/** Project sinks, addressed by their `projectSinkKey`. Their rows carry the Project ID. */
export function projectSinks(api: O11yClient): SinkDirectory {
  const read = (key: string, abort?: AbortSignal) => {
    const { projectId, tag } = projectSinkAddress(key);
    return api.getProjectSink(projectId, tag, { signal: abort });
  };
  return {
    rowSinkId: (key) => projectSinkAddress(key).projectId,
    credential: (key) => {
      const { projectId, tag } = projectSinkAddress(key);
      return api.createProjectSinkQueryCredential(projectId, tag);
    },
    binding: async (key, signal, abort) => projectSinkBinding(await read(key, abort), signal),
    async logSink(key, abort): Promise<LogSink> {
      const sink = await read(key, abort);
      return {
        binding: projectSinkBinding(sink, "logs"),
        revision: PROJECT_SINK_REVISION,
        resourceColumns: sink.logResourceColumns,
      };
    },
    queryMetricTimeseries: (key, request, options) => {
      const { projectId, tag } = projectSinkAddress(key);
      return api.queryProjectSinkMetricTimeseries(projectId, tag, request, options);
    },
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
  return {
    projectId: sink.projectId,
    branch: PROJECT_SINK_BRANCH,
    path: projectSinkTable(signal, sink.tag),
    tableId,
  };
}
