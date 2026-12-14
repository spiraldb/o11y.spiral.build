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
  Status,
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
import { SinkSettings } from "./sink-settings.tsx";
import { producerIds, sinkName, useSave } from "./sink-save.ts";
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
    return <Navigate replace to={sinkId ? sinkPath(sinkId, "Manage") : "/"} />;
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
  // A directly opened sink can fall outside the pages loaded in the picker.
  const choices = selected.isError
    ? sinks.filter((sink) => sink.id !== activeId)
    : currentSink && !sinks.some((sink) => sink.id === currentSink.id)
      ? [...sinks, currentSink]
      : sinks;
  const hasActiveChoice = choices.some((sink) => sink.id === activeId);
  const setupOpenedFromSink = state?.setupOpenedFromSink === true;
  const showInstallationAccess =
    route.kind === "setup" ||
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
        ? "New sink"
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
        <Status tone={currentSink.lifecycle === "active" ? "ok" : "warn"}>
          {currentSink.lifecycle === "active" ? "Intake active" : "Intake suspended"}
        </Status>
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
          notEnabled={
            Array.isArray(state?.notEnabled) ? state.notEnabled : undefined
          }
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
                onSaved={(sink, notEnabled) => {
                  saved(sink);
                  navigate(sinkPath(sink.id, "Manage", "collector"), {
                    replace: true,
                    state: { notEnabled },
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
  notEnabled,
  installationAccess,
  onSaved,
  onReload,
}: {
  sink: Sink;
  runtime: BrowserRuntime;
  view: SinkView;
  section: SettingsSection;
  notEnabled?: ("Traces" | "Metrics")[];
  installationAccess: ReactNode;
  onSaved: (sink: Sink) => void;
  onReload: () => void;
}) {
  const navigate = useNavigate();
  // Fetch the metric explorer before it is opened, so switching to Metrics does not wait.
  useEffect(() => {
    if (sink.metrics) void loadMetricExplorer();
  }, [sink.metrics]);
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
      {view === "Traces" || visited.has("Traces") ? (
        <ExplorationPanel isVisible={view === "Traces"}>
          {sink.traces ? (
            <TracesExplorer
              key={selectedTrace?.selection ?? "initial"}
              sink={sink}
              runtime={runtime}
              initialTraceId={selectedTrace?.traceId}
              onLogsSelected={logs}
            />
          ) : (
            <SignalSetup signal="Traces" onManage={() => manage()} />
          )}
        </ExplorationPanel>
      ) : null}
      {view === "Metrics" || visited.has("Metrics") ? (
        <ExplorationPanel isVisible={view === "Metrics"}>
          {sink.metrics ? (
            <Suspense fallback={<MetricExplorerFallback />}>
              <MetricExplorer key={sink.id} sink={sink} runtime={runtime} />
            </Suspense>
          ) : (
            <SignalSetup signal="Metrics" onManage={() => manage()} />
          )}
        </ExplorationPanel>
      ) : null}
      {view === "Manage" ? (
        <div className="sink-management">
          <SinkSettings
            sink={sink}
            runtime={runtime}
            section={section}
            notEnabled={notEnabled}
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

function SignalSetup({
  signal,
  onManage,
}: {
  signal: "Traces" | "Metrics";
  onManage: () => void;
}) {
  return (
    <section className="panel">
      <h2>{signal} are not enabled</h2>
      <p>Enable {signal.toLowerCase()} in sink management to start collecting them.</p>
      <Button onClick={onManage}>Manage sink</Button>
    </section>
  );
}

const setupSteps = [
  "Create the sink",
  "Allow your Collector",
  "Configure the Collector",
  "Check that data arrives",
] as const;

function CreateSink({
  runtime,
  onSaved,
  onCancel,
}: {
  runtime: BrowserRuntime;
  onSaved: (sink: Sink, notEnabled: ("Traces" | "Metrics")[]) => void;
  onCancel?: () => void;
}) {
  const [name, setName] = useState("");
  const [projectId, setProjectId] = useState<string>();
  const [producers, setProducers] = useState("");
  const [signals, setSignals] = useState({ Traces: false, Metrics: false });
  const [validation, setValidation] = useState<string>();
  const attempt = useRef<{ fingerprint: string; id: string } | undefined>(
    undefined,
  );
  const notEnabled = useRef<("Traces" | "Metrics")[]>([]);
  const save = useSave();
  const installation = useInstallation();
  const summary = installation.data?.installation;
  const installationId = summary?.status === "active" ? summary.id : undefined;
  const projects = useInstallationProjects(installationId);
  const projectsLoading =
    installation.isPending ||
    (installationId !== undefined && projects.isPending);
  const selectedProjectId =
    !installation.isError &&
    !projects.isError &&
    projects.data?.some((project) => project.id === projectId)
      ? projectId
      : undefined;
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!selectedProjectId || save.busy) return;
    setValidation(undefined);
    try {
      const request: Objects.O11yCreateSinkRequest = {
        name: sinkName(name),
        projectId: selectedProjectId,
        allowedProducerIds: producerIds(producers),
      };
      const fingerprint = JSON.stringify(request);
      if (attempt.current?.fingerprint !== fingerprint)
        attempt.current = { fingerprint, id: crypto.randomUUID() };
      const id = attempt.current.id;
      const extra = (["Traces", "Metrics"] as const).filter(
        (signal) => signals[signal],
      );
      void save.run(
        async (signal) => {
          let sink = await runtime.api.createSink(id, request, { signal });
          // Signals are enabled after creation; a failure leaves the sink usable.
          const failed: ("Traces" | "Metrics")[] = [];
          for (const name of extra) {
            try {
              sink = await (name === "Traces"
                ? runtime.api.enableTraces
                : runtime.api.enableMetrics
              ).call(
                runtime.api,
                sink.id,
                { expectedRevision: sink.revision },
                { signal },
              );
            } catch (error) {
              if (signal.aborted) throw error;
              failed.push(name);
            }
          }
          notEnabled.current = failed;
          return sink;
        },
        (sink) => onSaved(sink, notEnabled.current),
      );
    } catch (error) {
      setValidation(
        error instanceof Error ? error.message : "Check the sink fields.",
      );
    }
  };
  return (
    <section className="setup-guide" aria-labelledby="create-sink-heading">
      <div className="setup-guide-header">
        <p className="setup-eyebrow">Send telemetry to Spiral</p>
        <h2 id="create-sink-heading">Create a logs sink</h2>
        <p>
          A sink is one OTLP endpoint. It writes each signal to one stable
          Table in your Project. You keep the data; this app reads it with your
          permissions. You will need an OpenTelemetry Collector.
        </p>
      </div>
      <ol className="setup-progress" aria-label="Setup steps">
        {setupSteps.map((step, index) => (
          <li key={step} aria-current={index === 0 ? "step" : undefined}>
            <span aria-hidden="true">{index + 1}</span>
            {step}
          </li>
        ))}
      </ol>
      <Card title="Name the sink and choose where data lives">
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
          <fieldset className="setup-signals">
            <legend>Signals</legend>
            <label>
              <input type="checkbox" checked disabled />
              <span>
                <strong>Logs</strong> Always enabled.
              </span>
            </label>
            <label>
              <input
                type="checkbox"
                checked={signals.Traces}
                onChange={(event) =>
                  setSignals((previous) => ({
                    ...previous,
                    Traces: event.target.checked,
                  }))
                }
              />
              <span>
                <strong>Traces</strong> Spans, linked to logs by trace ID.
              </span>
            </label>
            <label>
              <input
                type="checkbox"
                checked={signals.Metrics}
                onChange={(event) =>
                  setSignals((previous) => ({
                    ...previous,
                    Metrics: event.target.checked,
                  }))
                }
              />
              <span>
                <strong>Metrics</strong> Raw points, queried with PromQL.
              </span>
            </label>
            <p className="hint">
              Each enabled signal adds one stable Table in the Project. You can
              enable more later.
            </p>
          </fieldset>
          <Field
            label="Producer Workload ID"
            hint="The Spiral Workload that runs your Collector. Separate multiple IDs with commas or spaces. You can add producers later."
          >
            <TextField
              mono
              value={producers}
              onChange={(event) => setProducers(event.target.value)}
              placeholder="work_…"
            />
          </Field>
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
          <p className="hint">
            Next, this guide shows the key commands and a Collector configuration filled in for this sink, then checks that
            data arrives.
          </p>
        </form>
      </Card>
    </section>
  );
}
