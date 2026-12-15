import {
  lazy,
  Suspense,
  useEffect,
  useRef,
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
  Select,
  TextField,
} from "@spiraldb/react/controls";
import { ProjectPicker } from "@spiraldb/react/project-picker";
import {
  useInstallation,
  useInstallationProjects,
  useSpiralQueryScope,
} from "@spiraldb/react/spiral";

import type { BrowserRuntime } from "./auth.ts";
import { errorMessage } from "./errors.ts";
import { MetricChartSkeleton } from "./metrics-skeleton.tsx";
import { usePendingIndicator } from "./pending.ts";
import { ExplorationVisibility, useScopedQuery } from "./queries.ts";
import {
  ingestReturnSink,
  sinkPath,
  useWorkspaceRoute,
  type SettingsSection,
  type SinkView,
} from "./routes.ts";
import { ConsoleShell, SinkSwitcher, type ConsoleAccount } from "./shell.tsx";
import { TracesExplorer } from "./traces.tsx";
import { LogsExplorer } from "./logs.tsx";
import { IntakeStatus, SetupProgress, SinkSettings } from "./sink-settings.tsx";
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
  const saved = (sink: Sink) => {
    cache.setQueryData([...scope.key, "o11y", "sink", sink.id], sink);
    void cache.invalidateQueries({ queryKey: listKey });
  };
  const showsListLoading = usePendingIndicator(route.kind === "home" && list.isPending);
  const showsSinkLoading = usePendingIndicator(route.kind === "sink" && selected.isPending);
  // The sink's settings read the request's outcome from Spiral and record its folds.
  if (route.kind === "ingestReturn") {
    const sinkId = ingestReturnSink(search);
    return <Navigate replace to={sinkId ? sinkPath(sinkId, "Manage", "collector") : "/"} />;
  }
  if (route.kind === "home" && list.isSuccess) {
    const firstSink = sinks[0];
    return (
      <Navigate
        replace
        to={firstSink ? sinkPath(firstSink.id, "Logs") : "/setup"}
      />
    );
  }

  const currentSink = selected.isError ? undefined : selected.data;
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
  const signalBinding =
    route.kind === "sink" && currentSink
      ? route.view === "Traces"
        ? currentSink.traces?.binding
        : route.view === "Metrics"
          ? currentSink.metrics?.binding
          : currentSink.logsBinding
      : undefined;
  const title =
    route.kind === "sink"
      ? route.view === "Manage"
        ? "Settings"
        : route.view
      : route.kind === "setup"
        ? "Create a logs sink"
        : "Observability";
  // Settings carries its own sink heading and intake status.
  const meta =
    route.kind === "sink" && route.view !== "Manage" && currentSink ? (
      <span className="page-meta">
        {signalBinding ? (
          <code title="Spiral Project / branch / Table">
            {signalBinding.projectId} / {signalBinding.branch} / {signalBinding.path}
          </code>
        ) : null}
        <IntakeStatus sink={currentSink} />
      </span>
    ) : null;
  const newSink = () =>
    navigate("/setup", {
      state: { setupOpenedFromSink: route.kind === "sink" },
    });
  const sinkSwitcher =
    route.kind === "sink" || (route.kind === "setup" && choices.length) ? (
      <SinkSwitcher
        name={
          route.kind === "setup"
            ? "New sink"
            : (currentSink?.name ??
              (selected.isPending ? "Loading sink…" : "Selected sink unavailable"))
        }
        detail={
          route.kind === "sink" && currentSink
            ? `${currentSink.logsBinding.projectId} / ${currentSink.logsBinding.branch}`
            : undefined
        }
        sinks={choices.map((sink) => ({
          id: sink.id,
          name: sink.id === currentSink?.id ? currentSink.name : sink.name,
          detail: `${sink.logsBinding.projectId} / ${sink.logsBinding.branch}`,
        }))}
        currentId={route.kind === "sink" && hasActiveChoice ? activeId : undefined}
        onSelect={(sinkId) =>
          navigate(
            route.kind === "sink"
              ? sinkPath(sinkId, route.view, route.section)
              : sinkPath(sinkId, "Logs"),
          )
        }
        onNewSink={newSink}
        onLoadMore={list.hasNextPage ? () => void list.fetchNextPage() : undefined}
        loadingMore={list.isFetchingNextPage}
      />
    ) : null;
  const preloadMetrics = () => {
    if (!currentSink?.metrics || !scope.enabled || route.kind !== "sink" || route.view === "Metrics")
      return;
    void loadMetricExplorer().then(({ choicesPolicy, metricNamesQuery }) => {
      const { key, operation } = metricNamesQuery(currentSink, runtime);
      return cache.prefetchQuery({
        ...choicesPolicy,
        queryKey: [...scope.key, "o11y", ...key],
        queryFn: ({ signal }) => scope.run(() => operation(signal), signal),
      });
    }).catch(() => {
      // A failed speculative module load must not interrupt the active view.
    });
  };
  const isExplorer =
    route.kind === "sink" && route.view !== "Manage" && Boolean(currentSink);
  return (
    <ConsoleShell
      sinkId={route.kind === "sink" && currentSink ? currentSink.id : undefined}
      current={
        route.kind === "sink"
          ? route.view
          : route.kind === "setup"
            ? "Setup"
            : undefined
      }
      title={title}
      meta={meta}
      layout={isExplorer ? "data" : "document"}
      showTraces={Boolean(currentSink?.traces)}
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
          section={route.section ?? "general"}
          installationAccess={installationAccess}
          onSaved={saved}
          onReload={() => void selected.refetch()}
        />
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
            {route.kind === "setup" ? (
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
  section,
  installationAccess,
  onSaved,
  onReload,
}: {
  sink: Sink;
  runtime: BrowserRuntime;
  view: SinkView;
  section: SettingsSection;
  installationAccess: ReactNode;
  onSaved: (sink: Sink) => void;
  onReload: () => void;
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
    navigate(sinkPath(sink.id, "Manage", showCollector ? "collector" : undefined));
  };
  const trace = sink.traces
    ? (traceId: string) => {
        setSelectedTrace((previous) => ({
          traceId,
          selection: (previous?.selection ?? 0) + 1,
        }));
        navigate(sinkPath(sink.id, "Traces"));
      }
    : undefined;
  const logs = ({ invocation, ...context }: LogCorrelationSelection) => {
    setSelectedLogs({ invocation, context });
    navigate(sinkPath(sink.id, "Logs"));
  };
  return (
    <>
      {view === "Logs" || visited.has("Logs") ? (
        <ExplorationPanel isVisible={view === "Logs"}>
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
        <div className="sink-management">
          <SinkSettings
            sink={sink}
            runtime={runtime}
            section={section}
            installationAccess={installationAccess}
            onSaved={onSaved}
            onReload={onReload}
          />
        </div>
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
  const [name, setName] = useState("");
  const [projectId, setProjectId] = useState<string>();
  const [validation, setValidation] = useState<string>();
  const attempt = useRef<{ fingerprint: string; id: string } | undefined>(
    undefined,
  );
  const save = useSave();
  const installation = useInstallation();
  const summary = installation.data?.installation;
  const installationId = summary?.status === "active" ? summary.id : undefined;
  const projects = useInstallationProjects(installationId);
  const projectsLoading =
    installation.isPending ||
    (installationId !== undefined && projects.isPending);
  const choice = projectId ?? (projects.data?.length === 1 ? projects.data[0]?.id : undefined);
  const selectedProjectId =
    !installation.isError &&
    !projects.isError &&
    projects.data?.some((project) => project.id === choice)
      ? choice
      : undefined;
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!selectedProjectId || save.busy) return;
    setValidation(undefined);
    try {
      const request: Objects.O11yCreateSinkRequest = {
        name: sinkName(name),
        projectId: selectedProjectId,
        allowedProducerIds: [],
      };
      const fingerprint = JSON.stringify(request);
      if (attempt.current?.fingerprint !== fingerprint)
        attempt.current = { fingerprint, id: crypto.randomUUID() };
      const id = attempt.current.id;
      void save.run(
        (signal) => runtime.api.createSink(id, request, { signal }),
        onSaved,
      );
    } catch (error) {
      setValidation(
        error instanceof Error ? error.message : "Check the sink fields.",
      );
    }
  };
  return (
    <section className="setup-guide" aria-label="New sink">
      <SetupProgress step="create" />
      <Card title="Where should your logs go?">
        <form className="setup-form" onSubmit={submit}>
          <Field label="Sink name">
            <TextField
              value={name}
              onChange={(event) => setName(event.target.value)}
              placeholder="Production"
              required
            />
          </Field>
          {projectsLoading ? (
            <Field label="Project">
              <Select.Root disabled>
                <Select.Trigger aria-busy="true" placeholder="Loading projects…" />
              </Select.Root>
            </Field>
          ) : null}
          {/* Keep the picker mounted so its shared query does not refetch after loading. */}
          <div hidden={projectsLoading}>
            <ProjectPicker
              value={selectedProjectId}
              onValueChange={setProjectId}
              appName="Observability"
              openLinksInNewTab
            />
          </div>
          {!projectsLoading && (projects.isError || !projects.data?.length) ? installationAccess : null}
          <p className="hint">
            Creates a logs Table on <code>main</code>. Connect a Collector next.
            You can add metrics later in Settings.
          </p>
          {validation || save.error ? (
            <Callout tone="error" title="Could not create sink">
              {validation ?? save.error}
            </Callout>
          ) : null}
          <div className="inline-actions">
            <Button
              type="submit"
              variant="primary"
              loading={save.busy}
              disabled={!selectedProjectId || !name.trim()}
            >
              Create sink
            </Button>
            {onCancel ? <Button onClick={onCancel}>Cancel</Button> : null}
          </div>
        </form>
      </Card>
    </section>
  );
}
