import { useState, type FormEvent, type ReactNode } from "react";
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

import type { BrowserRuntime } from "./auth.ts";
import {
  collectorSetup,
  suggestion,
  trustRequirements,
  type CollectorLocation,
} from "./collector-config.ts";
import { errorMessage } from "./errors.ts";
import { useScopedQuery } from "./queries.ts";
import { projectSinkPath } from "./routes.ts";
import { PROJECT_SINK_REVISION } from "./browser-query/directories.ts";
import { ProjectResourceColumns } from "./project-resource-columns.tsx";
import { SinkQueries } from "./sink-queries.ts";
import { CopyButton, DataArrival, SetupProgress } from "./sink-settings.tsx";
import { useSave } from "./sink-save.ts";

type SetupRequest = Objects.O11ySinkSetupRequest;
type Producer = Objects.O11ySinkProducer;

const COLLECTOR_IMAGE = "otel/opentelemetry-collector-contrib:0.165.0";
const CREDENTIALS_GUIDE =
  "https://github.com/spiraldb/o11y.spiral.build/blob/develop/docs/collector-credentials.md";
// The section arrives with the hosted collector (o11y.spiral.build#164).
const PRIVATE_KEY_GUIDE = `${CREDENTIALS_GUIDE}#sinks-on-the-hosted-collector`;

/**
 * A tab's pending Studio request. Studio returns to /setup with `state` and `request_id`; only
 * a matching draft resumes, and the app replays its own request to read the outcome.
 */
type Draft =
  | { stage: "project"; attempt: string; requestId: string }
  | {
      stage: "collector";
      attempt: string;
      requestId: string;
      projectId: string;
      request: SetupRequest;
    };

export function draftKey(
  userId: string | undefined,
  organizationId: string | undefined,
  installationId: string,
) {
  return JSON.stringify(["o11y-project-sink", userId, organizationId, installationId]);
}

/** A callback can resume this tab's draft, never supply the Project or the result. */
export function matchingDraft(storageKey: string, search: string): Draft | undefined {
  const params = new URLSearchParams(search);
  if (!params.has("request_id") || !params.has("state")) return;
  try {
    const draft = JSON.parse(sessionStorage.getItem(storageKey) ?? "null");
    if (
      draft &&
      (draft.stage === "project" ||
        (draft.stage === "collector" && typeof draft.projectId === "string")) &&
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

/** New-sink setup on the hosted collector: choose a Project, then approve its Tables and producer. */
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
  const user = runtime.auth.getState();
  const { search } = useLocation();
  if (installation.isPending) return <p role="status">Checking installation…</p>;
  if (installation.isError || active?.status !== "active" || user.status !== "signed-in")
    return installationAccess;
  const key = draftKey(user.userId, user.organizationId, active.id);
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

/** A sink on the hosted collector as the views read a sink. Its ID is its Project's. */
export function projectSinkAsSink(sink: Objects.O11yProjectSink): Objects.O11ySink {
  const binding = (path: string) => ({ projectId: sink.projectId, branch: "main", path });
  return {
    id: sink.projectId,
    name: sink.projectId,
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
        viewPath={(view) => projectSinkPath(sink.projectId, view)}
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
  const user = runtime.auth.getState();
  // Checking reads every Table every few seconds, so it starts only when asked.
  const [verifying, setVerifying] = useState(false);
  if (installation.isPending) return <p role="status">Checking installation…</p>;
  if (installation.isError || active?.status !== "active" || user.status !== "signed-in")
    return installationAccess;
  const tables = [
    ["Logs", sink.logsTableId],
    ["Traces", sink.tracesTableId],
    ["Metrics", sink.metricsTableId],
  ] as const;
  return (
    <section className="setup-guide" aria-label="Sink">
      <Card title={sink.projectId}>
        <ul className="settings-list" aria-label="Sink Tables">
          {tables.map(([signal, tableId]) => (
            <li key={signal} className="settings-list-item">
              <div className="settings-list-main">
                <strong>{signal}</strong>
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
      <ProjectResourceColumns runtime={runtime} sink={sink} onChanged={onChanged} />
      <ConnectCollector
        runtime={runtime}
        storageKey={draftKey(user.userId, user.organizationId, active.id)}
        projectId={sink.projectId}
        installationAccess={installationAccess}
      />
    </section>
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
  const [chosen, setChosen] = useState<string>();
  const resumedProject = useScopedQuery(
    ["project-sink-project", storageKey, draft?.attempt],
    async (signal) => {
      const choice = await runtime.api.chooseSinkProject(draft!.attempt, { signal });
      if (choice.requestId !== draft!.requestId) throw new Error("The Project request has expired.");
      return choice;
    },
    draft?.stage === "project",
    { retry: false, gcTime: 0, refetchOnWindowFocus: false },
  );
  const projectId =
    chosen ??
    (draft?.stage === "collector"
      ? draft.projectId
      : resumedProject.data?.projectId ?? undefined);
  const unmatched = !draft && new URLSearchParams(search).has("request_id");
  return (
    <section className="setup-guide" aria-label="New sink">
      <SetupProgress step={projectId ? "connect" : "create"} />
      {unmatched ? (
        <p role="alert">This return link doesn’t match a request in this tab. Start again.</p>
      ) : null}
      {projectId ? (
        <ConnectCollector
          key={projectId}
          runtime={runtime}
          storageKey={storageKey}
          projectId={projectId}
          resumed={draft?.stage === "collector" ? draft : undefined}
          checksArrivals
          installationAccess={installationAccess}
          onChangeProject={() => setChosen(undefined)}
        />
      ) : (
        <ChooseProject
          runtime={runtime}
          storageKey={storageKey}
          resumed={draft?.stage === "project" ? resumedProject : undefined}
          installationAccess={installationAccess}
          onChosen={setChosen}
          onCancel={onCancel}
        />
      )}
    </section>
  );
}

function ChooseProject({
  runtime,
  storageKey,
  resumed,
  installationAccess,
  onChosen,
  onCancel,
}: {
  runtime: BrowserRuntime;
  storageKey: string;
  resumed?: ReturnType<typeof useScopedQuery<Objects.O11ySinkProjectChoice>>;
  installationAccess: ReactNode;
  onChosen: (projectId: string) => void;
  onCancel?: () => void;
}) {
  const save = useSave();
  const [message, setMessage] = useState<string>();
  const choose = () => {
    const attempt = crypto.randomUUID();
    setMessage(undefined);
    void save.run(
      (signal) => runtime.api.chooseSinkProject(attempt, { signal }),
      (choice) => {
        if (choice.rejected) setMessage("No Project was chosen. Choose again to continue.");
        else if (choice.projectId) onChosen(choice.projectId);
        else if (choice.studioUrl) {
          if (!saveDraft(storageKey, { stage: "project", attempt, requestId: choice.requestId }))
            return setMessage("Allow tab storage to return from Spiral with your choice.");
          window.location.assign(choice.studioUrl);
        } else setMessage("The request is still processing. Try again in a moment.");
      },
    );
  };
  const waiting = resumed?.isSuccess && !resumed.data.projectId && !resumed.data.rejected;
  return (
    <Card title="Where should your telemetry go?">
      <p className="hint">
        Each sink is its own Spiral Project. Create one, or pick an empty Project you already have.
      </p>
      {resumed?.isPending ? <p role="status">Checking Project…</p> : null}
      {resumed?.data?.rejected ? <p role="status">No Project was chosen. Choose again to continue.</p> : null}
      {message ? <p role="status">{message}</p> : null}
      {waiting ? (
        <div className="inline-actions">
          {resumed.data.studioUrl ? (
            <Button asChild>
              <a href={resumed.data.studioUrl}>Continue in Spiral</a>
            </Button>
          ) : null}
          <Button loading={resumed.isFetching} onClick={() => void resumed.refetch()}>
            Check again
          </Button>
        </div>
      ) : null}
      {save.error || resumed?.isError ? (
        <>
          <Callout tone="error" title="Could not choose a Project">
            {save.error ?? errorMessage(resumed?.error)}
          </Callout>
          {installationAccess}
        </>
      ) : null}
      <div className="inline-actions">
        <Button variant="primary" loading={save.busy} disabled={resumed?.isPending} onClick={choose}>
          Choose Project in Spiral
        </Button>
        {onCancel ? (
          <Button disabled={save.busy} onClick={onCancel}>
            Cancel
          </Button>
        ) : null}
      </div>
    </Card>
  );
}

type LocationKind = CollectorLocation["kind"];

function ConnectCollector({
  runtime,
  storageKey,
  projectId,
  resumed,
  installationAccess,
  onChangeProject,
  checksArrivals = false,
}: {
  runtime: BrowserRuntime;
  storageKey: string;
  projectId: string;
  resumed?: Extract<Draft, { stage: "collector" }>;
  installationAccess: ReactNode;
  onChangeProject?: () => void;
  /** Whether to check for arriving data once the Collector is configured. */
  checksArrivals?: boolean;
}) {
  const save = useSave();
  const [message, setMessage] = useState<string>();
  const [result, setResult] = useState<Producer>();
  const replay = useScopedQuery(
    ["project-sink-setup", storageKey, resumed?.attempt],
    async (signal) => {
      const setup = await runtime.api.setUpProjectSink(
        resumed!.projectId,
        resumed!.attempt,
        resumed!.request,
        { signal },
      );
      if (setup.requestId !== resumed!.requestId) throw new Error("The setup request has expired.");
      return setup;
    },
    !!resumed,
    { retry: false, gcTime: 0, refetchOnWindowFocus: false },
  );
  const producer = result ?? replay.data?.producer ?? undefined;
  if (producer)
    return (
      <>
        <CollectorReady runtime={runtime} projectId={projectId} producer={producer} />
        {checksArrivals ? <NewSinkArrivals runtime={runtime} projectId={projectId} /> : null}
      </>
    );
  const propose = (request: SetupRequest) => {
    const attempt = crypto.randomUUID();
    setMessage(undefined);
    void save.run(
      (signal) => runtime.api.setUpProjectSink(projectId, attempt, request, { signal }),
      (setup) => {
        if (setup.rejected) setMessage("The request was not approved. Try again to continue.");
        else if (setup.producer) setResult(setup.producer);
        else if (setup.studioUrl) {
          const draft: Draft = {
            stage: "collector",
            attempt,
            requestId: setup.requestId,
            projectId,
            request,
          };
          if (!saveDraft(storageKey, draft))
            return setMessage("Allow tab storage to return from Spiral with your approval.");
          window.location.assign(setup.studioUrl);
        } else setMessage("The request is still processing. Try again in a moment.");
      },
    );
  };
  const waiting = replay.isSuccess && !replay.data.rejected;
  return (
    <Card title="Where does your Collector run?">
      <p className="hint">
        Sending to <strong><bdi>{projectId}</bdi></strong>.{" "}
        {onChangeProject ? (
          <Button size="sm" variant="ghost" disabled={save.busy} onClick={onChangeProject}>
            Change Project
          </Button>
        ) : null}
      </p>
      {replay.isPending && resumed ? <p role="status">Checking approval…</p> : null}
      {replay.data?.rejected ? (
        <p role="status">The request was not approved: it was declined, expired or failed.</p>
      ) : null}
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

type ConfigTab = "collector" | "companion" | "docker";

/** The stock Collector configuration for the trust the approved Action applied. */
export function CollectorReady({
  runtime,
  projectId,
  producer,
}: {
  runtime: BrowserRuntime;
  projectId: string;
  producer: Producer;
}) {
  const { collectorUrl, authUrl } = runtime.config;
  const [tab, setTab] = useState<ConfigTab>("collector");
  if (!collectorUrl) return null;
  const setup = collectorSetup({
    trust: producer.trust,
    workloadId: producer.workloadId,
    projectId,
    collectorUrl,
    authUrl,
  });
  const docker = `docker run --rm -p 127.0.0.1:4317:4317 -p 127.0.0.1:4318:4318 \\
  -v "$PWD/collector.yaml:/etc/otelcol-contrib/config.yaml:ro" \\
  ${COLLECTOR_IMAGE}`;
  const tabs = [
    { value: "collector" as const, label: "Collector" },
    ...(setup.companion ? [{ value: "companion" as const, label: setup.companion.title }] : []),
    ...(setup.platform.kind === "gcp" ? [{ value: "docker" as const, label: "Docker" }] : []),
  ];
  const shown =
    tab === "companion" && setup.companion
      ? setup.companion.text
      : tab === "docker"
        ? docker
        : setup.config;
  return (
    <Card title="Configure your Collector">
      <dl className="setup-facts">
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
        No platform identity? Use a Workload{" "}
        <a className="sp-link" href={PRIVATE_KEY_GUIDE} target="_blank" rel="noopener noreferrer">
          private key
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
function NewSinkArrivals({ runtime, projectId }: { runtime: BrowserRuntime; projectId: string }) {
  const sink = useScopedQuery(["project-sink", projectId], (signal) =>
    runtime.api.getProjectSink(projectId, { signal }),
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
