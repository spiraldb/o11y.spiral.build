import {
  lazy,
  Suspense,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from "react";
import { useInfiniteQuery, useQueryClient } from "@tanstack/react-query";
import { Link, Navigate, useLocation, useNavigate } from "react-router";
import { continuationToken, type Objects } from "@o11y/api";
import { Button, Callout } from "@spiraldb/react/controls";
import { useSpiralQueryScope } from "@spiraldb/react/spiral";

import type { BrowserRuntime } from "./auth.ts";
import { errorMessage } from "./errors.ts";
import { MetricChartSkeleton } from "./metrics-skeleton.tsx";
import { usePendingIndicator } from "./pending.ts";
import { ExplorationVisibility, useScopedQuery } from "./queries.ts";
import {
  ingestReturnSink,
  projectSinkPath,
  sinkPath,
  useWorkspaceRoute,
  type SettingsSection,
  type SinkView,
} from "./routes.ts";
import { ConsoleShell, SinkSwitcher, type ConsoleAccount } from "./shell.tsx";
import { TracesExplorer } from "./traces.tsx";
import { LogsExplorer } from "./logs.tsx";
import { IntakeStatus, SinkSettings } from "./sink-settings.tsx";
import {
  ProjectSinkManage,
  ProjectSinkSetup,
  projectSinkAsSink,
} from "./project-sink-setup.tsx";
import { projectSinkKey } from "./browser-query/directories.ts";
import { MisconfiguredResourceColumnNotice } from "./project-resource-columns.tsx";
import { SinkQueries } from "./sink-queries.ts";
import type { LogCorrelationSelection } from "./log-correlation.ts";
import "./workspace.css";

/** Loads the metric explorer's chunk; repeated calls share the one module load. */
const loadMetricExplorer = () => import("./metrics-explorer.tsx");
const MetricExplorer = lazy(() =>
  loadMetricExplorer().then((module) => ({ default: module.MetricExplorer })),
);

type Sink = Objects.O11ySink;
export { producerIds } from "./sink-save.ts";

export function SinkWorkspace({
  runtime,
  installationAccess,
  account,
  notices,
}: {
  runtime: BrowserRuntime;
  installationAccess: ReactNode;
  account?: ConsoleAccount;
  notices?: ReactNode;
}) {
  const scope = useSpiralQueryScope();
  const cache = useQueryClient();
  const route = useWorkspaceRoute();
  const { state, search } = useLocation();
  const navigate = useNavigate();
  const activeId = route.kind === "sink" ? route.sinkId : undefined;
  const selected = useScopedQuery(
    ["sink", activeId],
    (signal) => runtime.api.getSink(activeId!, { signal }),
    activeId !== undefined,
  );
  const projectSinkAddress =
    route.kind === "projectSink" ? { projectId: route.projectId, tag: route.tag } : undefined;
  const selectedProjectSink = useScopedQuery(
    ["project-sink", projectSinkAddress?.projectId, projectSinkAddress?.tag],
    (signal) =>
      runtime.api.getProjectSink(projectSinkAddress!.projectId, projectSinkAddress!.tag, {
        signal,
      }),
    projectSinkAddress !== undefined,
  );
  // One object per read, so views keyed on the sink see a stable value.
  const projectSinkView = useMemo(
    () =>
      selectedProjectSink.data ? projectSinkAsSink(selectedProjectSink.data) : undefined,
    [selectedProjectSink.data],
  );
  const listKey = [...scope.key, "o11y", "sinks"];
  const list = useInfiniteQuery({
    queryKey: listKey,
    enabled: scope.enabled && route.kind !== "unknown",
    initialPageParam: undefined as string | undefined,
    queryFn: ({ signal, pageParam }) =>
      scope.run(
        () =>
          runtime.api.listSinks(
            { pageSize: 50, pageToken: pageParam },
            { signal },
          ),
        signal,
      ),
    getNextPageParam: (page, _pages, previous) =>
      continuationToken(page.nextPageToken, previous),
  });
  const sinks = list.data?.pages.flatMap((page) => page.sinks) ?? [];
  // Project sinks are Tables the Catalog names, not app database rows.
  const projectSinksKey = [...scope.key, "o11y", "project-sinks"];
  const projectSinks = useInfiniteQuery({
    queryKey: projectSinksKey,
    enabled: scope.enabled && route.kind !== "unknown",
    initialPageParam: undefined as string | undefined,
    queryFn: ({ signal, pageParam }) =>
      scope.run(
        () => runtime.api.listProjectSinks({ pageSize: 50, pageToken: pageParam }, { signal }),
        signal,
      ),
    getNextPageParam: (page, _pages, previous) =>
      continuationToken(page.nextPageToken, previous),
  });
  const projectSinkChoices = projectSinks.data?.pages.flatMap((page) => page.sinks) ?? [];
  // A page of Projects may hold no sinks while later pages do: keep reading until one is found.
  const findsFirstProjectSink =
    projectSinks.isSuccess && !projectSinkChoices.length && projectSinks.hasNextPage;
  useEffect(() => {
    if (findsFirstProjectSink && !projectSinks.isFetchingNextPage)
      void projectSinks.fetchNextPage();
  }, [findsFirstProjectSink, projectSinks]);
  const projectSinksSettled =
    projectSinks.isError || (projectSinks.isSuccess && !findsFirstProjectSink);
  const saved = (sink: Sink) => {
    cache.setQueryData([...scope.key, "o11y", "sink", sink.id], sink);
    void cache.invalidateQueries({ queryKey: listKey });
  };
  const showsListLoading = usePendingIndicator(route.kind === "home" && list.isPending);
  const showsSinkLoading = usePendingIndicator(route.kind === "sink" && selected.isPending);
  const showsProjectSinkLoading = usePendingIndicator(
    route.kind === "projectSink" && selectedProjectSink.isPending,
  );
  // The sink's settings read the request's outcome from Spiral and record its folds.
  if (route.kind === "ingestReturn") {
    const sinkId = ingestReturnSink(search);
    return <Navigate replace to={sinkId ? sinkPath(sinkId, "Manage", "collector") : "/"} />;
  }
  if (route.kind === "home" && list.isSuccess && projectSinksSettled) {
    const firstSink = sinks[0];
    const firstProjectSink = projectSinkChoices[0];
    return (
      <Navigate
        replace
        to={
          firstSink
            ? sinkPath(firstSink.id, "Logs")
            : firstProjectSink
              ? projectSinkPath(firstProjectSink)
              : "/setup"
        }
      />
    );
  }

  const currentSink = selected.isError ? undefined : selected.data;
  const currentProjectSink =
    route.kind === "projectSink" && !selectedProjectSink.isError
      ? selectedProjectSink.data
      : undefined;
  if (route.kind === "projectSink" && route.view === "Traces" && currentProjectSink && !currentProjectSink.tracesTableId)
    return <Navigate replace to={projectSinkPath(currentProjectSink, "Logs")} />;
  if (route.kind === "sink" && route.view === "Traces" && currentSink && !currentSink.traces)
    return <Navigate replace to={sinkPath(currentSink.id, "Logs")} />;
  // A directly opened sink can fall outside the pages loaded in the picker.
  const choices = selected.isError
    ? sinks.filter((sink) => sink.id !== activeId)
    : currentSink && !sinks.some((sink) => sink.id === currentSink.id)
      ? [...sinks, currentSink]
      : sinks;
  const hasActiveChoice = choices.some((sink) => sink.id === activeId);
  const setupOpenedFromSink = state?.setupOpenedFromSink === true;
  const showInstallationAccess =
    (route.kind === "home" && list.isError) ||
    (route.kind === "sink" && selected.isError);
  const cancelSetup = () => {
    if (setupOpenedFromSink) navigate(-1);
    else navigate("/", { replace: true });
  };
  const viewedSink =
    route.kind === "sink"
      ? currentSink
      : currentProjectSink
        ? projectSinkView
        : undefined;
  const viewedView = route.kind === "sink" || route.kind === "projectSink" ? route.view : undefined;
  const signalBinding =
    viewedSink && viewedView
      ? viewedView === "Traces"
        ? viewedSink.traces?.binding
        : viewedView === "Metrics"
          ? viewedSink.metrics?.binding
          : viewedSink.logsBinding
      : undefined;
  const title =
    route.kind === "sink"
      ? route.view === "Manage"
        ? "Settings"
        : route.view
      : route.kind === "setup"
        ? "Create a sink"
        : route.kind === "projectSink"
          ? route.view === "Manage"
            ? "Sink"
            : route.view
          : "Observability";
  // Settings carries its own sink heading and intake status.
  const meta =
    viewedView && viewedView !== "Manage" && viewedSink ? (
      <span className="page-meta">
        {signalBinding ? (
          <code title="Spiral Project / branch / Table">
            {signalBinding.projectId} / {signalBinding.branch} / {signalBinding.path}
          </code>
        ) : null}
        {route.kind === "sink" && currentSink ? <IntakeStatus sink={currentSink} /> : null}
      </span>
    ) : null;
  const newSink = () =>
    navigate("/setup", {
      state: { setupOpenedFromSink: route.kind === "sink" || route.kind === "projectSink" },
    });
  const projectChoice = (sink: { projectId: string; tag: string }) =>
    `project:${projectSinkKey(sink)}`;
  const switcherChoices = [
    ...choices.map((sink) => ({
      id: sink.id,
      name: sink.id === currentSink?.id ? currentSink.name : sink.name,
      detail: `${sink.logsBinding.projectId} / ${sink.logsBinding.branch}`,
    })),
    ...projectSinkChoices.map((sink) => ({
      id: projectChoice(sink),
      name:
        currentProjectSink && projectChoice(currentProjectSink) === projectChoice(sink)
          ? currentProjectSink.name
          : sink.name,
      detail: `${sink.projectId} / main`,
    })),
  ];
  const sinkSwitcher =
    route.kind === "sink" ||
    route.kind === "projectSink" ||
    (route.kind === "setup" && switcherChoices.length) ? (
      <SinkSwitcher
        name={
          route.kind === "setup"
            ? "New sink"
            : route.kind === "projectSink"
              ? (currentProjectSink?.name ??
                (selectedProjectSink.isPending ? "Loading sink…" : "Selected sink unavailable"))
              : (currentSink?.name ??
                (selected.isPending ? "Loading sink…" : "Selected sink unavailable"))
        }
        detail={
          route.kind === "sink" && currentSink
            ? `${currentSink.logsBinding.projectId} / ${currentSink.logsBinding.branch}`
            : route.kind === "projectSink"
              ? `${route.projectId} / main`
              : undefined
        }
        sinks={switcherChoices}
        currentId={
          route.kind === "sink" && hasActiveChoice
            ? activeId
            : route.kind === "projectSink"
              ? projectChoice(route)
              : undefined
        }
        onSelect={(sinkId) => {
          const projectSink = projectSinkChoices.find(
            (sink) => projectChoice(sink) === sinkId,
          );
          navigate(
            projectSink
              ? projectSinkPath(
                  projectSink,
                  route.kind === "sink" || route.kind === "projectSink" ? route.view : "Logs",
                )
              : route.kind === "sink"
                ? sinkPath(sinkId, route.view, route.section)
                : sinkPath(sinkId, "Logs"),
          );
        }}
        onNewSink={newSink}
        onLoadMore={
          list.hasNextPage
            ? () => void list.fetchNextPage()
            : projectSinks.hasNextPage
              ? () => void projectSinks.fetchNextPage()
              : undefined
        }
        loadingMore={list.isFetchingNextPage || projectSinks.isFetchingNextPage}
      />
    ) : null;
  const preloadMetrics = () => {
    if (!currentSink?.metrics || !scope.enabled || route.kind !== "sink" || route.view === "Metrics")
      return;
    void loadMetricExplorer().then(({ choicesPolicy, metricNamesQuery }) => {
      const { key, operation } = metricNamesQuery(currentSink, runtime.queries);
      return cache.prefetchQuery({
        ...choicesPolicy,
        queryKey: [...scope.key, "o11y", ...key],
        queryFn: ({ signal }) => scope.run(() => operation(signal), signal),
      });
    }).catch(() => {
      // A failed speculative module load must not interrupt the active view.
    });
  };
  const isExplorer = viewedView !== undefined && viewedView !== "Manage" && Boolean(viewedSink);
  return (
    <ConsoleShell
      viewPath={
        route.kind === "sink" && currentSink
          ? (view) => sinkPath(currentSink.id, view)
          : currentProjectSink
            ? (view) => projectSinkPath(currentProjectSink, view)
            : undefined
      }
      current={
        viewedView ?? (route.kind === "setup" ? "Setup" : undefined)
      }
      title={title}
      meta={meta}
      layout={isExplorer ? "data" : "document"}
      showTraces={Boolean(viewedSink?.traces)}
      onMetricsIntent={preloadMetrics}
      sinkSwitcher={sinkSwitcher}
      account={account}
    >
      {notices ? <div className="console-notices">{notices}</div> : null}
      {route.kind === "sink" && currentSink ? (
        <SelectedSink
          key={currentSink.id}
          sink={currentSink}
          runtime={runtime}
          view={route.view}
          viewPath={(view, section) => sinkPath(currentSink.id, view, section)}
          settings={
            <SinkSettings
              sink={currentSink}
              runtime={runtime}
              section={route.section ?? "general"}
              installationAccess={installationAccess}
              onSaved={saved}
              onReload={() => void selected.refetch()}
            />
          }
        />
      ) : route.kind === "projectSink" && currentProjectSink && projectSinkView ? (
        // Its views read through Project-addressed credentials and routes.
        <SinkQueries.Provider value={runtime.projectQueries}>
          <SelectedSink
            key={projectSinkKey(currentProjectSink)}
            sink={projectSinkView}
            runtime={runtime}
            view={route.view}
            viewPath={(view) => projectSinkPath(currentProjectSink, view)}
            logsNotice={(onManage) =>
              currentProjectSink.misconfiguredResourceColumn ? (
                <MisconfiguredResourceColumnNotice
                  column={currentProjectSink.misconfiguredResourceColumn}
                  onManage={onManage}
                />
              ) : null
            }
            settings={
              <ProjectSinkManage
                runtime={runtime}
                sink={currentProjectSink}
                installationAccess={installationAccess}
                onChanged={(sink) => {
                  cache.setQueryData(
                    [...scope.key, "o11y", "project-sink", sink.projectId, sink.tag],
                    sink,
                  );
                  void cache.invalidateQueries({ queryKey: projectSinksKey });
                }}
              />
            }
          />
        </SinkQueries.Provider>
      ) : (
        <>
          {showInstallationAccess ? installationAccess : null}
            {route.kind !== "unknown" && list.isError ? (
              <Callout tone="error" title="Could not load sinks">
                <p>{errorMessage(list.error)}</p>
                <Button onClick={() => void list.refetch()}>Retry sink list</Button>
              </Callout>
            ) : null}
            {showsListLoading ? <p role="status">Loading sinks…</p> : null}
            {showsProjectSinkLoading ? <p role="status">Loading sink…</p> : null}
            {route.kind === "projectSink" && selectedProjectSink.isError ? (
              <Callout tone="error" title="Could not open sink">
                <p>{errorMessage(selectedProjectSink.error)}</p>
                <div className="inline-actions">
                  <Button onClick={() => void selectedProjectSink.refetch()}>Retry sink</Button>
                  <Button asChild>
                    <Link to="/">Back to workspace</Link>
                  </Button>
                </div>
              </Callout>
            ) : null}
            {route.kind === "setup" ? (
              <ProjectSinkSetup
                runtime={runtime}
                installationAccess={installationAccess}
                onCancel={
                  setupOpenedFromSink || sinks.length > 0 || projectSinkChoices.length > 0
                    ? cancelSetup
                    : undefined
                }
              />
            ) : null}
            {showsSinkLoading ? <p role="status">Loading sink…</p> : null}
            {route.kind === "sink" && selected.isError ? (
              <Callout tone="error" title="Could not open sink">
                <p>{errorMessage(selected.error)}</p>
                <div className="inline-actions">
                  <Button onClick={() => void selected.refetch()}>Retry sink</Button>
                  <Button asChild>
                    <Link to="/">Back to workspace</Link>
                  </Button>
                </div>
              </Callout>
            ) : null}
            {route.kind === "unknown" ? (
              <Callout tone="error" title="Page not found">
                <p>Open the workspace to choose a sink.</p>
                <Button asChild>
                  <Link to="/">Back to workspace</Link>
                </Button>
              </Callout>
            ) : null}
        </>
      )}
    </ConsoleShell>
  );
}

/** Shown only if the metric explorer's chunk is still loading after the indicator delay. */
function MetricExplorerFallback() {
  return usePendingIndicator(true) ? (
    <MetricChartSkeleton label="Loading metric explorer…" withQuery />
  ) : null;
}

function SelectedSink({
  sink,
  runtime,
  view,
  viewPath,
  settings,
  logsNotice,
}: {
  sink: Sink;
  runtime: BrowserRuntime;
  view: SinkView;
  /** Where this sink's views are; the Manage view may open at its Collector setup. */
  viewPath: (view: SinkView, section?: SettingsSection) => string;
  /** The Manage view. */
  settings: ReactNode;
  /** Shown above the logs, given a way to open the Manage view. */
  logsNotice?: (onManage: () => void) => ReactNode;
}) {
  const navigate = useNavigate();
  const [visited, setVisited] = useState(() => new Set<SinkView>([view]));
  useEffect(() => {
    setVisited((previous) =>
      previous.has(view) ? previous : new Set(previous).add(view),
    );
  }, [view]);
  const [selectedLogs, setSelectedLogs] = useState<{
    invocation: string;
    context?: Omit<LogCorrelationSelection, "invocation">;
  }>();
  const [selectedTrace, setSelectedTrace] = useState<{
    traceId: string;
    selection: number;
  }>();
  const manage = (showCollector = false) => {
    navigate(viewPath("Manage", showCollector ? "collector" : undefined));
  };
  const trace = sink.traces
    ? (traceId: string) => {
        setSelectedTrace((previous) => ({
          traceId,
          selection: (previous?.selection ?? 0) + 1,
        }));
        navigate(viewPath("Traces"));
      }
    : undefined;
  const logs = ({ invocation, ...context }: LogCorrelationSelection) => {
    setSelectedLogs({ invocation, context });
    navigate(viewPath("Logs"));
  };
  return (
    <>
      {view === "Logs" || visited.has("Logs") ? (
        <ExplorationPanel isVisible={view === "Logs"}>
          {logsNotice?.(() => manage())}
          <LogsExplorer
            key={selectedLogs?.invocation ?? "initial"}
            sink={sink}
            runtime={runtime}
            initialCorrelation={
              selectedLogs?.context
                ? { ...selectedLogs.context, invocation: selectedLogs.invocation }
                : undefined
            }
            onCorrelationRetired={() =>
              // Keep the key stable while the correlated draft is being edited.
              setSelectedLogs((previous) =>
                previous?.context ? { invocation: previous.invocation } : previous,
              )
            }
            onTraceSelected={trace}
            onManage={() => manage(true)}
          />
        </ExplorationPanel>
      ) : null}
      {sink.traces && (view === "Traces" || visited.has("Traces")) ? (
        <ExplorationPanel isVisible={view === "Traces"}>
          <TracesExplorer
            key={selectedTrace?.selection ?? "initial"}
            sink={sink}
            runtime={runtime}
            initialTraceId={selectedTrace?.traceId}
            onLogsSelected={logs}
          />
        </ExplorationPanel>
      ) : null}
      {view === "Metrics" || visited.has("Metrics") ? (
        <ExplorationPanel isVisible={view === "Metrics"}>
          {sink.metrics ? (
            <Suspense fallback={<MetricExplorerFallback />}>
              <MetricExplorer key={sink.id} sink={sink} runtime={runtime} />
            </Suspense>
          ) : (
            <MetricsSetup onManage={() => manage()} />
          )}
        </ExplorationPanel>
      ) : null}
      {view === "Manage" ? (
        <div className="sink-management">{settings}</div>
      ) : null}
    </>
  );
}

function ExplorationPanel({
  isVisible,
  children,
}: {
  isVisible: boolean;
  children: ReactNode;
}) {
  return (
    <ExplorationVisibility.Provider value={isVisible}>
      <div className="sink-exploration" hidden={!isVisible} inert={!isVisible}>
        {children}
      </div>
    </ExplorationVisibility.Provider>
  );
}

function MetricsSetup({ onManage }: { onManage: () => void }) {
  return (
    <section className="panel">
      <h2>Metrics are not enabled</h2>
      <p>Enable metrics in sink management to start collecting them.</p>
      <Button onClick={onManage}>Manage sink</Button>
    </section>
  );
}
