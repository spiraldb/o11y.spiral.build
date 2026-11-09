import { matchPath, useLocation } from "react-router";

export const sinkViews = ["Logs", "Traces", "Metrics", "Manage"] as const;
export type SinkView = (typeof sinkViews)[number];

type WorkspaceRoute =
  | { kind: "home" }
  | { kind: "setup" }
  | { kind: "sink"; sinkId: string; view: SinkView }
  | { kind: "unknown" };

// /sinks/ is reserved for the Collector-facing OTLP endpoints.
const sinkRoute = "/explore/:sinkId/:view";
const sinkIdPattern = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/i;

export function sinkPath(sinkId: string, view: SinkView): string {
  return `/explore/${encodeURIComponent(sinkId)}/${view.toLowerCase()}`;
}

export function workspaceRoute(pathname: string): WorkspaceRoute {
  if (pathname === "/") return { kind: "home" };
  if (matchPath({ path: "/setup", caseSensitive: true }, pathname)) {
    return { kind: "setup" };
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

export function useWorkspaceRoute(): WorkspaceRoute {
  return workspaceRoute(useLocation().pathname);
}
