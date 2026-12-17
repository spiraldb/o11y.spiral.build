import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter } from "react-router";
// Appkit's stylesheet first: it fixes the cascade layer order for both.
import "@spiraldb/appkit/styles.css";
import "@spiraldb/react/styles.css";
import { AppTheme } from "@spiraldb/appkit";

import { App } from "./App.tsx";
import { trackPageview } from "./analytics.ts";
import { APPEARANCE_STORAGE_KEY } from "./appearance-storage.ts";
import { configuration, createRuntime } from "./auth.ts";
import { Documentation } from "./documentation.tsx";
import "./styles.css";

const element = document.getElementById("root");
if (!element) throw new Error("Application root is missing");
const root = createRoot(element);

function start() {
  // Documentation is public even when deployment settings or sign-in are unavailable.
  if (
    window.location.pathname === "/docs" ||
    window.location.pathname === "/docs/"
  ) {
    void trackPageview("/docs");
    root.render(
      <StrictMode>
        <AppTheme storageKey={APPEARANCE_STORAGE_KEY}>
          <Documentation />
        </AppTheme>
      </StrictMode>,
    );
    return;
  }
  let runtime;
  let configurationError;
  try {
    const config = configuration(import.meta.env, window.location.origin);
    if (config) runtime = createRuntime(config);
  } catch {
    configurationError =
      "The deployment’s Spiral configuration is invalid. Check its client ID and endpoint settings.";
  }
  root.render(
    <StrictMode>
      <AppTheme storageKey={APPEARANCE_STORAGE_KEY} density="compact">
        <BrowserRouter>
          <App runtime={runtime} configurationError={configurationError} />
        </BrowserRouter>
      </AppTheme>
    </StrictMode>,
  );
}
start();
