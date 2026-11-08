import { useEffect, useState } from "react";

import { O11yClient } from "@o11y/api";

type Availability = "checking" | "online" | "unavailable";

export function App() {
  const [availability, setAvailability] = useState<Availability>("checking");

  useEffect(() => {
    const controller = new AbortController();
    const client = new O11yClient(window.location.origin);
    client.getHealth({ signal: controller.signal }).then(
      (health) => {
        if (!controller.signal.aborted) {
          setAvailability(health.status === "alive" ? "online" : "unavailable");
        }
      },
      () => {
        if (!controller.signal.aborted) setAvailability("unavailable");
      },
    );
    return () => controller.abort();
  }, []);

  return (
    <div className="application">
      <header className="masthead">
        <a className="brand" href="/" aria-label="Spiral Observability home">
          <span className="brand-mark" aria-hidden="true">S</span>
          <span>Spiral <strong>Observability</strong></span>
        </a>
        <span className={`availability ${availability}`} role="status">
          <span className="status-dot" aria-hidden="true" />
          {availability === "checking" ? "Connecting" : availability === "online" ? "Application online" : "Application unavailable"}
        </span>
      </header>
      <main>
        <span className="eyebrow">Your telemetry. Your Spiral Organization.</span>
        <h1>A connected view of<br />your systems.</h1>
        <p className="introduction">
          Explore logs, metrics, and traces together, with data stored in your own Spiral Projects.
        </p>
        <section className="connect-card" aria-labelledby="connect-heading">
          <div>
            <h2 id="connect-heading">Connect your Organization</h2>
            <p>Sign in with Spiral to configure sinks and open your observability workspace.</p>
          </div>
          <button type="button" disabled aria-describedby="sign-in-status">Sign in with Spiral</button>
          <p id="sign-in-status" className="connection-note">Sign-in is not configured for this deployment.</p>
        </section>
      </main>
      <footer>Built on Spiral · Open source observability</footer>
    </div>
  );
}
