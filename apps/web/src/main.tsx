import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { Theme } from "@spiraldb/react/theme";

import "@spiraldb/react/styles.css";

import { App } from "./App.tsx";
import "./styles.css";

const root = document.getElementById("root");
if (!root) throw new Error("Application root is missing");

createRoot(root).render(
  <StrictMode>
    <Theme appearance="dark">
      <App />
    </Theme>
  </StrictMode>,
);
