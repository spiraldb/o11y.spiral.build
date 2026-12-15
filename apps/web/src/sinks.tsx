import {
  lazy,
  Suspense,
  useEffect,
  useMemo,
  useState,
  type FormEvent,
  type ReactNode,
} from "react";
import { useInfiniteQuery, useQueryClient } from "@tanstack/react-query";
import { Link, Navigate, useLocation, useNavigate } from "react-router";
import { continuationToken, type Objects } from "@o11y/api";
import {
  Button,
  Callout,
  Card,
  Field,
  TextField,
} from "@spiraldb/react/controls";
import {
  useInstallation,
  useSpiralQueryScope,
} from "@spiraldb/react/spiral";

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
import { IntakeStatus, SetupProgress, SinkSettings } from "./sink-settings.tsx";
import {
  ProjectSinkManage,
  ProjectSinkSetup,
  projectSinkAsSink,
} from "./project-sink-setup.tsx";
import { MisconfiguredResourceColumnNotice } from "./project-resource-columns.tsx";
import { SinkQueries } from "./sink-queries.ts";
import { sinkName, useSave } from "./sink-save.ts";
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
  const projectSinkId = route.kind === "projectSink" ? route.projectId : undefined;
  const selectedProjectSink = useScopedQuery(
    ["project-sink", projectSinkId],
    (signal) => runtime.api.getProjectSink(projectSinkId!, { signal }),
    projectSinkId !== undefined,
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
  // Sinks on the hosted collector are Projects the Catalog names, not app database rows.
  const usesCollector = Boolean(runtime.config.collectorUrl);
  const projectSinks = useInfiniteQuery({
    queryKey: [...scope.key, "o11y", "project-sinks"],
    enabled: scope.enabled && usesCollector && route.kind !== "unknown",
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
    !usesCollector || projectSinks.isError || (projectSinks.isSuccess && !findsFirstProjectSink);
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
              ? projectSinkPath(firstProjectSink.projectId)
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
    return <Navigate replace to={projectSinkPath(currentProjectSink.projectId, "Logs")} />;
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
        ? usesCollector
          ? "Create a sink"
          : "Create a logs sink"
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
  const projectChoice = (projectId: string) => `project:${projectId}`;
  const switcherChoices = [
    ...choices.map((sink) => ({
      id: sink.id,
      name: sink.id === currentSink?.id ? currentSink.name : sink.name,
      detail: `${sink.logsBinding.projectId} / ${sink.logsBinding.branch}`,
    })),
    ...projectSinkChoices.map((sink) => ({
      id: projectChoice(sink.projectId),
      name: sink.projectId,
      detail: "Hosted collector",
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
              ? route.projectId
              : (currentSink?.name ??
                (selected.isPending ? "Loading sink…" : "Selected sink unavailable"))
        }
        detail={
          route.kind === "sink" && currentSink
            ? `${currentSink.logsBinding.projectId} / ${currentSink.logsBinding.branch}`
            : undefined
        }
        sinks={switcherChoices}
        currentId={
          route.kind === "sink" && hasActiveChoice
            ? activeId
            : route.kind === "projectSink"
              ? projectChoice(route.projectId)
              : undefined
        }
        onSelect={(sinkId) => {
          const projectSink = projectSinkChoices.find(
            (sink) => projectChoice(sink.projectId) === sinkId,
          );
          navigate(
            projectSink
              ? projectSinkPath(
                  projectSink.projectId,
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
            ? (view) => projectSinkPath(currentProjectSink.projectId, view)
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
            key={currentProjectSink.projectId}
            sink={projectSinkView}
            runtime={runtime}
            view={route.view}
            viewPath={(view) => projectSinkPath(currentProjectSink.projectId, view)}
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
                onChanged={(sink) =>
                  cache.setQueryData([...scope.key, "o11y", "project-sink", sink.projectId], sink)
                }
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
            {route.kind === "setup" && usesCollector ? (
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
            {route.kind === "setup" && !usesCollector ? (
              <CreateSink
                runtime={runtime}
                installationAccess={installationAccess}
                onSaved={(sink) => {
                  saved(sink);
                  navigate(sinkPath(sink.id, "Manage", "collector"), {
                    replace: true,
                  });
                }}
                onCancel={
                  setupOpenedFromSink || sinks.length > 0 ? cancelSetup : undefined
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

function CreateSink({
  runtime,
  installationAccess,
  onSaved,
  onCancel,
}: {
  runtime: BrowserRuntime;
  installationAccess: ReactNode;
  onSaved: (sink: Sink) => void;
  onCancel?: () => void;
}) {
  const installation = useInstallation();
  const active = installation.data?.installation;
  const user = runtime.auth.getState();
  const { search } = useLocation();
  if (installation.isPending) return <p role="status">Checking installation…</p>;
  if (installation.isError || active?.status !== "active" || user.status !== "signed-in") return installationAccess;
  const key = JSON.stringify(["o11y-project", user.userId, user.organizationId, active.id]);
  return <SinkDestination key={key + search} storageKey={key} search={search} runtime={runtime}
    installationAccess={installationAccess} onSaved={onSaved} onCancel={onCancel} />;
}

type ProjectDraft = { name: string; attempt: string; requestId: string; sinkId: string };

/** A callback can resume this tab's draft, never supply the Project or authority. */
function matchingDraft(storageKey: string, search: string): ProjectDraft | undefined {
  const params = new URLSearchParams(search);
  if (!params.has("request_id") || !params.has("state")) return;
  try {
    const draft = JSON.parse(sessionStorage.getItem(storageKey) ?? "null");
    if (draft && typeof draft.name === "string" && typeof draft.sinkId === "string" &&
        draft.attempt === params.get("state") && draft.requestId === params.get("request_id"))
      return draft;
  } catch {
    // A fresh choice is required if the browser cleared its tab storage.
  }
}

function SinkDestination({ runtime, storageKey, search, installationAccess, onSaved, onCancel }: {
  runtime: BrowserRuntime;
  storageKey: string;
  search: string;
  installationAccess: ReactNode;
  onSaved: (sink: Sink) => void;
  onCancel?: () => void;
}) {
  const [draft] = useState(() => matchingDraft(storageKey, search));
  const [name, setName] = useState(draft?.name ?? "");
  const [validation, setValidation] = useState<string>();
  const [attempt, setAttempt] = useState(() => crypto.randomUUID());
  const [approved, setApproved] = useState<string>();
  const [studioUrl, setStudioUrl] = useState<string>();
  const save = useSave();
  const result = useScopedQuery(
    ["sink-project", storageKey, draft?.attempt],
    async signal => {
      const response = await runtime.api.chooseSinkProject(draft!.attempt, { signal });
      if (response.requestId !== draft!.requestId) throw new Error("The Project request has expired.");
      return response;
    },
    !!draft,
    { retry: false, gcTime: 0, refetchOnWindowFocus: false },
  );
  const projectId = draft ? result.isSuccess && result.data.projectId : approved;
  const checking = draft && result.isPending;
  const waiting = draft && result.isSuccess && !projectId && !result.data.rejected;
  const busy = save.busy || checking;
  const clear = () => {
    try { sessionStorage.removeItem(storageKey); } catch { /* Nothing to resume. */ }
  };
  const choose = () => {
    const id = draft ? crypto.randomUUID() : attempt;
    setAttempt(id);
    setValidation(undefined);
    setStudioUrl(undefined);
    setApproved(undefined);
    void save.run(async signal => {
      const value = sinkName(name);
      const response = await runtime.api.chooseSinkProject(id, { signal });
      return { value, response };
    }, ({ value, response }) => {
      if (response.rejected) {
        setAttempt(crypto.randomUUID());
        setValidation("Project selection was declined or expired. Choose again.");
      } else if (response.projectId) {
        setApproved(response.projectId);
      } else if (response.studioUrl) {
        try {
          sessionStorage.setItem(storageKey, JSON.stringify({
            name: value, attempt: id, requestId: response.requestId, sinkId: crypto.randomUUID(),
          } satisfies ProjectDraft));
        } catch {
          setValidation("Allow tab storage to return from Spiral with your selection.");
          return;
        }
        setStudioUrl(response.studioUrl);
        window.location.assign(response.studioUrl);
      } else {
        setValidation("The request is still processing. Check again in a moment.");
      }
    });
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (busy) return;
    if (!projectId) return choose();
    void save.run(
      (signal) => runtime.api.createSink(draft?.sinkId ?? attempt, {
        name: sinkName(name), projectId, allowedProducerIds: [],
      }, { signal }),
      sink => { clear(); onSaved(sink); },
    );
  };
  return <section className="setup-guide" aria-label="New sink">
    <SetupProgress step="create" />
    <Card title={projectId ? "Confirm destination" : "Where should your logs go?"}>
      <form className="setup-form" onSubmit={submit}>
        <Field label="Sink name">
          <TextField value={name} disabled={!!checking || save.busy} onChange={event => setName(event.target.value)}
            placeholder="Production" required />
        </Field>
        {projectId ? <div className="inline-actions">
          <span>Project <strong><bdi>{projectId}</bdi></strong> / main</span>
          <Button type="button" disabled={save.busy} onClick={choose}>Change Project</Button>
        </div> : checking ? <p role="status">Checking Project…</p> :
          <p className="hint">Choose an existing Project or create one in Spiral.</p>}
        {(!draft && new URLSearchParams(search).has("request_id")) ?
          <p role="alert">This return link doesn’t match a request in this tab. Start again.</p> : null}
        {draft && result.data?.rejected ? <p role="status">No Project selected. Choose again to continue.</p> : null}
        {waiting || (draft && result.isError) ? <div className="inline-actions">
          {result.data?.studioUrl ? <Button asChild><a href={result.data.studioUrl}>Continue in Spiral</a></Button> : null}
          <Button type="button" loading={result.isFetching} onClick={() => void result.refetch()}>Check again</Button>
        </div> : null}
        {validation || save.error || (draft && result.isError) ? <>
          <Callout tone="error" title={projectId ? "Could not create sink" : "Could not select Project"}>
            {validation ?? save.error ?? errorMessage(result.error)}
          </Callout>
          {installationAccess}
        </> : null}
        <div className="inline-actions">
          {studioUrl ? <Button asChild variant="primary"><a href={studioUrl}>Continue in Spiral</a></Button> :
            <Button type="submit" variant="primary" loading={save.busy} disabled={!!busy || !name.trim()}>
              {projectId ? "Create sink" : "Choose Project in Spiral"}
            </Button>}
          {onCancel ? <Button type="button" disabled={save.busy} onClick={() => { clear(); onCancel(); }}>Cancel</Button> : null}
        </div>
      </form>
    </Card>
  </section>;
}
