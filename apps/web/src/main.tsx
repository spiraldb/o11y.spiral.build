import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter } from "react-router";
import "@spiraldb/react/styles.css";

import { App, Brand, DocumentationLink } from "./App.tsx";
import { AppearanceTheme } from "./appearance.tsx";
import { configuration, createRuntime, finishRedirect } from "./auth.ts";
import { Documentation } from "./documentation.tsx";
import "./styles.css";

const element = document.getElementById("root");
if (!element) throw new Error("Application root is missing");
const root = createRoot(element);

async function start() {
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
  let callbackFailure;
  try {
    const config = configuration(import.meta.env, window.location.origin);
    if (config) {
      runtime = createRuntime(config);
      if (runtime.auth.isRedirect(window.location.href)) {
        root.render(
          <AppearanceTheme>
            <div className="application">
              <header className="masthead">
                <Brand />
                <DocumentationLink />
              </header>
              <main>
                <p role="status">Completing Spiral sign-in…</p>
              </main>
            </div>
          </AppearanceTheme>,
        );
        callbackFailure = await finishRedirect(
          runtime,
          window.location,
          window.history,
        );
      }
    }
  } catch {
    configurationError =
      "The deployment’s Spiral configuration is invalid. Check its client ID and endpoint settings.";
  }
  root.render(
    <StrictMode>
      <AppearanceTheme density="compact">
        <BrowserRouter>
          <App
            runtime={runtime}
            configurationError={configurationError}
            callbackFailure={callbackFailure}
          />
        </BrowserRouter>
      </AppearanceTheme>
    </StrictMode>,
  );
}
void start();
