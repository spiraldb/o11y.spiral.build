import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter } from "react-router";
import { Theme } from "@spiraldb/react/theme";
import "@spiraldb/react/styles.css";

import { App, Brand, DocumentationLink } from "./App.tsx";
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
        <Theme appearance="dark">
          <Documentation brand={<Brand />} />
        </Theme>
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
          <Theme appearance="dark">
            <div className="application">
              <header className="masthead">
                <Brand />
                <DocumentationLink />
              </header>
              <main>
                <p role="status">Completing Spiral sign-in…</p>
              </main>
            </div>
          </Theme>,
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
      <Theme appearance="dark" density="compact">
        <BrowserRouter>
          <App
            runtime={runtime}
            configurationError={configurationError}
            callbackFailure={callbackFailure}
          />
        </BrowserRouter>
      </Theme>
    </StrictMode>,
  );
}
void start();
