import { useMemo, useState, type ReactNode } from "react";
import { useLocation } from "react-router";
import { QueryClient } from "@tanstack/react-query";
import { Button, Callout, Status } from "@spiraldb/react/controls";
import { SignInButton } from "@spiraldb/react/sign-in-button";
import {
  SpiralProvider,
  useAuth,
  useInstallation,
  useSpiralQueryScope,
  useUser,
} from "@spiraldb/react/spiral";

import type { BrowserRuntime } from "./auth.ts";
import { authMessage, errorMessage } from "./errors.ts";
import { workspaceRoute } from "./routes.ts";
import { SinkWorkspace } from "./sinks.tsx";

export function Brand() {
  return (
    <a className="brand" href="/" aria-label="Spiral Observability home">
      <span className="brand-mark" aria-hidden="true">
        S
      </span>
      <span>
        Spiral <strong>Observability</strong>
      </span>
    </a>
  );
}

export function App({
  runtime,
  configurationError,
  callbackFailure,
}: {
  runtime?: BrowserRuntime;
  configurationError?: string;
  callbackFailure?: unknown;
}) {
  const [cache] = useState(
    () => new QueryClient({ defaultOptions: { queries: { retry: false } } }),
  );
  if (!runtime)
    return (
      <div className="application">
        <header className="masthead">
          <Brand />
          <div className="account-actions">
            <DocumentationLink />
            <Status tone="idle">Setup needed</Status>
          </div>
        </header>
        <main className="welcome">
          <span className="eyebrow">
            Your telemetry. Your Spiral Organization.
          </span>
          <h1>
            A connected view of
            <br />
            your systems.
          </h1>
          <p className="introduction">
            Explore logs stored in your own Spiral Projects.
          </p>
          <section className="connect-card">
            <h2>Connect your Organization</h2>
            <p>
              {configurationError ??
                "Sign-in is not configured for this deployment."}
            </p>
            <Button variant="primary" disabled>
              Sign in with Spiral
            </Button>
          </section>
        </main>
        <Footer />
      </div>
    );
  return (
    <SpiralProvider
      auth={runtime.auth}
      apiUrl={runtime.config.apiUrl}
      client={runtime.sdk}
      queryClient={cache}
      brand={{ name: "Observability" }}
    >
      <ConnectedApp runtime={runtime} callbackFailure={callbackFailure} />
    </SpiralProvider>
  );
}

export function DocumentationLink() {
  return (
    <a
      className="documentation-link"
      href="/docs"
      target="_blank"
      rel="noopener noreferrer"
      aria-label="Documentation (opens in a new tab)"
      title="Opens in a new tab"
    >
      Documentation{" "}
      <svg
        aria-hidden="true"
        focusable="false"
        viewBox="0 0 16 16"
        width="0.9em"
        height="0.9em"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.5"
        strokeLinecap="round"
        strokeLinejoin="round"
      >
        <path d="M9.5 2.5h4v4m0-4L7.75 8.25M6.5 3.5h-4v10h10v-4" />
      </svg>
    </a>
  );
}

function Footer() {
  return (
    <footer>
      Built on Spiral · Open source observability · <DocumentationLink />
    </footer>
  );
}

function ConnectedApp({
  runtime,
  callbackFailure,
}: {
  runtime: BrowserRuntime;
  callbackFailure?: unknown;
}) {
  const { pathname, search, hash } = useLocation();
  const signInDestination =
    workspaceRoute(pathname).kind === "unknown" ? "/" : pathname + search + hash;
  const auth = useAuth();
  const user = useUser();
  const installation = useInstallation();
  const [actionError, setActionError] = useState<string>();
  const busy = auth.status === "restoring";
  const identity = useMemo(
    () => user.data?.name ?? user.data?.email,
    [user.data],
  );
  const signedIn = auth.status === "signed-in";
  const hasActiveInstallation =
    signedIn && !installation.isError &&
    installation.data?.installation?.status === "active";
  const changeOrganization = () => {
    setActionError(undefined);
    void auth
      .signIn({ prompt: "consent", returnTo: "/" })
      .catch(() => setActionError("Could not open Spiral sign-in. Try again."));
  };
  const signOut = () => {
    setActionError(undefined);
    void auth
      .signOut()
      .catch(() => setActionError("Could not finish signing out. Try again."));
  };
  const notices = (
    <>
      {callbackFailure && auth.status !== "error" ? (
        <Callout tone="error" title="Spiral sign-in did not complete">
          {authMessage(callbackFailure)}
        </Callout>
      ) : null}
      {actionError ? (
        <Callout tone="error" title="Account action failed">
          {actionError}
        </Callout>
      ) : null}
    </>
  );
  if (hasActiveInstallation)
    return (
      <div className="application console-application">
        <InstallationAccess
          runtime={runtime}
          notices={callbackFailure || actionError ? notices : undefined}
          account={
            <div className="account-menu">
              <span className="account-name" title={identity}>
                {identity ?? "Signed in with Spiral"}
              </span>
              <Button size="sm" variant="ghost" onClick={changeOrganization}>
                Change Organization
              </Button>
              <Button size="sm" variant="ghost" onClick={signOut}>
                Sign out
              </Button>
            </div>
          }
        />
      </div>
    );
  return (
    <div className="application">
      <header className="masthead">
        <Brand />
        <div className="account-actions">
          <DocumentationLink />
          {auth.status === "signed-in" ? (
            <>
              <span className="account-name">
                {identity ?? "Signed in with Spiral"}
              </span>
              <Button size="sm" onClick={changeOrganization}>
                Change Organization
              </Button>
              <Button size="sm" variant="ghost" onClick={signOut}>
                Sign out
              </Button>
            </>
          ) : (
            <Status tone="idle">
              {busy
                ? "Restoring session"
                : auth.status === "error"
                  ? "Session needs attention"
                  : "Signed out"}
            </Status>
          )}
        </div>
      </header>
      <main className={auth.status === "signed-in" ? "workspace" : "welcome"}>
        {notices}
        {auth.status !== "signed-in" ? (
          <>
            <span className="eyebrow">
              Your telemetry. Your Spiral Organization.
            </span>
            <h1>
              A connected view of
              <br />
              your systems.
            </h1>
            <p className="introduction">
              Connect an Organization, choose a logs sink, and explore your
              telemetry.
            </p>
            {auth.status === "error" ? (
              <Callout tone="error" title="Sign-in needs attention">
                {authMessage(auth.error)}
              </Callout>
            ) : null}
            <section className="connect-card">
              <h2>Connect your Organization</h2>
              <p>
                Sign in with Spiral. An Organization owner chooses the Projects
                this Application can use.
              </p>
              <SignInButton returnTo={signInDestination} />
            </section>
          </>
        ) : (
          <>
            <div className="workspace-heading">
              <h1>Organization access</h1>
              <Status tone="idle">
                {installation.isPending
                  ? "Checking access"
                  : (installation.data?.installation?.status ??
                    "Installation needed")}
              </Status>
            </div>
            {installation.isPending ? (
              <p role="status">Checking your Application installation…</p>
            ) : installation.isError ? (
              <Callout tone="error" title="Could not check installation">
                <p>{errorMessage(installation.error)}</p>
                <Button onClick={() => void installation.refetch()}>
                  Try again
                </Button>
              </Callout>
            ) : (
              <InstallationAccess runtime={runtime} />
            )}
          </>
        )}
      </main>
      <Footer />
    </div>
  );
}

function InstallationAccess({
  runtime,
  account,
  notices,
}: {
  runtime: BrowserRuntime;
  account?: ReactNode;
  notices?: ReactNode;
}) {
  const installation = useInstallation();
  const scope = useSpiralQueryScope();
  const summary = installation.data?.installation;
  const link = installation.data?.configurationUrl;
  const active = summary?.status === "active";
  const access = (
    <section
      className={`installation-card${active ? " installation-active" : ""}`}
      aria-label="Application access"
    >
      <div>
        <h2>
          {active
            ? "Application access"
            : summary?.status === "requested"
              ? "Waiting for approval"
              : summary?.status === "suspended"
                ? "Application suspended"
                : "Install Observability"}
        </h2>
        <p>
          {active
            ? "Project choices follow your permissions and the installation’s approved access."
            : "An Organization owner must approve the installation and its Projects in Spiral."}
        </p>
        {!active && link ? (
          <p className="installation-client-id">
            In Spiral, choose <strong>Install application</strong> and enter
            this client ID: <code>{runtime.config.clientId}</code>
          </p>
        ) : null}
      </div>
      <div className="inline-actions">
        {link ? (
          <Button asChild>
            <a href={link} target="_blank" rel="noopener noreferrer">
              {active ? "Configure access" : "Open installation setup"}
            </a>
          </Button>
        ) : (
          <span>No installation setup link is available.</span>
        )}
        <Button variant="ghost" onClick={() => void installation.refetch()}>
          Recheck access
        </Button>
      </div>
    </section>
  );
  return active ? (
    <SinkWorkspace
      key={JSON.stringify(scope.key)}
      runtime={runtime}
      installationAccess={access}
      account={account}
      notices={notices}
    />
  ) : access;
}
