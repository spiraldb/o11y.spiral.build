import { useContext, type ReactNode } from "react";
import { Link } from "react-router";
import { Menu } from "@spiraldb/react/controls";
import {
  AccountMenu,
  type AccountOrganization,
  AppShell,
  Icon,
  NavItem,
  NavLabel,
  NavList,
  Page,
  PageActions,
  type IconName,
  type PageProps,
} from "@spiraldb/appkit";

import type { SinkView } from "./routes.ts";
import { ExplorationVisibility } from "./queries.ts";
import "./shell.css";

export type ConsolePage = SinkView | "Setup";

const PRODUCT = "Observability";
const SIDEBAR_STORAGE_KEY = "o11y.sidebar";

/**
 * An explorer's controls, such as its time range and Search button, in the page header. The
 * explorers stay mounted while another is shown, so only the visible one renders them.
 */
export function ExplorerActions({ children }: { children: ReactNode }) {
  const isVisible = useContext(ExplorationVisibility);
  return isVisible ? <PageActions>{children}</PageActions> : null;
}

/** Who is signed in, and to which Organization, for the top bar's account menu. */
export interface ConsoleAccount {
  userId?: string;
  name?: string;
  email?: string;
  picture?: string;
  /** With it, appkit's menu shows the Organization and offers Switch organization. */
  organization?: AccountOrganization;
  onSignOut: () => void;
}

const viewIcons: Record<SinkView, IconName> = {
  Logs: "list-ordered",
  Traces: "waveform",
  Metrics: "chart-line",
  Manage: "settings",
};

/**
 * The signed-in console: appkit's top bar with the sink switcher and the account menu, the
 * sink's views in the sidebar, and one page with the view's title, facts and actions.
 */
export function ConsoleShell({
  viewPath,
  showTraces,
  onMetricsIntent,
  current,
  title,
  meta,
  layout,
  sinkSwitcher,
  account,
  children,
}: {
  /** Where the current sink's views are; without a sink, the views are disabled. */
  viewPath?: (view: SinkView) => string;
  showTraces?: boolean;
  onMetricsIntent?: () => void;
  current?: ConsolePage;
  title: string;
  meta?: ReactNode;
  layout: PageProps["layout"];
  sinkSwitcher?: ReactNode;
  account?: ConsoleAccount;
  children: ReactNode;
}) {
  const view = (name: SinkView, label: string = name) =>
    viewPath ? (
      <NavItem icon={viewIcons[name]} current={current === name} asChild>
        <Link
          to={viewPath(name)}
          onPointerEnter={name === "Metrics" ? onMetricsIntent : undefined}
          onFocus={name === "Metrics" ? onMetricsIntent : undefined}
        >
          {label}
        </Link>
      </NavItem>
    ) : (
      <NavItem icon={viewIcons[name]} disabled title={`${label}: choose a sink first`}>
        {label}
      </NavItem>
    );
  return (
    <AppShell
      product={PRODUCT}
      homeHref="/"
      storageKey={SIDEBAR_STORAGE_KEY}
      topbar={sinkSwitcher}
      actions={account ? <ConsoleAccountMenu account={account} /> : undefined}
      navigation={
        <NavList aria-label="Workspace">
          <NavLabel>Signals</NavLabel>
          {view("Logs")}
          {showTraces ? view("Traces") : null}
          {view("Metrics")}
          <NavLabel>Sink</NavLabel>
          {view("Manage", "Settings")}
        </NavList>
      }
    >
      <Page
        layout={layout}
        title={title}
        description={meta}
      >
        {children}
      </Page>
    </AppShell>
  );
}

/** A signed-in page outside a sink, such as Organization access: the top bar and one page. */
export function AccountPage({
  account,
  title,
  meta,
  children,
}: {
  account: ConsoleAccount;
  title: string;
  meta?: ReactNode;
  children: ReactNode;
}) {
  return (
    <AppShell product={PRODUCT} homeHref="/" actions={<ConsoleAccountMenu account={account} />}>
      <Page title={title} description={meta}>
        {children}
      </Page>
    </AppShell>
  );
}

export interface SinkChoice {
  id: string;
  name: string;
  /** The sink's Project and branch, shown beside its name. */
  detail?: string;
}

/**
 * The sink switcher in the top bar. Everything in the sidebar, from Logs to Settings, belongs
 * to the chosen sink; the menu lists the sinks and ends with New sink.
 */
export function SinkSwitcher({
  name,
  detail,
  sinks,
  currentId,
  onSelect,
  onNewSink,
  onLoadMore,
  loadingMore,
}: {
  name: string;
  detail?: string;
  sinks: SinkChoice[];
  currentId?: string;
  onSelect: (sinkId: string) => void;
  onNewSink: () => void;
  onLoadMore?: () => void;
  loadingMore?: boolean;
}) {
  return (
    <Menu.Root>
      <Menu.Trigger asChild>
        <button
          type="button"
          className="sink-switch"
          aria-label={`Sink: ${name}`}
          title={detail ? `${name} · ${detail}` : name}
        >
          <span className="sink-switch-mark" aria-hidden="true">
            {name.trim().charAt(0).toUpperCase() || "?"}
          </span>
          <span className="sink-switch-name" aria-hidden="true">{name}</span>
          {detail ? (
            <span className="sink-switch-detail" aria-hidden="true">{detail}</span>
          ) : null}
          <Icon name="chevron-down" size={14} />
        </button>
      </Menu.Trigger>
      <Menu.Content side="bottom" align="start" className="sink-menu">
        {sinks.length ? (
          <>
            <Menu.Label>Sinks</Menu.Label>
            <Menu.RadioGroup value={currentId ?? ""} onValueChange={onSelect}>
              {sinks.map((sink) => (
                <Menu.RadioItem
                  key={sink.id}
                  value={sink.id}
                  data-sink-id={sink.id}
                  hint={sink.detail}
                >
                  {sink.name}
                </Menu.RadioItem>
              ))}
            </Menu.RadioGroup>
            {onLoadMore ? (
              <Menu.Item
                disabled={loadingMore}
                onSelect={(event) => {
                  // Keep the menu open so the next page appears in place.
                  event.preventDefault();
                  onLoadMore();
                }}
              >
                {loadingMore ? "Loading sinks…" : "Load more sinks"}
              </Menu.Item>
            ) : null}
            <Menu.Separator />
          </>
        ) : null}
        <Menu.Item icon={<Icon name="plus" size={16} />} onSelect={onNewSink}>
          New sink
        </Menu.Item>
      </Menu.Content>
    </Menu.Root>
  );
}

/**
 * Appkit's account menu with the console's actions: who is signed in, the theme choice,
 * documentation, switching Organization and signing out.
 */
function ConsoleAccountMenu({ account }: { account: ConsoleAccount }) {
  return (
    <AccountMenu
      name={account.name ?? account.email ?? "Signed in with Spiral"}
      details={account.name && account.email ? <span>{account.email}</span> : undefined}
      userId={account.userId}
      picture={account.picture}
      organization={account.organization}
      onSignOut={account.onSignOut}
    >
      <Menu.Item
        aria-label="Documentation (opens in a new tab)"
        hint={<Icon name="external-link" size={12} />}
        onSelect={() => {
          window.open("/docs", "_blank", "noopener,noreferrer");
        }}
      >
        Documentation
      </Menu.Item>
      <Menu.Item
        aria-label="Contribute (requires repository access)"
        hint={<Icon name="external-link" size={12} />}
        onSelect={() => {
          window.open("https://github.com/spiraldb/o11y.spiral.build", "_blank", "noopener,noreferrer");
        }}
      >
        Contribute
      </Menu.Item>
    </AccountMenu>
  );
}
