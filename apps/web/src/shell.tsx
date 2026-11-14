import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useState,
  type ReactNode,
} from "react";
import { createPortal } from "react-dom";
import { Link, useLocation } from "react-router";
import { Menu } from "@spiraldb/react/controls";

import {
  useAppearancePreference,
  type AppearancePreference,
} from "./appearance.tsx";
import { sinkPath, type SinkView } from "./routes.ts";
import { Glyph, Lockup } from "./wordmark.tsx";
import { ExplorationVisibility } from "./queries.ts";
import "./shell.css";

export type ConsolePage = SinkView | "Setup";

const PageActionsSlot = createContext<HTMLElement | null>(null);

/**
 * Puts a page's own actions, such as an explorer's time range and Run button, in the console
 * header. Outside the console, and in an explorer kept mounted while another is shown, they
 * render where they are written.
 */
export function PageActions({ children }: { children: ReactNode }) {
  const slot = useContext(PageActionsSlot);
  const visible = useContext(ExplorationVisibility);
  return slot && visible ? createPortal(children, slot) : <>{children}</>;
}

/** Who is signed in and the account actions the sidebar menu offers. */
export interface ConsoleAccount {
  identity?: string;
  onChangeOrganization: () => void;
  onSignOut: () => void;
}

const icons = {
  Logs: "M3 13h2v-2H3v2zm0 4h2v-2H3v2zm0-8h2V7H3v2zm4 4h14v-2H7v2zm0 4h14v-2H7v2zM7 7v2h14V7H7z",
  Traces: "M22 11V3h-7v3H9V3H2v8h7V8h2v10h4v3h7v-8h-7v3h-2V8h2v3z",
  Conversations: "M2 3h15v11H7l-5 4V3zm17 4h3v15l-5-4H9v-2h9l2 2V9h-1V7z",
  Metrics: "M3.5 18.49l6-6.01 4 4L22 6.92l-1.41-1.41-7.09 7.97-4-4L2 16.99z",
  Manage:
    "M19.43 12.98c.04-.32.07-.64.07-.98s-.03-.66-.07-.98l2.11-1.65a.5.5 0 0 0 .12-.64l-2-3.46a.5.5 0 0 0-.61-.22l-2.49 1a7.3 7.3 0 0 0-1.69-.98l-.38-2.65A.49.49 0 0 0 14 2h-4a.49.49 0 0 0-.49.42l-.38 2.65c-.61.25-1.17.59-1.69.98l-2.49-1a.5.5 0 0 0-.61.22l-2 3.46a.5.5 0 0 0 .12.64l2.11 1.65c-.04.32-.07.65-.07.98s.03.66.07.98l-2.11 1.65a.5.5 0 0 0-.12.64l2 3.46c.12.22.39.3.61.22l2.49-1c.52.4 1.08.73 1.69.98l.38 2.65c.03.24.24.42.49.42h4c.25 0 .46-.18.49-.42l.38-2.65c.61-.25 1.17-.59 1.69-.98l2.49 1c.23.09.49 0 .61-.22l2-3.46a.5.5 0 0 0-.12-.64l-2.11-1.65zM12 15.5a3.5 3.5 0 1 1 0-7 3.5 3.5 0 0 1 0 7z",
  Setup: "M19 13h-6v6h-2v-6H5v-2h6V5h2v6h6v2z",
  menu: "M3 18h18v-2H3v2zm0-5h18v-2H3v2zm0-7v2h18V6H3z",
  close: "M19 6.41 17.59 5 12 10.59 6.41 5 5 6.41 10.59 12 5 17.59 6.41 19 12 13.41 17.59 19 19 17.59 13.41 12z",
  updown: "M12 5.83 15.17 9l1.41-1.41L12 3 7.41 7.59 8.83 9 12 5.83zm0 12.34L8.83 15l-1.41 1.41L12 21l4.59-4.59L15.17 15 12 18.17z",
  more: "M6 10c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2zm12 0c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2zm-6 0c-1.1 0-2 .9-2 2s.9 2 2 2 2-.9 2-2-.9-2-2-2z",
};

function Icon({ name, small }: { name: keyof typeof icons; small?: boolean }) {
  return (
    <svg
      className={small ? "icon icon-sm" : "icon"}
      viewBox="0 0 24 24"
      fill="currentColor"
      aria-hidden="true"
      focusable="false"
    >
      <path d={icons[name]} />
    </svg>
  );
}

function ExternalIcon() {
  return (
    <svg
      aria-hidden="true"
      focusable="false"
      viewBox="0 0 16 16"
      width="12"
      height="12"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path d="M9.5 2.5h4v4m0-4L7.75 8.25M6.5 3.5h-4v10h10v-4" />
    </svg>
  );
}

const sidebarKey = "o11y.sidebar";

function storedCollapsed() {
  try {
    return localStorage.getItem(sidebarKey) === "rail";
  } catch {
    return false;
  }
}

function typing(target: EventTarget | null) {
  return (
    target instanceof HTMLElement &&
    (target.isContentEditable ||
      ["INPUT", "TEXTAREA", "SELECT"].includes(target.tagName))
  );
}

/**
 * The signed-in console: a sidebar for navigation, the sink and the account, and a page
 * with a one-line header. The sidebar collapses to icons on request and below 1200px,
 * and moves behind a menu button below 768px.
 */
export function ConsoleShell({
  sinkId,
  current,
  title,
  meta,
  actions,
  sinkSwitcher,
  account,
  children,
}: {
  sinkId?: string;
  current?: ConsolePage;
  title: string;
  meta?: ReactNode;
  actions?: ReactNode;
  sinkSwitcher?: ReactNode;
  account?: ConsoleAccount;
  children: ReactNode;
}) {
  const [collapsed, setCollapsed] = useState(storedCollapsed);
  const [drawer, setDrawer] = useState(false);
  const [actionsSlot, setActionsSlot] = useState<HTMLElement | null>(null);
  const { pathname } = useLocation();
  const toggle = useCallback(() => {
    setCollapsed((previous) => {
      try {
        localStorage.setItem(sidebarKey, previous ? "open" : "rail");
      } catch {
        // The choice still applies until reload.
      }
      return !previous;
    });
  }, []);
  useEffect(() => setDrawer(false), [pathname]);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") setDrawer(false);
      if (
        event.key === "[" &&
        !event.metaKey &&
        !event.ctrlKey &&
        !event.altKey &&
        !typing(event.target)
      ) {
        toggle();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [toggle]);

  const view = (name: SinkView, label: string = name) =>
    sinkId ? (
      <Link
        className="sidebar-row"
        to={sinkPath(sinkId, name)}
        aria-current={current === name ? "page" : undefined}
        title={label}
      >
        <Icon name={name} />
        <span className="sidebar-text">{label}</span>
      </Link>
    ) : (
      <span
        className="sidebar-row"
        aria-disabled="true"
        title={`${label}: choose a sink first`}
      >
        <Icon name={name} />
        <span className="sidebar-text">{label}</span>
      </span>
    );
  const toggleLabel = collapsed ? "Expand sidebar" : "Collapse sidebar";

  return (
    <div
      className="console"
      data-sidebar={collapsed ? "rail" : "open"}
      data-drawer={drawer ? "open" : "closed"}
    >
      <nav className="sidebar" id="console-sidebar" aria-label="Workspace">
        <div className="sidebar-brand">
          <Link className="sidebar-home" to="/" aria-label="Spiral Observability home">
            <Lockup product="Observability" size={16}>
              <Glyph size={22} />
            </Lockup>
          </Link>
          <button
            type="button"
            className="sidebar-close"
            aria-label="Close navigation"
            onClick={() => setDrawer(false)}
          >
            <Icon name="close" small />
          </button>
        </div>
        {sinkSwitcher ? <div className="sidebar-scope">{sinkSwitcher}</div> : null}
        <div className="sidebar-body">
          {view("Logs")}
          {view("Traces")}
          {view("Conversations")}
          {view("Metrics")}
          <span className="sidebar-gap" aria-hidden="true" />
          {view("Manage", "Settings")}
          <span className="sidebar-grow" />
        </div>
        {account ? (
          <div className="sidebar-foot">
            <AccountMenu account={account} />
          </div>
        ) : null}
      </nav>
      <button
        type="button"
        className="sidebar-scrim"
        aria-hidden="true"
        tabIndex={-1}
        onClick={() => setDrawer(false)}
      />
      <div className="console-main">
        <header className="page-head">
          <button
            type="button"
            className="page-menu"
            aria-label="Open navigation"
            aria-controls="console-sidebar"
            aria-expanded={drawer}
            onClick={() => setDrawer(true)}
          >
            <Icon name="menu" />
          </button>
          <button
            type="button"
            className="page-sidebar-toggle"
            aria-label={toggleLabel}
            aria-controls="console-sidebar"
            aria-expanded={!collapsed}
            title={`${toggleLabel} ([)`}
            onClick={toggle}
          >
            <svg viewBox="0 0 16 16" aria-hidden="true" focusable="false">
              <rect x="2" y="3" width="12" height="10" rx="1.5" />
              <path d="M6 3v10" />
            </svg>
          </button>
          <h1 className="page-title">{title}</h1>
          {meta ? <div className="page-meta">{meta}</div> : null}
          <span className="page-grow" />
          <div className="page-actions" ref={setActionsSlot}>
            {actions}
          </div>
        </header>
        <main className="console-content">
          <PageActionsSlot.Provider value={actionsSlot}>
            {children}
          </PageActionsSlot.Provider>
        </main>
      </div>
    </div>
  );
}

export interface SinkChoice {
  id: string;
  name: string;
  /** The sink's Project and branch, shown beside its name. */
  detail?: string;
}

/**
 * The sink switcher at the top of the sidebar. Everything below it, from Logs to Settings,
 * belongs to the chosen sink; the menu lists the sinks and ends with New sink.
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
          <span className="sink-switch-text" aria-hidden="true">
            <span className="sink-switch-name">{name}</span>
            {detail ? <span className="sink-switch-detail">{detail}</span> : null}
          </span>
          <span className="sink-switch-chevron" aria-hidden="true">
            <Icon name="updown" small />
          </span>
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
        <Menu.Item icon={<Icon name="Setup" small />} onSelect={onNewSink}>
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
          className="sidebar-account"
          aria-label="Account, theme and help"
          title={identity}
        >
          <span className="sidebar-avatar" aria-hidden="true">
            {identity.trim().charAt(0).toUpperCase()}
          </span>
          <span className="sidebar-text sidebar-account-name">{identity}</span>
          <Icon name="more" small />
        </button>
      </Menu.Trigger>
      <Menu.Content side="top" align="start" className="account-menu">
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
          hint={<ExternalIcon />}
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
