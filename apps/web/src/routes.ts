import { matchPath, useLocation } from "react-router";

export const sinkViews = ["Logs", "Traces", "Metrics", "Manage"] as const;
export type SinkView = (typeof sinkViews)[number];
/** Sub-pages of a sink's Settings. General is the plain `/manage` path. */
export const settingsSections = [
  "general",
  "collector",
  "columns",
  "alerts",
] as const;
export type SettingsSection = (typeof settingsSections)[number];

type WorkspaceRoute =
  | { kind: "home" }
  | { kind: "setup" }
  /** Studio's return after an ingest setup request; `state` names the sink. */
  | { kind: "ingestReturn" }
  | { kind: "sink"; sinkId: string; view: SinkView; section?: SettingsSection }
  /** A Project sink, addressed by its Project and tag. */
  | { kind: "projectSink"; projectId: string; tag: string; view: SinkView }
  | { kind: "unknown" };

// /sinks/ is reserved for the Collector-facing OTLP endpoints.
const sinkRoute = "/explore/:sinkId/:view";
const settingsRoute = "/explore/:sinkId/manage/:section";
const sinkIdPattern = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/i;

export function sinkPath(
  sinkId: string,
  view: SinkView,
  section?: SettingsSection,
): string {
  const path = `/explore/${encodeURIComponent(sinkId)}/${view.toLowerCase()}`;
  return view === "Manage" && section && section !== "general"
    ? `${path}/${section}`
    : path;
}

const projectSinkRoute = "/project-sinks/:projectId/:tag/:view";

/** A view of a Project sink. Its Manage view holds the Collector setup. */
export function projectSinkPath(
  { projectId, tag }: { projectId: string; tag: string },
  view: SinkView = "Logs",
): string {
  return `/project-sinks/${encodeURIComponent(projectId)}/${encodeURIComponent(tag)}/${view.toLowerCase()}`;
}

export function workspaceRoute(pathname: string): WorkspaceRoute {
  if (pathname === "/") return { kind: "home" };
  if (matchPath({ path: "/setup", caseSensitive: true }, pathname)) {
    return { kind: "setup" };
  }
  if (matchPath({ path: "/ingest-setup", caseSensitive: true }, pathname)) {
    return { kind: "ingestReturn" };
  }
  const projectSink = matchPath(
    { path: projectSinkRoute, caseSensitive: true },
    pathname,
  )?.params;
  const projectView = sinkViews.find((item) => item.toLowerCase() === projectSink?.view);
  if (projectSink?.projectId && projectSink.tag && projectView)
    return {
      kind: "projectSink",
      projectId: projectSink.projectId,
      tag: projectSink.tag,
      view: projectView,
    };
  const settings = matchPath(
    { path: settingsRoute, caseSensitive: true },
    pathname,
  )?.params;
  const section = settingsSections.find(
    (item) => item !== "general" && item === settings?.section,
  );
  if (section && settings?.sinkId && sinkIdPattern.test(settings.sinkId)) {
    return {
      kind: "sink",
      sinkId: settings.sinkId.toLowerCase(),
      view: "Manage",
      section,
    };
  }
  const params = matchPath(
    { path: sinkRoute, caseSensitive: true },
    pathname,
  )?.params;
  const view = sinkViews.find((item) => item.toLowerCase() === params?.view);
  if (view && params?.sinkId && sinkIdPattern.test(params.sinkId)) {
    return { kind: "sink", sinkId: params.sinkId.toLowerCase(), view };
  }
  return { kind: "unknown" };
}

/** The sink Studio's ingest setup return names, if its `state` is a sink ID. */
export function ingestReturnSink(search: string): string | undefined {
  const sinkId = new URLSearchParams(search).get("state");
  return sinkId && sinkIdPattern.test(sinkId) ? sinkId.toLowerCase() : undefined;
}

export function useWorkspaceRoute(): WorkspaceRoute {
  return workspaceRoute(useLocation().pathname);
}
