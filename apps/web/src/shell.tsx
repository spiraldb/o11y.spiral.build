import type { ReactNode } from "react";
import { Link } from "react-router";

import { sinkPath, type SinkView } from "./routes.ts";
import "./shell.css";

type RailView = SinkView | "Setup";

const icons: Record<SinkView | "New sink" | "Docs", ReactNode> = {
  Logs: <path d="M4 6h16M4 10h16M4 14h10M4 18h13" />,
  Traces: <path d="M4 5h9M7 10h11M9 15h6M12 20h8" />,
  Metrics: <path d="M4 19l5-7 4 4 7-10" />,
  Manage: (
    <path d="M4 7h16M4 12h16M4 17h16M8 5v4M15 10v4M11 15v4" />
  ),
  "New sink": <path d="M12 5v14M5 12h14" />,
  Docs: <path d="M6 4h9l3 3v13H6zM9 11h6M9 15h6" />,
};

function RailIcon({ name }: { name: keyof typeof icons }) {
  return (
    <svg
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.6"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      {icons[name]}
    </svg>
  );
}

/** Primary navigation: the sink's signal views, its settings, and a new sink. */
export function Rail({
  sinkId,
  current,
}: {
  sinkId?: string;
  current?: RailView;
}) {
  const view = (name: SinkView) =>
    sinkId ? (
      <Link
        className="rail-item"
        to={sinkPath(sinkId, name)}
        aria-current={current === name ? "page" : undefined}
      >
        <RailIcon name={name} />
        <span>{name}</span>
      </Link>
    ) : (
      <span className="rail-item" aria-disabled="true" title="Choose a sink first">
        <RailIcon name={name} />
        <span>{name}</span>
      </span>
    );
  return (
    <nav className="rail" aria-label="Workspace">
      <Link className="rail-brand" to="/" aria-label="Spiral Observability home">
        S
      </Link>
      {view("Logs")}
      {view("Traces")}
      {view("Metrics")}
      <span className="rail-separator" aria-hidden="true" />
      {view("Manage")}
      <Link
        className="rail-item"
        to="/setup"
        state={{ setupOpenedFromSink: sinkId !== undefined }}
        aria-current={current === "Setup" ? "page" : undefined}
      >
        <RailIcon name="New sink" />
        <span>New sink</span>
      </Link>
      <span className="rail-grow" />
      <a
        className="rail-item"
        href="/docs"
        target="_blank"
        rel="noopener noreferrer"
        aria-label="Documentation (opens in a new tab)"
        title="Opens in a new tab"
      >
        <RailIcon name="Docs" />
        <span>Docs</span>
      </a>
    </nav>
  );
}

/** The signed-in console: a rail, a one-line top bar, and a content area that fills the window. */
export function ConsoleShell({
  rail,
  topbar,
  children,
}: {
  rail: ReactNode;
  topbar: ReactNode;
  children: ReactNode;
}) {
  return (
    <div className="console">
      {rail}
      <div className="console-main">
        <header className="topbar">{topbar}</header>
        <main className="console-content">{children}</main>
      </div>
    </div>
  );
}
