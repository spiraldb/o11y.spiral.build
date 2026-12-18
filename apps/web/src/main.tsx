import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter } from "react-router";
// Appkit's stylesheet first: it fixes the cascade layer order for both.
import "@spiraldb/appkit/styles.css";
import "@spiraldb/react/styles.css";

import { App } from "./App.tsx";
import { configuration, createRuntime } from "./auth.ts";
import "./styles.css";

const element = document.getElementById("root");
if (!element) throw new Error("Application root is missing");

let runtime;
let configurationError;
try {
  const config = configuration(import.meta.env, window.location.origin);
  if (config) runtime = createRuntime(config);
} catch {
  configurationError =
    "The deployment’s Spiral configuration is invalid. Check its client ID and endpoint settings.";
}
createRoot(element).render(
  <StrictMode>
    <BrowserRouter>
      <App runtime={runtime} configurationError={configurationError} />
    </BrowserRouter>
  </StrictMode>,
);
