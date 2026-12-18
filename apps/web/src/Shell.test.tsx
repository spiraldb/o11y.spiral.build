// @vitest-environment jsdom
import { fireEvent, render, screen, within } from "@testing-library/react";
import { BrowserRouter } from "react-router";
import { afterEach, expect, it } from "vitest";

import { App } from "./App.tsx";
import { APPEARANCE_STORAGE_KEY } from "./appearance-storage.ts";
import {
  fixture,
  logResponse,
  openAccountMenu,
  platformResponse,
  press,
  resetRuntimeFixtures,
  signedIn,
  sink,
} from "./test-support.tsx";

afterEach(() => {
  resetRuntimeFixtures();
  localStorage.clear();
});

async function withSink(input: RequestInfo | URL) {
  const path = new URL(String(input)).pathname;
  if (path === "/api/sinks/list") return Response.json({ sinks: [sink] });
  if (path === `/api/sinks/${sink.id}`) return Response.json(sink);
  if (path.endsWith("/logs/search")) return Response.json(logResponse());
  return platformResponse(input);
}

function showConsole() {
  const f = fixture(signedIn, withSink);
  return render(
    <BrowserRouter>
      <App runtime={f.runtime} />
    </BrowserRouter>,
  );
}

it("keeps the viewer's theme choice for the next visit", async () => {
  const { container, unmount } = showConsole();
  await screen.findByRole("heading", { name: "Explore logs" });
  const theme = () =>
    container.querySelector(".sp-app-theme")?.getAttribute("data-appearance");
  // `SpiralApp` follows the system appearance, which is light where there is no matchMedia.
  expect(theme()).toBe("light");
  fireEvent.click(
    within(await openAccountMenu()).getByRole("menuitemradio", {
      name: "Dark",
    }),
  );
  expect(theme()).toBe("dark");
  expect(localStorage.getItem(APPEARANCE_STORAGE_KEY)).toBe("dark");
  unmount();

  showConsole();
  await screen.findByRole("heading", { name: "Explore logs" });
  expect(
    document.querySelector(".sp-app-theme")?.getAttribute("data-appearance"),
  ).toBe("dark");
});

it("lets a signed-out visitor pick the theme the console will open with", async () => {
  fixture();
  render(
    <BrowserRouter>
      <App />
    </BrowserRouter>,
  );
  const themes = within(await screen.findByRole("radiogroup", { name: "Theme" }));
  expect(themes.getByRole("radio", { name: "System" })).toBeTruthy();
  await press(themes.getByRole("radio", { name: "Dark" }));
  expect(
    themes.getByRole("radio", { name: "Dark" }).getAttribute("aria-checked"),
  ).toBe("true");
  expect(
    document.querySelector(".sp-app-theme")?.getAttribute("data-appearance"),
  ).toBe("dark");
  expect(localStorage.getItem(APPEARANCE_STORAGE_KEY)).toBe("dark");
});

it("collapses the sidebar with [ except while typing, and remembers it", async () => {
  const { container, unmount } = showConsole();
  await screen.findByRole("heading", { name: "Explore logs" });
  const mode = () =>
    container.querySelector(".sp-app-shell")?.getAttribute("data-layout");
  expect(mode()).toBe("full");

  fireEvent.keyDown(screen.getByRole("textbox", { name: "Body contains" }), {
    key: "[",
  });
  expect(mode()).toBe("full");

  fireEvent.keyDown(document.body, { key: "[" });
  expect(mode()).toBe("rail");
  expect(localStorage.getItem("o11y.sidebar")).toBe("rail");
  // Collapsed rows keep their names for assistive technology.
  expect(screen.getByRole("link", { name: "Metrics" })).toBeTruthy();
  unmount();

  const again = showConsole();
  await screen.findByRole("heading", { name: "Explore logs" });
  expect(
    again.container.querySelector(".sp-app-shell")?.getAttribute("data-layout"),
  ).toBe("rail");
  fireEvent.click(screen.getByRole("button", { name: "Expand sidebar" }));
  expect(localStorage.getItem("o11y.sidebar")).toBe("full");
});
