import { useCallback, useEffect, useState, type FormEvent, type ReactNode } from "react";
import { useLocation } from "react-router";
import type { Objects } from "@o11y/api";
import {
  Button,
  Callout,
  Card,
  Field,
  NativeSelect,
  SegmentedControl,
  TextField,
} from "@spiraldb/react/controls";
import { useInstallation } from "@spiraldb/react/spiral";
import { useSpiralApp } from "@spiraldb/appkit";

import type { BrowserRuntime } from "./auth.ts";
import {
  collectorSetup,
  privateKeyConfig,
  suggestion,
  trustRequirements,
  type CollectorLocation,
} from "./collector-config.ts";
import { errorMessage } from "./errors.ts";
import { useScopedQuery } from "./queries.ts";
import { projectSinkPath } from "./routes.ts";
import {
  PROJECT_SINK_REVISION,
  projectSinkKey,
  projectSinkTable,
} from "./browser-query/directories.ts";
import { ProjectResourceColumns } from "./project-resource-columns.tsx";
import { SinkQueries } from "./sink-queries.ts";
import { CopyButton, DataArrival, SetupProgress } from "./sink-settings.tsx";
import { sinkName, useSave } from "./sink-save.ts";

type SetupRequest = Objects.O11ySinkSetupRequest;
type Producer = Objects.O11ySinkProducer;
type SinkAddress = Objects.O11yProjectSinkAddress;
/** How a request ended other than by completing. */
type Ending = Exclude<Objects.O11ySinkSetupOutcome, { type: "completed" }>;

const COLLECTOR_IMAGE = "otel/opentelemetry-collector-contrib:0.165.0";
const CREDENTIALS_GUIDE =
  "https://github.com/spiraldb/o11y.spiral.build/blob/develop/docs/collector-credentials.md";
const PRIVATE_KEY_GUIDE = `${CREDENTIALS_GUIDE}#a-private-key-instead`;

/**
 * A tab's pending Studio request. Studio returns to /setup with `state` and `request_id`; only
 * a matching draft resumes, and the app replays its own request to read the outcome.
 */
type Draft = { attempt: string; requestId: string; request: SetupRequest };

export function draftKey(
  userId: string | undefined,
  organizationId: string | undefined,
  installationId: string,
) {
  return JSON.stringify(["o11y-project-sink", userId, organizationId, installationId]);
}

/** A callback can resume this tab's draft, never supply the sink or the result. */
export function matchingDraft(storageKey: string, search: string): Draft | undefined {
  const params = new URLSearchParams(search);
  if (!params.has("request_id") || !params.has("state")) return;
  try {
    const draft = JSON.parse(sessionStorage.getItem(storageKey) ?? "null");
    if (
      draft &&
      typeof draft.request === "object" &&
      draft.attempt === params.get("state") &&
      draft.requestId === params.get("request_id")
    )
      return draft;
  } catch {
    // A fresh choice is required if the browser cleared its tab storage.
  }
}

function saveDraft(storageKey: string, draft: Draft): boolean {
  try {
    sessionStorage.setItem(storageKey, JSON.stringify(draft));
    return true;
  } catch {
    return false;
  }
}

/**
 * New-sink setup: say where the Collector runs, then approve one Studio request that creates or
 * picks the Project and creates the sink's Tables and the producer Workload. o11y names the sink.
 */
export function ProjectSinkSetup({
  runtime,
  installationAccess,
  onCancel,
}: {
  runtime: BrowserRuntime;
  installationAccess: ReactNode;
  onCancel?: () => void;
}) {
  const installation = useInstallation();
  const active = installation.data?.installation;
  const { session } = useSpiralApp();
  const { search } = useLocation();
  if (installation.isPending) return <p role="status">Checking installation…</p>;
  if (installation.isError || active?.status !== "active" || session.status !== "signed-in")
    return installationAccess;
  const key = draftKey(session.user.id, session.organization.id, active.id);
  return (
    <SetupFlow
      key={key + search}
      storageKey={key}
      search={search}
      runtime={runtime}
      installationAccess={installationAccess}
      onCancel={onCancel}
    />
  );
}

/** A Project sink as the views read a sink. Its ID is its `projectSinkKey`. */
export function projectSinkAsSink(sink: Objects.O11yProjectSink): Objects.O11ySink {
  const binding = (signal: "logs" | "traces" | "metrics") => ({
    projectId: sink.projectId,
    branch: "main",
    path: projectSinkTable(signal, sink.tag),
  });
  return {
    id: projectSinkKey(sink),
    name: sink.name,
    revision: PROJECT_SINK_REVISION,
    lifecycle: "active",
    logsBinding: binding("logs"),
    logsTableId: sink.logsTableId,
    traces: sink.tracesTableId ? { binding: binding("traces"), tableId: sink.tracesTableId } : null,
    metrics: sink.metricsTableId
      ? { binding: binding("metrics"), tableId: sink.metricsTableId }
      : null,
    // The producer Workload is the Project's own; the app records none.
    allowedProducerIds: [],
  };
}

const PROJECT_SINK_EXPIRED =
  "No data after 10 minutes. Check the Collector’s log for 401 or 403 responses, and that its token carries what the Workload trusts.";

/** Bounded checks for recent data in each of a Project sink's Tables, read in the browser. */
export function ProjectSinkArrivals({
  runtime,
  sink,
}: {
  runtime: BrowserRuntime;
  sink: Objects.O11yProjectSink;
}) {
  return (
    <SinkQueries.Provider value={runtime.projectQueries}>
      <DataArrival
        sink={projectSinkAsSink(sink)}
        runtime={runtime}
        viewPath={(view) => projectSinkPath(sink, view)}
        expired={PROJECT_SINK_EXPIRED}
      />
    </SinkQueries.Provider>
  );
}

/**
 * A Project sink's Manage view: its Tables, whether data arrives, and its Collector setup. The
 * Collector configuration comes from the setup Action's result, so setting up again (approval
 * is idempotent) shows it once more.
 */
export function ProjectSinkManage({
  runtime,
  sink,
  installationAccess,
  onChanged,
}: {
  runtime: BrowserRuntime;
  sink: Objects.O11yProjectSink;
  installationAccess: ReactNode;
  onChanged: (sink: Objects.O11yProjectSink) => void;
}) {
  const installation = useInstallation();
  const active = installation.data?.installation;
  const { session } = useSpiralApp();
  // Checking reads every Table every few seconds, so it starts only when asked.
  const [verifying, setVerifying] = useState(false);
  if (installation.isPending) return <p role="status">Checking installation…</p>;
  if (installation.isError || active?.status !== "active" || session.status !== "signed-in")
    return installationAccess;
  const tables = [
    ["Logs", "logs", sink.logsTableId],
    ["Traces", "traces", sink.tracesTableId],
    ["Metrics", "metrics", sink.metricsTableId],
  ] as const;
  return (
    <section className="setup-guide" aria-label="Sink">
      <Card title={sink.name}>
        <dl className="setup-facts">
          <dt>Project</dt>
          <dd>
            <code>{sink.projectId}</code>
          </dd>
        </dl>
        <ul className="settings-list" aria-label="Sink Tables">
          {tables.map(([label, signal, tableId]) => (
            <li key={signal} className="settings-list-item">
              <div className="settings-list-main">
                <strong>{label}</strong>
                <code>{projectSinkTable(signal, sink.tag)}</code>
                <span>{tableId ? <code>{tableId}</code> : "Not set up"}</span>
              </div>
            </li>
          ))}
        </ul>
        {verifying ? (
          <ProjectSinkArrivals runtime={runtime} sink={sink} />
        ) : (
          <Button onClick={() => setVerifying(true)}>Verify data</Button>
        )}
      </Card>
      <RenameSink runtime={runtime} sink={sink} onChanged={onChanged} />
      <ProjectResourceColumns runtime={runtime} sink={sink} onChanged={onChanged} />
      <ConnectCollector
        runtime={runtime}
        storageKey={draftKey(session.user.id, session.organization.id, active.id)}
        sink={{ projectId: sink.projectId, tag: sink.tag }}
        sinkName={sink.name}
        installationAccess={installationAccess}
      />
    </section>
  );
}

/** o11y names each sink when it is set up; the name is o11y's own and anyone who may write it can change it. */
function RenameSink({
  runtime,
  sink,
  onChanged,
}: {
  runtime: BrowserRuntime;
  sink: Objects.O11yProjectSink;
  onChanged: (sink: Objects.O11yProjectSink) => void;
}) {
  const [name, setName] = useState(sink.name);
  const [validation, setValidation] = useState<string>();
  const [renamed, setRenamed] = useState(false);
  const save = useSave();
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (save.busy) return;
    setValidation(undefined);
    setRenamed(false);
    let request: Objects.O11yUpdateProjectSinkRequest;
    try {
      request = { name: sinkName(name) };
    } catch (error) {
      return setValidation(error instanceof Error ? error.message : "Check the sink name.");
    }
    void save.run(
      (signal) => runtime.api.renameProjectSink(sink.projectId, sink.tag, request, { signal }),
      (updated) => {
        setName(updated.name);
        setRenamed(true);
        onChanged(updated);
      },
    );
  };
  return (
    <Card title="Name">
      <form className="settings-form" onSubmit={submit}>
        <Field label="Sink name">
          <TextField
            value={name}
            disabled={save.busy}
            onChange={(event) => setName(event.target.value)}
            required
          />
        </Field>
        <div className="inline-actions">
          <Button type="submit" loading={save.busy}>
            Rename
          </Button>
        </div>
      </form>
      {validation ? <p role="alert">{validation}</p> : null}
      {renamed ? <p role="status">Sink renamed.</p> : null}
      {save.error ? (
        <Callout tone="error" title="Could not rename the sink">
          {save.error}
        </Callout>
      ) : null}
    </Card>
  );
}

function SetupFlow({
  runtime,
  storageKey,
  search,
  installationAccess,
  onCancel,
}: {
  runtime: BrowserRuntime;
  storageKey: string;
  search: string;
  installationAccess: ReactNode;
  onCancel?: () => void;
}) {
  const [draft] = useState(() => matchingDraft(storageKey, search));
  const [ready, setReady] = useState(false);
  const onReady = useCallback(() => setReady(true), []);
  const unmatched = !draft && new URLSearchParams(search).has("request_id");
  return (
    <section className="setup-guide" aria-label="New sink">
      <SetupProgress step={ready ? "connect" : "create"} />
      {unmatched ? (
        <p role="alert">This return link doesn’t match a request in this tab. Start again.</p>
      ) : null}
      <ConnectCollector
        runtime={runtime}
        storageKey={storageKey}
        sink={draft?.request.sink ?? undefined}
        resumed={draft}
        checksArrivals
        installationAccess={installationAccess}
        onReady={onReady}
        onCancel={onCancel}
      />
    </section>
  );
}

type LocationKind = CollectorLocation["kind"];

/** Why the request in Spiral ended without setting up the sink, and what to do next. */
function SetupEnded({ ending }: { ending: Ending }) {
  switch (ending.type) {
    case "rejected":
      return (
        <p role="status">
          The request was declined in Spiral, or it expired before anyone approved it. Try again
          to continue.
        </p>
      );
    case "failed": {
      const { steps } = ending.failed as Objects.O11ySinkSetupFailure;
      return (
        <Callout tone="error" title="Spiral could not set up the sink">
          <ul>
            {steps.map((step, index) => (
              <li key={index}>
                <strong>{stepName(step)}</strong>: {failureReason(step)}
              </li>
            ))}
          </ul>
          <p>Fix this in Spiral, then try again.</p>
        </Callout>
      );
    }
    // "unrecognized", and any ending added to the API after this app was built.
    default:
      return (
        <p role="status">
          The request ended in a way this app does not recognize. Check the request in Spiral,
          then try again.
        </p>
      );
  }
}

/** The step that failed, by what it sets up. */
function stepName({ step, signal }: Objects.O11yFailedSetupStep): string {
  switch (step) {
    case "project":
      return "The Project";
    case "table":
      return `The ${signal} Table`;
    case "table_ingest":
      return `Ingest and maintenance for the ${signal} Table`;
    case "producer":
      return "The Collector’s Workload";
    // A step added to the API after this app was built.
    default:
      return `The ${step} step`;
  }
}

function failureReason({ failure }: Objects.O11yFailedSetupStep): string {
  switch (failure) {
    // A new sink's Table names come from its request, so a new request avoids the clash. An
    // existing sink keeps its names.
    case "table_schema_conflict":
      return "the Project already has a Table of that name whose columns differ from the ones o11y writes. For a new sink, try again: each request proposes new Table names. Otherwise rename or remove that Table in Spiral.";
    case "table_name_taken":
      return "something other than a Table already has that name in the Project. For a new sink, try again: each request proposes new Table names. Otherwise rename or remove it in Spiral.";
    case "table_initialization_expired":
      return "no Worker initialized the Table in time. The Project needs a Worker to initialize Tables; check that it has a Worker provider.";
    case "table_initialization_failed":
      return "the Task that initializes the Table failed. Its logs in Spiral say why.";
    case "table_layout_invalid":
      return "Spiral refused the Table’s partitioning or sort order.";
    // No reason given, or one added to the API after this app was built.
    default:
      return "the request in Spiral shows why.";
  }
}

/**
 * Proposes the setup request and shows the Collector configuration once it is approved. Without
 * a sink, the person approving creates or picks the new sink's Project in Studio.
 */
function ConnectCollector({
  runtime,
  storageKey,
  sink,
  sinkName,
  resumed,
  installationAccess,
  onReady,
  onCancel,
  checksArrivals = false,
}: {
  runtime: BrowserRuntime;
  storageKey: string;
  /** The existing sink to set up again. */
  sink?: SinkAddress;
  /** Its name, when known. */
  sinkName?: string;
  resumed?: Draft;
  installationAccess: ReactNode;
  /** Called once the request is approved. */
  onReady?: () => void;
  onCancel?: () => void;
  /** Whether to check for arriving data once the Collector is configured. */
  checksArrivals?: boolean;
}) {
  const save = useSave();
  const [message, setMessage] = useState<string>();
  const [ended, setEnded] = useState<Ending>();
  const [result, setResult] = useState<Producer>();
  const replay = useScopedQuery(
    ["project-sink-setup", storageKey, resumed?.attempt],
    async (signal) => {
      const setup = await runtime.api.setUpProjectSink(resumed!.attempt, resumed!.request, {
        signal,
      });
      if (setup.requestId !== resumed!.requestId) throw new Error("The setup request has expired.");
      return setup;
    },
    !!resumed,
    { retry: false, gcTime: 0, refetchOnWindowFocus: false },
  );
  const replayed = replay.data?.outcome ?? undefined;
  const producer =
    result ?? (replayed?.type === "completed" ? (replayed.completed as Producer) : undefined);
  const ending = ended ?? (replayed?.type === "completed" ? undefined : replayed);
  useEffect(() => {
    if (producer) onReady?.();
  }, [producer, onReady]);
  if (producer)
    return (
      <>
        <CollectorReady runtime={runtime} producer={producer} />
        {checksArrivals ? <NewSinkArrivals runtime={runtime} producer={producer} /> : null}
      </>
    );
  // Each attempt is a new request; a new sink's Table names come from it.
  const propose = (suggestion: SetupRequest) => {
    const attempt = crypto.randomUUID();
    const request = { ...suggestion, sink: sink ?? null };
    setMessage(undefined);
    setEnded(undefined);
    void save.run(
      (signal) => runtime.api.setUpProjectSink(attempt, request, { signal }),
      (setup) => {
        const outcome = setup.outcome ?? undefined;
        if (outcome?.type === "completed") setResult(outcome.completed as Producer);
        else if (outcome) setEnded(outcome);
        else if (setup.studioUrl) {
          const draft: Draft = { attempt, requestId: setup.requestId, request };
          if (!saveDraft(storageKey, draft))
            return setMessage("Allow tab storage to return from Spiral with your approval.");
          window.location.assign(setup.studioUrl);
        } else setMessage("The request is still processing. Try again in a moment.");
      },
    );
  };
  const waiting = replay.isSuccess && !replay.data.outcome;
  return (
    <Card title="Where does your Collector run?">
      <p className="hint">
        {sink ? (
          <>
            Sending to{" "}
            {sinkName ? (
              <>
                <strong><bdi>{sinkName}</bdi></strong> in{" "}
              </>
            ) : null}
            <code>{sink.projectId}</code>.
          </>
        ) : (
          "In Spiral you create a Project or pick one you have, and approve the sink’s Tables and the Collector’s identity in one step. A Project can hold several sinks."
        )}
      </p>
      {replay.isPending && resumed ? <p role="status">Checking approval…</p> : null}
      {ending ? <SetupEnded ending={ending} /> : null}
      {waiting ? (
        <div className="inline-actions">
          {replay.data.studioUrl ? (
            <Button asChild>
              <a href={replay.data.studioUrl}>Continue in Spiral</a>
            </Button>
          ) : null}
          <Button loading={replay.isFetching} onClick={() => void replay.refetch()}>
            Check again
          </Button>
        </div>
      ) : null}
      <LocationForm
        busy={save.busy || (!!resumed && replay.isPending)}
        onSubmit={propose}
      />
      {onCancel ? (
        <Button disabled={save.busy} onClick={onCancel}>
          Cancel
        </Button>
      ) : null}
      {message ? <p role="status">{message}</p> : null}
      {save.error || replay.isError ? (
        <>
          <Callout tone="error" title="Could not set up the sink">
            {save.error ?? errorMessage(replay.error)}
          </Callout>
          {installationAccess}
        </>
      ) : null}
    </Card>
  );
}

/** Pre-fills Studio's trust form. The person approving chooses what the Workload trusts. */
function LocationForm({
  busy,
  onSubmit,
}: {
  busy: boolean;
  onSubmit: (request: SetupRequest) => void;
}) {
  const [kind, setKind] = useState<LocationKind>("gcp");
  const [fields, setFields] = useState<Record<string, string>>({ ref: "refs/heads/main" });
  const [validation, setValidation] = useState<string>();
  const field = (name: string, label: string, placeholder: string, hint?: string) => (
    <Field label={label} hint={hint}>
      <TextField
        mono
        value={fields[name] ?? ""}
        placeholder={placeholder}
        disabled={busy}
        onChange={(event) => setFields({ ...fields, [name]: event.target.value })}
      />
    </Field>
  );
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (busy) return;
    const value = (name: string) => fields[name] ?? "";
    const location: CollectorLocation =
      kind === "gcp"
        ? { kind, uniqueId: value("uniqueId") }
        : kind === "kubernetes"
          ? {
              kind,
              issuer: value("issuer"),
              namespace: value("namespace"),
              serviceAccount: value("serviceAccount"),
            }
          : kind === "github"
            ? { kind, repository: value("repository"), ref: value("ref") }
            : { kind };
    try {
      const request = suggestion(location);
      setValidation(undefined);
      onSubmit(request);
    } catch (error) {
      setValidation(error instanceof Error ? error.message : "Check the Collector's identity.");
    }
  };
  return (
    <form className="setup-form" onSubmit={submit}>
      <Field label="Platform">
        <NativeSelect
          value={kind}
          disabled={busy}
          onChange={(event) => setKind(event.target.value as LocationKind)}
        >
          <option value="gcp">Google Cloud service account</option>
          <option value="kubernetes">Kubernetes service account</option>
          <option value="github">GitHub Actions</option>
          <option value="skip">Somewhere else, or I’ll choose in Spiral</option>
        </NativeSelect>
      </Field>
      {kind === "gcp"
        ? field(
            "uniqueId",
            "Service account unique ID",
            "123456789012345678901",
            "The numeric ID: gcloud iam service-accounts describe EMAIL --format='value(uniqueId)'",
          )
        : null}
      {kind === "kubernetes" ? (
        <>
          {field(
            "issuer",
            "Cluster issuer",
            "https://container.googleapis.com/v1/projects/P/locations/L/clusters/C",
            "kubectl get --raw /.well-known/openid-configuration | jq -r .issuer",
          )}
          {field("namespace", "Namespace", "otel")}
          {field("serviceAccount", "Service account", "collector")}
        </>
      ) : null}
      {kind === "github" ? (
        <>
          {field("repository", "Repository", "my-org/my-repo")}
          {field("ref", "Git ref", "refs/heads/main", "Leave empty to accept any branch or tag.")}
        </>
      ) : null}
      <p className="hint">
        Spiral creates a Workload that can add rows to this Project’s Tables but never read them.
        You confirm which identity it trusts in Spiral. No key or secret is created.
      </p>
      {validation ? <p role="alert">{validation}</p> : null}
      <div className="inline-actions">
        <Button type="submit" variant="primary" loading={busy}>
          Set up in Spiral
        </Button>
      </div>
    </form>
  );
}

type ConfigTab = "collector" | "companion" | "docker" | "private-key";

/** The stock Collector configuration for the trust the approved Action applied. */
export function CollectorReady({
  runtime,
  producer,
}: {
  runtime: BrowserRuntime;
  producer: Producer;
}) {
  const { o11yOrigin, authUrl, appAudience } = runtime.config;
  const [tab, setTab] = useState<ConfigTab>("collector");
  const sink = { projectId: producer.projectId, tag: producer.tag };
  const setup = collectorSetup({
    trust: producer.trust,
    workloadId: producer.workloadId,
    sink,
    o11yOrigin,
    authUrl,
  });
  const docker = `docker run --rm -p 127.0.0.1:4317:4317 -p 127.0.0.1:4318:4318 \\
  -v "$PWD/collector.yaml:/etc/otelcol-contrib/config.yaml:ro" \\
  ${COLLECTOR_IMAGE}`;
  const tabs = [
    { value: "collector" as const, label: "Collector" },
    ...(setup.companion ? [{ value: "companion" as const, label: setup.companion.title }] : []),
    ...(setup.platform.kind === "gcp" ? [{ value: "docker" as const, label: "Docker" }] : []),
    { value: "private-key" as const, label: "Private key" },
  ];
  const shown =
    tab === "companion" && setup.companion
      ? setup.companion.text
      : tab === "docker"
        ? docker
        : tab === "private-key"
          ? privateKeyConfig({
              workloadId: producer.workloadId,
              sink,
              o11yOrigin,
              authUrl,
              appAudience,
            })
          : setup.config;
  return (
    <Card title="Configure your Collector">
      <dl className="setup-facts">
        <dt>Sink</dt>
        <dd>
          {producer.name} · <code>{producer.projectId}</code>
        </dd>
        <dt>Workload</dt>
        <dd>
          <code>{producer.workloadId}</code>
        </dd>
        <dt>Trusts</dt>
        <dd>{trustSummary(producer.trust)}</dd>
      </dl>
      <p>
        Save this as <code>collector.yaml</code> for OpenTelemetry Collector Contrib 0.165.0. It
        holds no key or secret.
      </p>
      {tabs.length > 1 ? (
        <SegmentedControl
          className="setup-format"
          label="Configuration"
          size="sm"
          value={tab}
          onValueChange={setTab}
          options={tabs}
        />
      ) : null}
      <pre className="setup-code collector-config" tabIndex={0}>
        <code>{shown}</code>
      </pre>
      <CopyButton
        key={tab}
        text={shown}
        label={tab === "collector" ? "Copy Collector configuration" : "Copy"}
        copied={tab === "collector" ? "Configuration copied." : "Copied."}
      />
      <p className="hint">
        No platform identity? The Private key configuration signs in with a{" "}
        <a className="sp-link" href={PRIVATE_KEY_GUIDE} target="_blank" rel="noopener noreferrer">
          key you add to the Workload
        </a>{" "}
        instead.
      </p>
      <p className="hint">Spiral accepts the Collector’s token only if it has exactly:</p>
      <ul>
        {trustRequirements(producer.trust, authUrl).map((line) => (
          <li key={line}>
            <code>{line}</code>
          </li>
        ))}
      </ul>
    </Card>
  );
}

function trustSummary(trust: Objects.O11yProducerTrust): string {
  const claims = trust.conditions.map(({ key, value }) => `${key}=${value}`).join(", ");
  return claims ? `${trust.issuer} · ${claims}` : trust.issuer;
}

/** Data checks for the sink setup just configured; its Tables are read from the Catalog. */
function NewSinkArrivals({ runtime, producer }: { runtime: BrowserRuntime; producer: Producer }) {
  const { projectId, tag } = producer;
  const sink = useScopedQuery(["project-sink", projectId, tag], (signal) =>
    runtime.api.getProjectSink(projectId, tag, { signal }),
  );
  if (sink.isPending) return <p role="status">Loading sink…</p>;
  if (sink.isError)
    return (
      <Callout tone="error" title="Could not read the sink">
        <p>{errorMessage(sink.error)}</p>
        <Button onClick={() => void sink.refetch()}>Retry</Button>
      </Callout>
    );
  return (
    <Card title="Is data arriving?">
      <ProjectSinkArrivals runtime={runtime} sink={sink.data} />
    </Card>
  );
}
