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
  Field,
  NativeSelect,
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
import { ExplorationVisibility, useScopedQuery } from "./queries.ts";
import { sinkPath, useWorkspaceRoute, type SinkView } from "./routes.ts";
import { ConsoleShell, Rail } from "./shell.tsx";
import { TracesExplorer } from "./traces.tsx";
import { LogsExplorer } from "./logs.tsx";
import { AlertsExplorer } from "./alerts.tsx";
import { LogResourceColumns } from "./log-resource-columns.tsx";
import type { LogCorrelationSelection } from "./log-correlation.ts";
import "./workspace.css";

const MetricsExplorer = lazy(() =>
  import("./metrics.tsx").then((module) => ({
    default: module.MetricsExplorer,
  })),
);

type Sink = Objects.O11ySink;

export function producerIds(text: string): string[] {
  const ids = [...new Set(text.split(/[\s,]+/).filter(Boolean))];
  if (ids.length > 64) throw new Error("Choose at most 64 producer Workloads.");
  if (ids.some((id) => !id.startsWith("work_") || id.length === 5))
    throw new Error("Each producer ID must start with work_.");
  return ids;
}
function sinkName(value: string): string {
  const name = value.trim();
  if (!name || new TextEncoder().encode(name).length > 256)
    throw new Error("Use a name between 1 and 256 UTF-8 bytes.");
  return name;
}
function useSave() {
  const scope = useSpiralQueryScope();
  const pending = useRef<AbortController | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  useEffect(() => () => pending.current?.abort(), []);
  const run = async (
    operation: (signal: AbortSignal) => Promise<Sink>,
    success: (sink: Sink) => void,
  ) => {
    pending.current?.abort();
    const controller = new AbortController();
    pending.current = controller;
    setBusy(true);
    setError(undefined);
    try {
      const result = await scope.run(
        () => operation(controller.signal),
        controller.signal,
      );
      if (!controller.signal.aborted) success(result);
    } catch (error) {
      if (!controller.signal.aborted) setError(errorMessage(error));
    } finally {
      if (!controller.signal.aborted) setBusy(false);
    }
  };
  return { busy, error, run };
}

export function SinkWorkspace({
  runtime,
  installationAccess,
  account,
  notices,
}: {
  runtime: BrowserRuntime;
  installationAccess: ReactNode;
  account?: ReactNode;
  notices?: ReactNode;
}) {
  const scope = useSpiralQueryScope();
  const cache = useQueryClient();
  const route = useWorkspaceRoute();
  const { state } = useLocation();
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
  const topbar = (
    <>
      {route.kind === "sink" ? (
        <label className="sink-switcher">
          <span className="sr-only">Sink</span>
          <NativeSelect
            value={hasActiveChoice ? activeId : ""}
            onChange={(event) => {
              const sinkId = event.currentTarget.value;
              if (sinkId) navigate(sinkPath(sinkId, route.view));
            }}
          >
            {!hasActiveChoice ? (
              <option value="" disabled>
                {selected.isPending ? "Loading sink…" : "Selected sink unavailable"}
              </option>
            ) : null}
            {choices.map((sink) => (
              <option key={sink.id} value={sink.id}>
                {sink.id === currentSink?.id ? currentSink.name : sink.name}
              </option>
            ))}
          </NativeSelect>
        </label>
      ) : (
        <span className="topbar-title">
          {route.kind === "setup" ? "New sink" : "Observability"}
        </span>
      )}
      {route.kind === "sink" && currentSink ? (
        <div className="topbar-meta">
          <Status tone={currentSink.lifecycle === "active" ? "ok" : "warn"}>
            {currentSink.lifecycle === "active" ? "Intake active" : "Intake suspended"}
          </Status>
          <code title="Spiral Project / branch">
            {currentSink.logsBinding.projectId} / {currentSink.logsBinding.branch}
          </code>
        </div>
      ) : null}
      {route.kind === "sink" && list.hasNextPage ? (
        <Button
          size="sm"
          variant="ghost"
          loading={list.isFetchingNextPage}
          onClick={() => void list.fetchNextPage()}
        >
          Load more sinks
        </Button>
      ) : null}
      <span className="topbar-grow" />
      {account}
    </>
  );
  const page = (children: ReactNode) => (
    <div className="console-page">{children}</div>
  );
  return (
    <ConsoleShell
      rail={
        <Rail
          sinkId={route.kind === "sink" && currentSink ? currentSink.id : undefined}
          current={
            route.kind === "sink"
              ? route.view
              : route.kind === "setup"
                ? "Setup"
                : undefined
          }
        />
      }
      topbar={topbar}
    >
      {notices ? <div className="console-notices">{notices}</div> : null}
      {route.kind === "sink" && currentSink ? (
        <SelectedSink
          key={currentSink.id}
          sink={currentSink}
          runtime={runtime}
          view={route.view}
          openCollector={state?.openCollector === true}
          installationAccess={installationAccess}
          onSaved={saved}
          onReload={() => void selected.refetch()}
        />
      ) : (
        page(
          <>
            {showInstallationAccess ? installationAccess : null}
            {route.kind !== "unknown" && list.isError ? (
              <Callout tone="error" title="Could not load sinks">
                <p>{errorMessage(list.error)}</p>
                <Button onClick={() => void list.refetch()}>Retry sink list</Button>
              </Callout>
            ) : null}
            {route.kind === "home" && list.isPending ? (
              <p role="status">Loading sinks…</p>
            ) : null}
            {route.kind === "setup" ? (
              <CreateSink
                runtime={runtime}
                onSaved={(sink) => {
                  saved(sink);
                  navigate(sinkPath(sink.id, "Manage"), {
                    replace: true,
                    state: { openCollector: true },
                  });
                }}
                onCancel={
                  setupOpenedFromSink || sinks.length > 0 ? cancelSetup : undefined
                }
              />
            ) : null}
            {route.kind === "sink" && selected.isPending ? (
              <p role="status">Loading sink…</p>
            ) : null}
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
          </>,
        )
      )}
    </ConsoleShell>
  );
}

function SelectedSink({
  sink,
  runtime,
  view,
  openCollector,
  installationAccess,
  onSaved,
  onReload,
}: {
  sink: Sink;
  runtime: BrowserRuntime;
  view: SinkView;
  openCollector: boolean;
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
    navigate(sinkPath(sink.id, "Manage"), {
      state: { openCollector: showCollector },
    });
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
            <Suspense fallback={<p role="status">Loading metric explorer…</p>}>
              <MetricsExplorer sink={sink} runtime={runtime} />
            </Suspense>
          ) : (
            <SignalSetup signal="Metrics" onManage={() => manage()} />
          )}
        </ExplorationPanel>
      ) : null}
      {view === "Manage" ? (
        <div className="console-page sink-management">
          <SinkDetails
            key={sink.revision}
            sink={sink}
            runtime={runtime}
            onSaved={onSaved}
            onReload={onReload}
            openCollector={openCollector}
          />
          <LogResourceColumns
            sink={sink}
            runtime={runtime}
            onRevisionSaved={onReload}
          />
          <AlertsExplorer sink={sink} runtime={runtime} />
          {installationAccess}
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

function CreateSink({
  runtime,
  onSaved,
  onCancel,
}: {
  runtime: BrowserRuntime;
  onSaved: (sink: Sink) => void;
  onCancel?: () => void;
}) {
  const [name, setName] = useState("");
  const [projectId, setProjectId] = useState<string>();
  const [producers, setProducers] = useState("");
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
    <section className="panel" aria-labelledby="create-sink-heading">
      <h2 id="create-sink-heading">Create a logs sink</h2>
      <p>A sink writes to one stable Table in your chosen Project.</p>
      <form className="stack-form" onSubmit={submit}>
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
        <Field
          label="Producer Workload ID"
          hint="Separate multiple IDs with commas or spaces. Manage credentials in Spiral Workloads."
        >
          <TextField
            mono
            value={producers}
            onChange={(event) => setProducers(event.target.value)}
            placeholder="work_…"
          />
        </Field>
        <p className="hint">
          You can leave producers empty and configure them later. No producer is
          admitted until its Workload ID is allowed.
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
    </section>
  );
}

function SinkDetails({
  sink,
  runtime,
  onSaved,
  onReload,
  openCollector,
}: {
  sink: Sink;
  runtime: BrowserRuntime;
  onSaved: (sink: Sink) => void;
  onReload: () => void;
  openCollector: boolean;
}) {
  const [showCollector, setShowCollector] = useState(openCollector);
  const [name, setName] = useState(sink.name);
  const [producers, setProducers] = useState(
    sink.allowedProducerIds.join(", "),
  );
  const [lifecycle, setLifecycle] = useState(sink.lifecycle);
  const [validation, setValidation] = useState<string>();
  const save = useSave();
  const enable = useSave();
  const enableMetrics = useSave();
  const editable =
    sink.lifecycle === "active" || sink.lifecycle === "suspended";
  const submit = (event: FormEvent) => {
    event.preventDefault();
    setValidation(undefined);
    try {
      const request: Objects.O11yUpdateSinkRequest = {
        expectedRevision: sink.revision,
        name: sinkName(name),
        allowedProducerIds: producerIds(producers),
        lifecycle,
      };
      void save.run(
        (signal) => runtime.api.updateSink(sink.id, request, { signal }),
        onSaved,
      );
    } catch (error) {
      setValidation(
        error instanceof Error ? error.message : "Check the sink fields.",
      );
    }
  };
  return (
    <section className="panel sink-details">
      <h2>Sink management</h2>
      <details
        open={showCollector}
        onToggle={(event) => setShowCollector(event.currentTarget.open)}
      >
        <summary>Collector setup</summary>
        <CollectorSetup
          sink={sink}
          origin={runtime.config.o11yOrigin}
          authUrl={runtime.config.authUrl}
        />
      </details>
      <h3>Signal destinations</h3>
      <p className="destination">
        {sink.logsBinding.projectId} <span aria-hidden="true">/</span>{" "}
        {sink.logsBinding.branch} <span aria-hidden="true">/</span>{" "}
        {sink.logsBinding.path}
      </p>
      {sink.traces ? (
        <p className="destination">Spans: {sink.traces.binding.path}</p>
      ) : editable ? (
        <div className="inline-actions">
          <Button
            loading={enable.busy}
            onClick={() =>
              void enable.run(
                (signal) =>
                  runtime.api.enableTraces(
                    sink.id,
                    { expectedRevision: sink.revision },
                    { signal },
                  ),
                onSaved,
              )
            }
          >
            Enable traces
          </Button>
          <span className="hint">
            Adds a stable spans Table in this Project.
          </span>
        </div>
      ) : null}
      {enable.error ? (
        <Callout tone="error" title="Could not enable traces">
          <p>{enable.error}</p>
          <Button onClick={onReload}>Reload sink</Button>
        </Callout>
      ) : null}
      {sink.metrics ? (
        <p className="destination">
          Metric points: {sink.metrics.binding.path}
        </p>
      ) : editable ? (
        <div className="inline-actions">
          <Button
            loading={enableMetrics.busy}
            onClick={() =>
              void enableMetrics.run(
                (signal) =>
                  runtime.api.enableMetrics(
                    sink.id,
                    { expectedRevision: sink.revision },
                    { signal },
                  ),
                onSaved,
              )
            }
          >
            Enable metrics
          </Button>
          <span className="hint">
            Adds a stable raw-points Table in this Project.
          </span>
        </div>
      ) : null}
      {enableMetrics.error ? (
        <Callout tone="error" title="Could not enable metrics">
          <p>{enableMetrics.error}</p>
          <Button onClick={onReload}>Reload sink</Button>
        </Callout>
      ) : null}
      {editable ? (
        <details>
          <summary>Sink settings</summary>
          <form className="stack-form" onSubmit={submit}>
            <Field label="Sink name">
              <TextField
                value={name}
                onChange={(event) => setName(event.target.value)}
                required
              />
            </Field>
            <Field
              label="Producer Workload ID"
              hint="Separate multiple IDs with commas or spaces."
            >
              <TextField
                mono
                value={producers}
                onChange={(event) => setProducers(event.target.value)}
              />
            </Field>
            <Field label="Intake state">
              <NativeSelect
                value={lifecycle}
                onChange={(event) => setLifecycle(event.target.value)}
              >
                <option value="active">Active</option>
                <option value="suspended">Suspended</option>
              </NativeSelect>
            </Field>
            <p className="hint">
              Suspending stops new intake. Existing logs stay in the Project.
            </p>
            {validation || save.error ? (
              <Callout tone="error" title="Could not update sink">
                <p>{validation ?? save.error}</p>
                {save.error ? (
                  <Button onClick={onReload}>Reload sink</Button>
                ) : null}
              </Callout>
            ) : null}
            <Button type="submit" loading={save.busy}>
              Save settings
            </Button>
          </form>
        </details>
      ) : null}
    </section>
  );
}
function CollectorSetup({
  sink,
  origin,
  authUrl,
}: {
  sink: Sink;
  origin: string;
  authUrl: string;
}) {
  const [copyStatus, setCopyStatus] = useState<string>();
  if (!origin.startsWith("https://")) {
    return (
      <Callout tone="info" title="Set a public ingest address">
        <p>
          This deployment needs its public HTTPS ingest address configured
          before Collector setup is available. Sign-in and exploration can
          continue over HTTP.
        </p>
      </Callout>
    );
  }
  const sinkUrl = `${origin}/sinks/${sink.id}`;
  const tokenUrl = `${authUrl}/oauth/token`;
  const producer =
    sink.allowedProducerIds.length === 1 ? sink.allowedProducerIds[0] : undefined;
  const config = `extensions:
  oauth2client/spiral:
    token_url: ${JSON.stringify(tokenUrl)}
    grant_type: urn:ietf:params:oauth:grant-type:jwt-bearer
    client_id: ${JSON.stringify(producer ?? "${env:SPIRAL_WORKLOAD_ID}")}
    client_certificate_key_file: /etc/otelcol/collector.pem
    client_certificate_key_id: "\${env:SPIRAL_WORKLOAD_KEY_ID}"
    audience: ${JSON.stringify(tokenUrl)}
    expiry_buffer: 10s
    endpoint_params:
      resource: [${JSON.stringify(sinkUrl)}]
receivers:
  otlp:
    protocols:
      grpc:
        endpoint: 127.0.0.1:4317
      http:
        endpoint: 127.0.0.1:4318
exporters:
  otlp_http/o11y:
    endpoint: ${JSON.stringify(sinkUrl)}
    compression: none
    auth:
      authenticator: oauth2client/spiral
    sending_queue:
      enabled: false
service:
  extensions: [oauth2client/spiral]
  pipelines:
    logs:
      receivers: [otlp]
      exporters: [otlp_http/o11y]
${
  sink.traces
    ? `    traces:
      receivers: [otlp]
      exporters: [otlp_http/o11y]
`
    : ""
}${
    sink.metrics
      ? `    metrics:
      receivers: [otlp]
      exporters: [otlp_http/o11y]
`
      : ""
  }`;
  return (
    <div className="collector-setup">
      <ol>
        <li>
          {producer ? (
            <>Use the allowed producer Workload <code>{producer}</code>.</>
          ) : (
            <>
              Choose a Workload and make sure its ID is allowed on this sink.
              Set <code>SPIRAL_WORKLOAD_ID</code> to that ID in the Collector
              environment.
            </>
          )}
          {" "}Add <code>{sinkUrl}</code> to its audiences in Spiral.
        </li>
        <li>
          Register an RSA public key on the Workload. Mount its private PEM
          read-only at <code>/etc/otelcol/collector.pem</code> and set{" "}
          <code>SPIRAL_WORKLOAD_KEY_ID</code> to the registered key ID.
        </li>
        <li>
          Run OpenTelemetry Collector Contrib 0.165.0 with this configuration.
          The Collector signs a JWT to obtain and refresh its Spiral token for
          this sink.
        </li>
      </ol>
      <pre tabIndex={0}>
        <code>{config}</code>
      </pre>
      <div className="inline-actions">
        <Button
          onClick={() => {
            void (async () => {
              try {
                await navigator.clipboard.writeText(config);
                setCopyStatus("Configuration copied.");
              } catch {
                setCopyStatus(
                  "Clipboard unavailable. Select and copy the configuration above.",
                );
              }
            })();
          }}
        >
          Copy Collector configuration
        </Button>
        <span role="status">{copyStatus}</span>
      </div>
      <p className="hint">
        Keep your existing qualified retry and persistent-queue policy for
        outage and restart tolerance. See the{" "}
        <a
          className="sp-link"
          href="https://github.com/spiraldb/o11y.spiral.build/blob/feat/installed-observability/deploy/local/collector-qualification.md"
          target="_blank"
          rel="noopener noreferrer"
        >
          Collector persistent-queue reference
        </a>
        .
      </p>
      <p className="hint">
        Follow the{" "}
        <a
          className="sp-link"
          href="https://github.com/spiraldb/o11y.spiral.build/blob/feat/installed-observability/docs/collector-credentials.md"
          target="_blank"
          rel="noopener noreferrer"
        >
          Collector authentication guide
        </a>{" "}
        before starting the Collector. This sink accepts OTLP HTTP Protobuf logs
        {sink.traces ? ", traces" : ""}
        {sink.metrics ? " and metrics" : ""}; the Collector can receive SDK
        traffic over HTTP or gRPC.
      </p>
    </div>
  );
}
