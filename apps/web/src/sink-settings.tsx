import { useState, type FormEvent, type ReactNode } from "react";
import { Link } from "react-router";
import type { Objects } from "@o11y/api";
import {
  Button,
  Callout,
  Field,
  NativeSelect,
  SegmentedControl,
  Status,
  TextField,
} from "@spiraldb/react/controls";

import { useSinkQueries } from "./sink-queries.ts";
import type { BrowserRuntime } from "./auth.ts";
import { errorMessage } from "./errors.ts";
import { useScopedQuery } from "./queries.ts";
import { AlertsExplorer } from "./alerts.tsx";
import { IngestSetup } from "./ingest-setup.tsx";
import { LogResourceColumns } from "./log-resource-columns.tsx";
import { sinkPath, type SettingsSection as SettingsPageId } from "./routes.ts";
import { producerIds, sinkName, useSave } from "./sink-save.ts";
import "./sink-settings.css";

type Sink = Objects.O11ySink;
type Signal = "Logs" | "Traces" | "Metrics";

const COLLECTOR_IMAGE = "otel/opentelemetry-collector-contrib:0.165.0";
const KEY_GUIDE =
  "https://docs.spiraldb.com/docs/services/workloads/private-keys";

/** A titled settings section: its title and description sit above its controls. */
export function SettingsSection({
  id,
  title,
  description,
  children,
}: {
  id?: string;
  title: string;
  description: ReactNode;
  children: ReactNode;
}) {
  return (
    <section className="settings-section" id={id} aria-labelledby={`${id ?? title}-title`}>
      <div className="settings-section-intro">
        <h3 id={`${id ?? title}-title`}>{title}</h3>
        <p>{description}</p>
      </div>
      <div className="settings-section-body">{children}</div>
    </section>
  );
}

export function CopyButton({
  text,
  label,
  copied = "Copied.",
}: {
  text: string;
  label: string;
  copied?: string;
}) {
  const [status, setStatus] = useState<string>();
  return (
    <span className="copy-action">
      <Button
        size="sm"
        onClick={() => {
          void (async () => {
            try {
              await navigator.clipboard.writeText(text);
              setStatus(copied);
            } catch {
              setStatus("Clipboard unavailable. Select and copy the text.");
            }
          })();
        }}
      >
        {label}
      </Button>
      <span role="status">{status}</span>
    </span>
  );
}

const SECTIONS: {
  id: SettingsPageId;
  label: string;
  title: string;
  description: string;
}[] = [
  {
    id: "general",
    label: "General",
    title: "General",
    description: "Where each signal is stored, who may send to this sink, and whether it accepts data.",
  },
  {
    id: "collector",
    label: "Collector",
    title: "Collector setup",
    description: "Send telemetry to this sink from a stock OpenTelemetry Collector.",
  },
  {
    id: "columns",
    label: "Resource columns",
    title: "Resource string columns",
    description: "Add a native string column from an exact resource attribute key. This applies to future accepted requests; existing data is not backfilled.",
  },
  {
    id: "alerts",
    label: "Alerts",
    title: "Metric alerts",
    description: "Save a PromQL vector condition and inspect its evaluation state. Notifications are not available yet; no messages are sent.",
  },
];

export function IntakeStatus({ sink }: { sink: Sink }) {
  if (sink.lifecycle !== "active")
    return <Status tone="warn">{sink.lifecycle === "suspended" ? "Intake suspended" : sink.lifecycle}</Status>;
  if (!sink.allowedProducerIds.length) return <Status tone="warn">No Workload allowed</Status>;
  return <Status tone="ok">Intake active</Status>;
}

/**
 * A sink's Settings: a section list beside one sub-page, each with its own address, as in
 * Studio's settings. General holds the sink's destinations, producers and intake state.
 */
export function SinkSettings({
  sink,
  runtime,
  section,
  installationAccess,
  onSaved,
  onReload,
}: {
  sink: Sink;
  runtime: BrowserRuntime;
  section: SettingsPageId;
  installationAccess?: ReactNode;
  onSaved: (sink: Sink) => void;
  onReload: () => void;
}) {
  const editable =
    sink.lifecycle === "active" || sink.lifecycle === "suspended";
  const current = SECTIONS.find((item) => item.id === section) ?? SECTIONS[0];
  return (
    <div className="settings-layout">
      <nav className="settings-nav" aria-label="Settings sections">
        <div className="settings-nav-sink">
          <strong>{sink.name}</strong>
          <IntakeStatus sink={sink} />
        </div>
        {SECTIONS.map((item) => (
          <Link
            key={item.id}
            to={sinkPath(sink.id, "Manage", item.id)}
            aria-current={item.id === current.id ? "page" : undefined}
          >
            {item.label}
          </Link>
        ))}
      </nav>
      <div className="settings-content">
        <header className="settings-page-header">
          <h2>{current.title}</h2>
          <p>{current.description}</p>
        </header>
        {current.id === "general" ? (
          <>
            <Destinations
              sink={sink}
              runtime={runtime}
              editable={editable}
              onSaved={onSaved}
              onReload={onReload}
            />
            <SettingsSection
              id="ingest"
              title="Ingest"
              description="Review publication and compaction schedules for these Tables in Studio."
            >
              <IngestSetup sink={sink} runtime={runtime} editable={editable} />
            </SettingsSection>
            {editable ? (
              <GeneralSettings
                key={sink.revision}
                sink={sink}
                runtime={runtime}
                onSaved={onSaved}
                onReload={onReload}
              />
            ) : null}
            {installationAccess}
          </>
        ) : current.id === "collector" ? (
          <CollectorSetup
            sink={sink}
            runtime={runtime}
            editable={editable}
            onSaved={onSaved}
            onReload={onReload}
          />
        ) : current.id === "columns" ? (
          <LogResourceColumns
            sink={sink}
            runtime={runtime}
            onRevisionSaved={onReload}
          />
        ) : (
          <AlertsExplorer sink={sink} runtime={runtime} />
        )}
      </div>
    </div>
  );
}

function Destinations({
  sink,
  runtime,
  editable,
  onSaved,
  onReload,
}: {
  sink: Sink;
  runtime: BrowserRuntime;
  editable: boolean;
  onSaved: (sink: Sink) => void;
  onReload: () => void;
}) {
  const metrics = useSave();
  const binding = sink.logsBinding;
  const row = (
    signal: Signal,
    path: string | undefined,
    note: string,
    action?: ReactNode,
  ) => (
    <li className="settings-list-item">
      <div className="settings-list-main">
        <strong>{signal}</strong>
        {path ? (
          <span>
            <code>
              {binding.projectId} / {path}
            </code>{" "}
            on branch <code>{binding.branch}</code>
          </span>
        ) : (
          <span>{note}</span>
        )}
      </div>
      <div className="settings-list-action">
        {action ?? (path ? <span className="muted">{note}</span> : null)}
      </div>
    </li>
  );
  const enableMetrics = editable && !sink.metrics ? (
    <Button
      size="sm"
      loading={metrics.busy}
      onClick={() =>
        void metrics.run(
          (signal) => runtime.api.enableMetrics(sink.id, { expectedRevision: sink.revision }, { signal }),
          onSaved,
        )
      }
    >
      Enable metrics
    </Button>
  ) : undefined;
  return (
    <SettingsSection
      id="destinations"
      title="Destinations"
      description="One stable Table per signal in your Project."
    >
      <ul className="settings-list" aria-label="Signal destinations">
        {row("Logs", binding.path, "Always enabled")}
        {sink.traces ? row("Traces", sink.traces.binding.path, "Linked to logs by trace ID") : null}
        {row(
          "Metrics",
          sink.metrics?.binding.path,
          sink.metrics
            ? "Available in Metrics"
            : editable
              ? "Not enabled. Adds a stable raw-points Table in this Project."
              : "Not enabled",
          enableMetrics,
        )}
      </ul>
      {metrics.error ? (
        <Callout tone="error" title="Could not enable metrics">
          <p>{metrics.error}</p>
          <Button onClick={onReload}>Reload sink</Button>
        </Callout>
      ) : null}
      <p className="hint">
        After enabling a signal, copy the Collector configuration again so its
        pipeline is included.
      </p>
    </SettingsSection>
  );
}

function GeneralSettings({
  sink,
  runtime,
  onSaved,
  onReload,
}: {
  sink: Sink;
  runtime: BrowserRuntime;
  onSaved: (sink: Sink) => void;
  onReload: () => void;
}) {
  const [name, setName] = useState(sink.name);
  const [producers, setProducers] = useState(
    sink.allowedProducerIds.join(", "),
  );
  const [lifecycle, setLifecycle] = useState(sink.lifecycle);
  const [validation, setValidation] = useState<string>();
  const save = useSave();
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
    <SettingsSection
      id="sink-settings"
      title="Sink settings"
      description="Producers are Workloads allowed to send to this sink. They cannot query data. Suspending stops new intake; stored data stays in the Project."
    >
      <form className="settings-form" onSubmit={submit}>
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
            placeholder="work_…"
          />
        </Field>
        <Field
          label="Intake state"
          hint="Collectors are refused while intake is suspended."
        >
          <NativeSelect
            value={lifecycle}
            onChange={(event) => setLifecycle(event.target.value)}
          >
            <option value="active">Active</option>
            <option value="suspended">Suspended</option>
          </NativeSelect>
        </Field>
        {validation || save.error ? (
          <Callout tone="error" title="Could not update sink">
            <p>{validation ?? save.error}</p>
            {save.error ? <Button onClick={onReload}>Reload sink</Button> : null}
          </Callout>
        ) : null}
        <div>
          <Button type="submit" variant="primary" loading={save.busy}>
            Save settings
          </Button>
        </div>
      </form>
    </SettingsSection>
  );
}

export function collectorConfig(
  sink: Sink,
  sinkUrl: string,
  authUrl: string,
  appAudience: string,
) {
  const producer =
    sink.allowedProducerIds.length === 1 ? sink.allowedProducerIds[0] : undefined;
  return `extensions:
  oauth2client/spiral:
    token_url: ${JSON.stringify(`${authUrl}/oauth/token`)}
    grant_type: urn:ietf:params:oauth:grant-type:jwt-bearer
    client_id: ${JSON.stringify(producer ?? "${env:SPIRAL_WORKLOAD_ID}")}
    client_certificate_key_file: /etc/otelcol/collector.pem
    client_certificate_key_id: "\${env:SPIRAL_WORKLOAD_KEY_ID}"
    audience: ${JSON.stringify(authUrl)}
    expiry_buffer: 10s
    endpoint_params:
      resource: [${JSON.stringify(appAudience)}]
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
}

const setupSteps = [
  ["create", "Create sink"],
  ["connect", "Connect Collector"],
  ["verify", "Verify data"],
] as const;

export function SetupProgress({ step }: { step: (typeof setupSteps)[number][0] }) {
  return (
    <ol className="setup-progress" aria-label="Setup steps">
      {setupSteps.map(([key, label], index) => (
        <li key={key} aria-current={key === step ? "step" : undefined}>
          <span aria-hidden="true">{index + 1}</span>
          {label}
        </li>
      ))}
    </ol>
  );
}

type SetupProps = {
  sink: Sink;
  runtime: BrowserRuntime;
  editable: boolean;
  onSaved: (sink: Sink) => void;
  onReload: () => void;
};

function AllowCollector({ sink, runtime, editable, onSaved, onReload }: SetupProps) {
  const [workload, setWorkload] = useState("");
  const [validation, setValidation] = useState<string>();
  const save = useSave();
  if (!editable) return <p>Intake settings are read-only.</p>;
  return (
    <form
      className="settings-form"
      onSubmit={(event) => {
        event.preventDefault();
        if (!workload.trim() || save.busy) return;
        try {
          const allowedProducerIds = producerIds(workload);
          if (allowedProducerIds.length !== 1) throw new Error("Enter one Workload ID.");
          setValidation(undefined);
          void save.run(
            (signal) => runtime.api.updateSink(sink.id, {
              name: sink.name,
              lifecycle: sink.lifecycle,
              expectedRevision: sink.revision,
              allowedProducerIds,
            }, { signal }),
            onSaved,
          );
        } catch (error) {
          setValidation(error instanceof Error ? error.message : "Check the Workload ID.");
        }
      }}
    >
      <Field label="Collector Workload ID" hint="Create a dedicated Workload in Spiral and paste its ID here.">
        <TextField mono value={workload} placeholder="work_…" required
          onChange={(event) => setWorkload(event.target.value)} />
      </Field>
      {validation || save.error ? (
        <Callout tone="error" title="Could not allow Collector">
          {validation ?? save.error}
          {save.error ? <Button type="button" onClick={onReload}>Reload sink</Button> : null}
        </Callout>
      ) : null}
      <div>
        <Button type="submit" disabled={!workload.trim()} loading={save.busy}>Allow Collector</Button>
      </div>
    </form>
  );
}

type ConfigTab = "yaml" | "docker" | "kubernetes" | "agent";

function CollectorSetup(props: SetupProps) {
  const { sink, runtime, editable } = props;
  const { o11yOrigin: origin, authUrl, appAudience } = runtime.config;
  const [tab, setTab] = useState<ConfigTab>("yaml");
  const [verify, setVerify] = useState(false);
  if (verify) {
    return (
      <>
        <SetupProgress step="verify" />
        <SettingsSection title="Check for recent telemetry" description="Publication can take a minute or more with scheduled ingest.">
          <DataArrival sink={sink} runtime={runtime} />
          <div><Button variant="ghost" onClick={() => setVerify(false)}>Back to connection</Button></div>
        </SettingsSection>
      </>
    );
  }
  if (!origin.startsWith("https://")) {
    return (
      <div className="collector-setup">
        <Callout tone="info" title="Set a public ingest address">
          <p>
            This deployment needs its public HTTPS ingest address configured
            before Collector setup is available. Sign-in and exploration can
            continue over HTTP.
          </p>
        </Callout>
      </div>
    );
  }
  const sinkUrl = `${origin}/sinks/${sink.id}`;
  const producer =
    sink.allowedProducerIds.length === 1 ? sink.allowedProducerIds[0] : undefined;
  const signals = [
    "logs",
    ...(sink.traces ? ["traces"] : []),
    ...(sink.metrics ? ["metrics"] : []),
  ];
  const config = collectorConfig(sink, sinkUrl, authUrl, appAudience);
  const keygen = `openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:3072 -out collector.pem
openssl pkey -in collector.pem -pubout -out collector.pub`;
  const workloadEnv = producer ? "" : "\n  -e SPIRAL_WORKLOAD_ID=<allowed Workload ID> \\";
  const docker = `# Inside a container, set the collector.yaml OTLP receiver endpoints to
# 0.0.0.0:4317 and 0.0.0.0:4318; the published ports stay on localhost.
docker run --rm -p 127.0.0.1:4317:4317 -p 127.0.0.1:4318:4318 \\
  -e SPIRAL_WORKLOAD_KEY_ID=<key ID from step 2> \\${workloadEnv}
  -v "$PWD/collector.pem:/etc/otelcol/collector.pem:ro" \\
  -v "$PWD/collector.yaml:/etc/otelcol-contrib/config.yaml:ro" \\
  ${COLLECTOR_IMAGE}`;
  const kubernetes = `kubectl create secret generic spiral-collector \\
  --from-file=collector.pem \\
  --from-literal=SPIRAL_WORKLOAD_KEY_ID=<key ID from step 2>${producer ? "" : " \\\n  --from-literal=SPIRAL_WORKLOAD_ID=<allowed Workload ID>"}
kubectl create configmap spiral-collector-config \\
  --from-file=config.yaml=collector.yaml
# Run ${COLLECTOR_IMAGE} with the ConfigMap at
# /etc/otelcol-contrib/config.yaml, collector.pem from the Secret mounted
# read-only at /etc/otelcol/collector.pem, and the Secret's literals as env.`;
  const prompt = `Instrument this application with the standard OpenTelemetry SDK for ${signals.join(", ")}.
Send OTLP/HTTP to a local Collector at http://127.0.0.1:4318. Preserve existing exporters.
Use the following OpenTelemetry Collector Contrib 0.165.0 configuration for local testing.
Keep the Workload private key outside the repository. Ask me to mount it and set the required
environment variables myself. Never print, copy or commit credentials. Show me how to send
a recognizable test record and check the Collector output.

${config}`;
  const shown = { yaml: config, docker, kubernetes, agent: prompt }[tab];
  return (
    <div className="collector-setup">
      <SetupProgress step="connect" />
      <SettingsSection
        title="How your data reaches main"
        description="Approve one-minute publication and hourly compaction in Spiral. Until then, writes stay direct."
      >
        <IngestSetup sink={sink} runtime={runtime} editable={editable} />
      </SettingsSection>
      <ol className="setup-steps">
        <li>
          <h4>Connect a Spiral Workload</h4>
          {sink.allowedProducerIds.length ? (
            <p>
              Allowed producer{" "}
              {sink.allowedProducerIds.length === 1 ? "Workload" : "Workloads"}:{" "}
              {sink.allowedProducerIds.map((id, index) => (
                <span key={id}>
                  {index ? ", " : ""}
                  <code>{id}</code>
                </span>
              ))}
              . Change this under{" "}
              <Link className="sp-link" to={sinkPath(sink.id, "Manage")}>
                General
              </Link>
              .
            </p>
          ) : (
            <AllowCollector {...props} />
          )}
        </li>
        <li>
          <h4>Register a key</h4>
          <p>
            Make an RSA key pair without a passphrase. Keep{" "}
            <code>collector.pem</code> secret and register{" "}
            <code>collector.pub</code> on the Workload; note its key ID. See{" "}
            <a
              className="sp-link"
              href={KEY_GUIDE}
              target="_blank"
              rel="noopener noreferrer"
            >
              Spiral's Workload key guide
            </a>
            .
          </p>
          <pre className="setup-code" tabIndex={0}>
            <code>{keygen}</code>
          </pre>
          <CopyButton text={keygen} label="Copy key commands" />
        </li>
        <li>
          <h4>Configure the Collector</h4>
          <p>
            Save the YAML as <code>collector.yaml</code> for OpenTelemetry
            Collector Contrib 0.165.0.
          </p>
          <dl className="setup-facts">
            <dt>Endpoint</dt>
            <dd>
              <code>{sinkUrl}</code>
            </dd>
            <dt>Workload</dt>
            <dd>
              {producer ? (
                <code>{producer}</code>
              ) : (
                <>
                  Set <code>SPIRAL_WORKLOAD_ID</code> to an allowed Workload ID
                </>
              )}
            </dd>
            <dt>Key ID</dt>
            <dd>
              Set <code>SPIRAL_WORKLOAD_KEY_ID</code> to the registered key ID
            </dd>
            <dt>Protocol</dt>
            <dd>OTLP/HTTP protobuf · {signals.join(", ")}</dd>
          </dl>
          <SegmentedControl
            className="setup-format"
            label="Configuration format"
            size="sm"
            value={tab}
            onValueChange={setTab}
            options={[
              { value: "agent", label: "Coding agent" },
              { value: "yaml", label: "YAML" },
              { value: "docker", label: "Docker" },
              { value: "kubernetes", label: "K8s" },
            ]}
          />
          <pre className="setup-code collector-config" tabIndex={0}>
            <code>{shown}</code>
          </pre>
          <CopyButton
            key={tab}
            text={shown}
            label={
              tab === "agent"
                ? "Copy setup prompt"
                : tab === "yaml"
                  ? "Copy Collector configuration"
                  : tab === "docker"
                    ? "Copy Docker command"
                    : "Copy Kubernetes commands"
            }
            copied={tab === "yaml" ? "Configuration copied." : "Copied."}
          />
          <p className="hint">
            This quickstart disables the sending queue. For production, configure a
            bounded persistent queue and retries. A timeout can result in duplicate
            records. See the{" "}
            <a
              className="sp-link"
              href="https://github.com/spiraldb/o11y.spiral.build/blob/develop/deploy/local/collector-qualification.md"
              target="_blank"
              rel="noopener noreferrer"
            >
              Collector persistent-queue reference
            </a>{" "}
            and the{" "}
            <a
              className="sp-link"
              href="https://github.com/spiraldb/o11y.spiral.build/blob/develop/docs/collector-credentials.md"
              target="_blank"
              rel="noopener noreferrer"
            >
              Collector authentication guide
            </a>
            .
          </p>
        </li>
      </ol>
      <Button variant="primary" onClick={() => setVerify(true)}>Verify data</Button>
    </div>
  );
}

const CHECK_EVERY_MS = 5_000;
const CHECK_FOR_MS = 10 * 60_000;
const LOOKBACK_NS = 15n * 60n * 1_000_000_000n;

function lookback() {
  const end = BigInt(Date.now()) * 1_000_000n;
  return {
    startTimeUnixNano: (end - LOOKBACK_NS).toString(),
    endTimeUnixNano: end.toString(),
  };
}

const APP_SINK_EXPIRED =
  "No data after 10 minutes. Check the Collector logs, the Workload key ID, and that this sink allows the Workload.";

/** Explicit, bounded polling: each enabled signal is checked until data appears or ten minutes pass. */
export function DataArrival({
  sink,
  runtime,
  viewPath = (view) => sinkPath(sink.id, view),
  expired = APP_SINK_EXPIRED,
}: {
  sink: Sink;
  runtime: BrowserRuntime;
  /** Where each signal's view is. */
  viewPath?: (view: Signal) => string;
  /** What to check when nothing arrived in time. */
  expired?: string;
}) {
  const queries = useSinkQueries(runtime);
  const [started, setStarted] = useState(Date.now);
  return (
    <div className="data-arrival">
      <p>
        Send some traffic through your Collector. Each signal is
        checked every few seconds for records with a time in the last 15
        minutes, for up to 10 minutes.
      </p>
      <ul>
        <ArrivalRow
          signal="Logs"
          sink={sink}
          started={started}
          href={viewPath("Logs")}
          expired={expired}
          check={async (signal) =>
            (await queries.searchLogs(sink.id, { ...lookback(), limit: 1 }, { signal }))
              .rows.length > 0
          }
        />
        {sink.traces ? (
          <ArrivalRow
            signal="Traces"
            sink={sink}
            started={started}
            href={viewPath("Traces")}
            expired={expired}
            check={async (signal) =>
              (
                await queries.searchTraces(
                  sink.id,
                  { ...lookback(), limit: 1 },
                  { signal },
                )
              ).spans.length > 0
            }
          />
        ) : null}
        {sink.metrics ? (
          <ArrivalRow
            signal="Metrics"
            sink={sink}
            started={started}
            href={viewPath("Metrics")}
            expired={expired}
            hint="Collectors often export metrics every 60 seconds."
            check={async (signal) =>
              (
                await queries.discoverMetricNames(
                  sink.id,
                  { ...lookback(), limit: 1 },
                  { signal },
                )
              ).names.length > 0
            }
          />
        ) : null}
      </ul>
      <Button size="sm" onClick={() => setStarted(Date.now())}>
        Check again
      </Button>
    </div>
  );
}

function ArrivalRow({
  signal,
  sink,
  started,
  href,
  expired: expiredText,
  hint,
  check,
}: {
  signal: Signal;
  sink: Sink;
  started: number;
  href: string;
  expired: string;
  hint?: string;
  check: (signal: AbortSignal) => Promise<boolean>;
}) {
  const expired = Date.now() - started > CHECK_FOR_MS;
  const result = useScopedQuery(
    ["arrival", sink.id, signal, started],
    check,
    true,
    {
      retry: false,
      refetchOnWindowFocus: false,
      refetchOnReconnect: false,
      gcTime: 0,
    },
    (found) =>
      found || Date.now() - started > CHECK_FOR_MS
        ? false
        : CHECK_EVERY_MS,
  );
  const found = result.data === true;
  // Each poll updates this timestamp, re-rendering so expiry shows promptly.
  void result.dataUpdatedAt;
  return (
    <li className="arrival-row" data-found={found || undefined}>
      <span className="arrival-mark" aria-hidden="true">
        {found ? "✓" : "·"}
      </span>
      <strong>{signal}</strong>
      <span className="arrival-status">
        {found
          ? "Recent data found"
          : result.isError
            ? `Could not check: ${errorMessage(result.error)}`
            : expired
              ? expiredText
              : `Waiting for the first record…${hint ? ` ${hint}` : ""}`}
      </span>
      {found ? (
        <Link className="sp-link" to={href}>
          Open in {signal}
        </Link>
      ) : null}
    </li>
  );
}
