import { useMemo, useState } from "react";
import { useLocation, useNavigate } from "react-router";
import { QueryClient } from "@tanstack/react-query";
import { Button, Callout } from "@spiraldb/react/controls";
import { SpiralProvider, useInstallation, useSpiralQueryScope } from "@spiraldb/react/spiral";
import { SignInRequired, SpiralApp, useSpiralApp } from "@spiraldb/appkit";

import type { BrowserRuntime } from "./auth.ts";
import { Documentation } from "./documentation.tsx";
import { AccountItems } from "./shell.tsx";
import { SinkWorkspace } from "./sinks.tsx";
import { SessionAuth } from "./session-auth.ts";

/**
 * o11y in `SpiralApp`, which reads the session from the app's server and owns the head, every
 * session state's screens, the account menu and the frame. The user guide is public; the sink
 * workspace needs a signed-in person whose Organization has installed the app.
 */
export function App({
  runtime,
  configurationError,
}: {
  runtime?: BrowserRuntime;
  configurationError?: string;
}) {
  const { pathname } = useLocation();
  const navigate = useNavigate();
  const isDocumentation = pathname === "/docs" || pathname === "/docs/";
  return (
    <SpiralApp
      name="Observability"
      storageKey="o11y"
      lede="Telemetry in Tables you own. Send OpenTelemetry from a stock Collector to your own Spiral Project, and explore it here."
      note="An Organization owner approves the app and the Projects it can use."
      documentationHref="/docs"
      accountItems={<AccountItems />}
      scope="organization"
      density="compact"
      isPublicPage={isDocumentation}
      navigate={(path) => void navigate(path)}
    >
      {isDocumentation ? (
        <Documentation />
      ) : runtime ? (
        <Workspace runtime={runtime} />
      ) : (
        <Callout tone="error" title="Observability is not configured">
          {configurationError ?? "This deployment has no Spiral client ID."}
        </Callout>
      )}
    </SpiralApp>
  );
}

/** The sink workspace for a person with access; anyone else sees what `SignInRequired` shows. */
function Workspace({ runtime }: { runtime: BrowserRuntime }) {
  const app = useSpiralApp();
  const { session } = app;
  const access =
    session.status === "signed-in" && session.installation?.status === "active" ? session : undefined;
  // One auth source per person and Organization, so the components' caches never cross them.
  const identity = access ? `${access.user.id}/${access.organization.id}` : undefined;
  const auth = useMemo(
    () => (access ? new SessionAuth(access, { signIn: app.signIn, signOut: app.signOut }) : undefined),
    // eslint-disable-next-line react-hooks/exhaustive-deps -- a new source only for a new identity
    [identity],
  );
  const [cache] = useState(() => new QueryClient({ defaultOptions: { queries: { retry: false } } }));
  if (!auth) return <SignInRequired />;
  return (
    <SpiralProvider
      key={identity}
      auth={auth}
      apiUrl={`${runtime.config.origin}/spiral`}
      client={runtime.sdk}
      queryClient={cache}
      brand={{ name: "Observability" }}
    >
      <ConnectedWorkspace runtime={runtime} />
    </SpiralProvider>
  );
}

/** The sinks. `SpiralApp` has already checked the installation; this card configures its access. */
function ConnectedWorkspace({ runtime }: { runtime: BrowserRuntime }) {
  const installation = useInstallation();
  const scope = useSpiralQueryScope();
  const link = installation.data?.configurationUrl;
  const access = (
    <section className="installation-card installation-active" aria-label="Application access">
      <div>
        <h2>Application access</h2>
        <p>Project choices follow your permissions and the installation’s approved access.</p>
      </div>
      <div className="inline-actions">
        {link ? (
          <Button asChild>
            <a href={link} target="_blank" rel="noopener noreferrer">
              Configure access
            </a>
          </Button>
        ) : null}
      </div>
    </section>
  );
  return <SinkWorkspace key={JSON.stringify(scope.key)} runtime={runtime} installationAccess={access} />;
}
