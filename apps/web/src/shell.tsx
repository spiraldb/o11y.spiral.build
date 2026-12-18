import { useContext, type ReactNode } from "react";
import { Link } from "react-router";
import { Menu } from "@spiraldb/react/controls";
import {
  FrameNavigation,
  FrameScope,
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


/**
 * An explorer's controls, such as its time range and Search button, in the page header. The
 * explorers stay mounted while another is shown, so only the visible one renders them.
 */
export function ExplorerActions({ children }: { children: ReactNode }) {
  const isVisible = useContext(ExplorationVisibility);
  return isVisible ? <PageActions>{children}</PageActions> : null;
}

const viewIcons: Record<SinkView, IconName> = {
  Logs: "list-ordered",
  Traces: "waveform",
  Metrics: "chart-line",
  Manage: "settings",
};

/**
 * A sink's page: the sink switcher in the top bar, the sink's views in the sidebar, and one page
 * with the view's title, facts and actions. `SpiralApp` draws the frame around it.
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
    <>
      {sinkSwitcher ? <FrameScope>{sinkSwitcher}</FrameScope> : null}
      <FrameNavigation>
        <NavList aria-label="Workspace">
          <NavLabel>Signals</NavLabel>
          {view("Logs")}
          {showTraces ? view("Traces") : null}
          {view("Metrics")}
          <NavLabel>Sink</NavLabel>
          {view("Manage", "Settings")}
        </NavList>
      </FrameNavigation>
      <Page layout={layout} title={title} description={meta}>
        {children}
      </Page>
    </>
  );
}

/** The account menu's own items: the user guide and the source. */
export function AccountItems() {
  return (
    <>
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
    </>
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

