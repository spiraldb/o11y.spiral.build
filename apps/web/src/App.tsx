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

import {
  LoadingScreen,
  Lockup,
  SplashScreen,
  ThemeSwitch,
} from "@spiraldb/appkit";

import type { BrowserRuntime } from "./auth.ts";
import { authMessage, errorMessage } from "./errors.ts";
import { workspaceRoute } from "./routes.ts";
import { AccountPage, type ConsoleAccount } from "./shell.tsx";
import { SinkWorkspace } from "./sinks.tsx";

/** The signed-out window: one line on why Spiral, and the way in, over the dot field. */
function SignedOut({
  action,
  note,
  notices,
}: {
  /** The sign-in button. */
  action: ReactNode;
  /** One line under the button: who approves access, or why sign-in is unavailable. */
  note: ReactNode;
  notices?: ReactNode;
}) {
  return (
    <SplashScreen
      title="Telemetry in Tables you own."
      lede="Send OpenTelemetry from a stock Collector to your own Spiral Project, and explore it here."
      notices={notices}
      action={
        <div className="splash-action">
          {action}
          <p className="splash-note">{note}</p>
        </div>
      }
      footer={
        <div className="splash-footer">
          <Lockup product="Observability" size={14} />
          <DocumentationLink />
          <ThemeSwitch />
        </div>
      }
    />
  );
}

export function App({
  runtime,
  configurationError,
}: {
  runtime?: BrowserRuntime;
  configurationError?: string;
}) {
  const [cache] = useState(
    () => new QueryClient({ defaultOptions: { queries: { retry: false } } }),
  );
  if (!runtime)
    return (
      <SignedOut
        action={
          <Button variant="primary" disabled>
            Sign in with Spiral
          </Button>
        }
        note={
          configurationError ?? "Sign-in is not configured for this deployment."
        }
      />
    );
  return (
    <SpiralProvider
      auth={runtime.auth}
      apiUrl={runtime.config.origin}
      client={runtime.sdk}
      queryClient={cache}
      brand={{ name: "Observability" }}
    >
      <ConnectedApp runtime={runtime} />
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

function ConnectedApp({
  runtime,
}: {
  runtime: BrowserRuntime;
}) {
  const { pathname, search, hash } = useLocation();
  const signInDestination =
    workspaceRoute(pathname).kind === "unknown" ? "/" : pathname + search + hash;
  const auth = useAuth();
  const user = useUser();
  const installation = useInstallation();
  const [actionError, setActionError] = useState<string>();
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
  const notices = actionError ? (
    <Callout tone="error" title="Account action failed">{actionError}</Callout>
  ) : undefined;
  const account: ConsoleAccount = {
    identity,
    onChangeOrganization: changeOrganization,
    onSignOut: signOut,
  };
  // A saved session restores quietly: no splash or access page until its state is known.
  if (
    auth.status === "restoring" ||
    (signedIn && installation.isPending && !actionError)
  )
    return <LoadingScreen label="Loading Spiral Observability…" />;
  if (hasActiveInstallation)
    return (
      <InstallationAccess runtime={runtime} notices={notices} account={account} />
    );
  if (auth.status !== "signed-in")
    return (
      <SignedOut
        notices={
          <>
            {notices}
            {auth.status === "error" ? (
              <Callout tone="error" title="Sign-in needs attention">
                {authMessage(auth.error)}
              </Callout>
            ) : null}
          </>
        }
        action={<SignInButton returnTo={signInDestination} />}
        note="An Organization owner approves the app and the Projects it can use."
      />
    );
  return (
    <AccountPage
      account={account}
      title="Organization access"
      meta={
        <Status tone="idle">
          {installation.data?.installation?.status ?? "Installation needed"}
        </Status>
      }
    >
      {notices}
      {installation.isError ? (
        <Callout tone="error" title="Could not check installation">
          <p>{errorMessage(installation.error)}</p>
          <Button onClick={() => void installation.refetch()}>Try again</Button>
        </Callout>
      ) : (
        <InstallationAccess runtime={runtime} />
      )}
    </AccountPage>
  );
}

function InstallationAccess({
  runtime,
  account,
  notices,
}: {
  runtime: BrowserRuntime;
  account?: ConsoleAccount;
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
