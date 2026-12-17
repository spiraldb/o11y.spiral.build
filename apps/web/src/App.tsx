import { useEffect, useState, type ReactNode } from "react";
import { useLocation } from "react-router";
import { QueryClient, useQuery } from "@tanstack/react-query";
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
  Icon,
  LoadingScreen,
  Lockup,
  SplashScreen,
  ThemeSwitch,
} from "@spiraldb/appkit";

import { trackPageview } from "./analytics.ts";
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
      brand={<Lockup product="Observability" />}
      title="Telemetry in Tables you own."
      lede="Send OpenTelemetry from a stock Collector to your own Spiral Project, and explore it here."
      notices={notices}
      action={action}
      note={note}
      footer={
        <div className="splash-footer">
          <DocumentationLink />
          <ThemeSwitch includeSystem />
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
      Documentation <Icon name="external-link" size={12} />
    </a>
  );
}

function ConnectedApp({
  runtime,
}: {
  runtime: BrowserRuntime;
}) {
  const { pathname, search, hash } = useLocation();
  useEffect(() => {
    void trackPageview(pathname);
  }, [pathname]);
  const signInDestination =
    workspaceRoute(pathname).kind === "unknown" ? "/" : pathname + search + hash;
  const auth = useAuth();
  const user = useUser();
  const installation = useInstallation();
  const [actionError, setActionError] = useState<string>();
  const organizationId =
    auth.status === "signed-in" ? auth.organizationId : undefined;
  // The Organization's name and avatar for the account menu; without them it shows the
  // Organization's derived default.
  const organization = useQuery({
    queryKey: ["organization", organizationId],
    queryFn: () => runtime.sdk.organization.readOrganization(organizationId!),
    enabled: organizationId !== undefined,
    staleTime: 5 * 60_000,
  });
  const signedIn = auth.status === "signed-in";
  const hasActiveInstallation =
    signedIn && !installation.isError &&
    installation.data?.installation?.status === "active";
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
    userId: user.data?.sub,
    name: user.data?.name,
    email: user.data?.email,
    picture: user.data?.picture,
    organization: organizationId
      ? {
          id: organizationId,
          name: organization.data?.name ?? undefined,
          avatarUrl: organization.data?.avatarUrl ?? undefined,
        }
      : undefined,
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
