import {
  createContext,
  useContext,
  useState,
  type ReactNode,
} from "react";
import { createPortal } from "react-dom";
import { Link } from "react-router";
import { Menu } from "@spiraldb/react/controls";
import {
  AppShell,
  Icon,
  NavItem,
  NavLabel,
  NavList,
  Page,
  useAppearancePreference,
  type AppearancePreference,
  type IconName,
  type PageProps,
} from "@spiraldb/appkit";

import { sinkPath, type SinkView } from "./routes.ts";
import { ExplorationVisibility } from "./queries.ts";
import "./shell.css";

export type ConsolePage = SinkView | "Setup";

const PRODUCT = "Observability";
const SIDEBAR_STORAGE_KEY = "o11y.sidebar";

const PageActionsSlot = createContext<HTMLElement | null>(null);

/**
 * Puts a page's own actions, such as an explorer's time range and Run button, in the page
 * header. Outside the console, and in an explorer kept mounted while another is shown, they
 * render where they are written.
 */
export function PageActions({ children }: { children: ReactNode }) {
  const slot = useContext(PageActionsSlot);
  const visible = useContext(ExplorationVisibility);
  return slot && visible ? createPortal(children, slot) : <>{children}</>;
}

/** Who is signed in and the account actions the top bar's menu offers. */
export interface ConsoleAccount {
  identity?: string;
  onChangeOrganization: () => void;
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
  sinkId,
  current,
  title,
  meta,
  layout,
  sinkSwitcher,
  account,
  children,
}: {
  sinkId?: string;
  current?: ConsolePage;
  title: string;
  meta?: ReactNode;
  layout: PageProps["layout"];
  sinkSwitcher?: ReactNode;
  account?: ConsoleAccount;
  children: ReactNode;
}) {
  const [actionsSlot, setActionsSlot] = useState<HTMLElement | null>(null);
  const view = (name: SinkView, label: string = name) =>
    sinkId ? (
      <NavItem icon={viewIcons[name]} current={current === name} asChild>
        <Link to={sinkPath(sinkId, name)}>{label}</Link>
      </NavItem>
    ) : (
      <NavItem
        icon={viewIcons[name]}
        disabled
        className="nav-unavailable"
        title={`${label}: choose a sink first`}
      >
        {label}
      </NavItem>
    );
  return (
    <AppShell
      product={PRODUCT}
      storageKey={SIDEBAR_STORAGE_KEY}
      topbar={sinkSwitcher}
      actions={account ? <AccountMenu account={account} /> : undefined}
      navigation={
        <NavList aria-label="Workspace">
          <NavLabel>Signals</NavLabel>
          {view("Logs")}
          {view("Traces")}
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
        // The explorers portal their controls here; see PageActions.
        actions={<div className="page-actions" ref={setActionsSlot} />}
      >
        <PageActionsSlot.Provider value={actionsSlot}>
          {children}
        </PageActionsSlot.Provider>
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
    <AppShell product={PRODUCT} actions={<AccountMenu account={account} />}>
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

const themeLabels: Record<AppearancePreference, string> = {
  system: "System",
  light: "Light",
  dark: "Dark",
};

function AccountMenu({ account }: { account: ConsoleAccount }) {
  const appearance = useAppearancePreference();
  const identity = account.identity ?? "Signed in with Spiral";
  return (
    <Menu.Root>
      <Menu.Trigger asChild>
        <button
          type="button"
          className="account-trigger"
          aria-label="Account, theme and help"
          title={identity}
        >
          <span className="account-avatar" aria-hidden="true">
            {identity.trim().charAt(0).toUpperCase()}
          </span>
          <span className="account-name">{identity}</span>
        </button>
      </Menu.Trigger>
      <Menu.Content side="bottom" align="end" className="account-menu">
        <Menu.Label>{identity}</Menu.Label>
        {appearance ? (
          <>
            <Menu.Separator />
            <Menu.Label>Theme</Menu.Label>
            <Menu.RadioGroup
              value={appearance.preference}
              onValueChange={(value) =>
                appearance.setPreference(value as AppearancePreference)
              }
            >
              {(Object.keys(themeLabels) as AppearancePreference[]).map(
                (choice) => (
                  <Menu.RadioItem key={choice} value={choice}>
                    {themeLabels[choice]}
                  </Menu.RadioItem>
                ),
              )}
            </Menu.RadioGroup>
          </>
        ) : null}
        <Menu.Separator />
        <Menu.Item
          aria-label="Documentation (opens in a new tab)"
          hint={<Icon name="external-link" size={12} />}
          onSelect={() => {
            window.open("/docs", "_blank", "noopener,noreferrer");
          }}
        >
          Documentation
        </Menu.Item>
        <Menu.Separator />
        <Menu.Item onSelect={account.onChangeOrganization}>
          Change Organization
        </Menu.Item>
        <Menu.Item onSelect={account.onSignOut}>Sign out</Menu.Item>
      </Menu.Content>
    </Menu.Root>
  );
}
