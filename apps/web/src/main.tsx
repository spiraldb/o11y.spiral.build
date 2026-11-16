import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter } from "react-router";
import "@spiraldb/react/styles.css";

import { App, Brand } from "./App.tsx";
import { AppearanceTheme } from "./appearance.tsx";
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
    root.render(
      <StrictMode>
        <AppearanceTheme>
          <Documentation brand={<Brand />} />
        </AppearanceTheme>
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
      <AppearanceTheme density="compact">
        <BrowserRouter>
          <App runtime={runtime} configurationError={configurationError} />
        </BrowserRouter>
      </AppearanceTheme>
    </StrictMode>,
  );
}
start();
