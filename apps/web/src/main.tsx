import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter } from "react-router";
// Appkit's stylesheet first: it fixes the cascade layer order for both.
import "@spiraldb/appkit/styles.css";
import "@spiraldb/react/styles.css";
import { AppTheme, applyStoredAppearance } from "@spiraldb/appkit";

import { App } from "./App.tsx";
import { configuration, createRuntime } from "./auth.ts";
import { Documentation } from "./documentation.tsx";
import "./styles.css";

const APPEARANCE_STORAGE_KEY = "o11y.appearance";
// Without media queries (tests, very old browsers) the console keeps its dark default.
const defaultAppearance =
  typeof window.matchMedia === "function" ? "system" : "dark";

const element = document.getElementById("root");
if (!element) throw new Error("Application root is missing");
const root = createRoot(element);
applyStoredAppearance(APPEARANCE_STORAGE_KEY);

function start() {
  // Documentation is public even when deployment settings or sign-in are unavailable.
  if (
    window.location.pathname === "/docs" ||
    window.location.pathname === "/docs/"
  ) {
    root.render(
      <StrictMode>
        <AppTheme storageKey={APPEARANCE_STORAGE_KEY} appearance={defaultAppearance}>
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
      <AppTheme
        storageKey={APPEARANCE_STORAGE_KEY}
        appearance={defaultAppearance}
        density="compact"
      >
        <BrowserRouter>
          <App runtime={runtime} configurationError={configurationError} />
        </BrowserRouter>
      </AppTheme>
    </StrictMode>,
  );
}
start();
