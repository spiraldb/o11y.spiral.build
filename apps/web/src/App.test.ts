import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { Theme } from "@spiraldb/react/theme";
import { describe, expect, it } from "vitest";

import { App } from "./App.tsx";

describe("application shell", () => {
  it("renders the shared Spiral theme and controls without implying sign-in is configured", () => {
    const markup = renderToStaticMarkup(
      createElement(Theme, { appearance: "dark" }, createElement(App)),
    );
    expect(markup).toContain('class="sp-theme"');
    expect(markup).toContain('data-appearance="dark"');
    expect(markup).toContain("sp-button connect-action");
    expect(markup).toContain("sp-status");
    expect(markup).toContain("disabled");
    expect(markup).toContain("Sign-in is not configured for this deployment.");
    expect(markup).toContain("Connect your Organization");
  });
});
