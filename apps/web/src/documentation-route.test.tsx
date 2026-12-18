// @vitest-environment jsdom
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import { BrowserRouter } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";

import { App } from "./App.tsx";
import {
  fixture,
  openAccountMenu,
  resetRuntimeFixtures,
  show,
  signedIn,
} from "./test-support.tsx";

async function expectDocumentationLinks() {
  // `SpiralApp`'s signed-out splash offers the guide beside signing in, in a new tab.
  const link = await screen.findByRole("link", { name: /^Documentation/ });
  expect(link.getAttribute("href")).toBe("/docs");
  expect(link.getAttribute("target")).toBe("_blank");
  expect(link.getAttribute("rel")?.split(" ")).toContain("noopener");
}

const roots = vi.hoisted(() => [] as (() => void)[]);
vi.mock("react-dom/client", async (original) => {
  const actual = await original<typeof import("react-dom/client")>();
  return {
    ...actual,
    createRoot: (...args: Parameters<typeof actual.createRoot>) => {
      const root = actual.createRoot(...args);
      roots.push(() => root.unmount());
      return root;
    },
  };
});

afterEach(() => {
  act(() => {
    roots.splice(0).forEach((unmount) => unmount());
  });
  cleanup();
  resetRuntimeFixtures();
  window.history.replaceState(null, "", "/");
  vi.clearAllMocks();
});

describe("public documentation", () => {
  it.each(["/docs", "/docs/"])("opens %s before deployment configuration or authentication", async (path) => {
    vi.resetModules();
    window.history.replaceState(null, "", path);
    const element = document.createElement("div");
    element.id = "root";
    document.body.append(element);
    // The guide reads only the session, for the top bar; the server answers it same-origin.
    const requests = vi
      .spyOn(globalThis, "fetch")
      .mockImplementation(async (input) =>
        new URL(String(input), window.location.origin).pathname === "/session"
          ? Response.json({ status: "anonymous", projects: [] })
          : Promise.reject(new Error("Unexpected request")),
      );
    try {
      await act(async () => {
        await import("./main.tsx");
      });
      expect(screen.getByRole("main")).toBeTruthy();
      expect(screen.getByRole("navigation")).toBeTruthy();
      const topbar = screen.getByRole("banner", { name: "Observability" });
      const home = within(topbar).getByRole("link", {
        name: "Spiral Observability home",
      });
      expect(home.getAttribute("href")).toBe("/");
      // The guide follows the system appearance, which is light where there is no matchMedia.
      expect(element.querySelector(".sp-theme[data-appearance=light]")).not.toBeNull();
      // Opening the guide makes no Spiral request: a runtime is only configured.
      expect(requests.mock.calls.map(([input]) => new URL(String(input), window.location.origin).pathname)).toEqual(
        expect.arrayContaining(["/session"]),
      );
      expect(
        requests.mock.calls.every(([input]) => new URL(String(input), window.location.origin).pathname === "/session"),
      ).toBe(true);
    } finally {
      requests.mockRestore();
      element.remove();
    }
  });

  it("links to documentation when deployment configuration is missing", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async () =>
      Response.json({ status: "anonymous", projects: [] }),
    );
    render(
      <BrowserRouter>
        <App />
      </BrowserRouter>,
    );
    await expectDocumentationLinks();
  });

  it.each(["signed-out", "signed-in"] as const)("keeps documentation available while %s", async (status) => {
    const f = fixture(
      status === "signed-in" ? signedIn : { status: "signed-out" },
    );
    show(f.runtime);
    if (status === "signed-out") {
      await expectDocumentationLinks();
      return;
    }
    await screen.findByRole("heading", { name: "Create a sink" });
    // The signed-in console keeps documentation in the top bar's account menu.
    const open = vi.spyOn(window, "open").mockReturnValue(null);
    const menu = await openAccountMenu();
    fireEvent.click(
      within(menu).getByRole("menuitem", {
        name: "Documentation (opens in a new tab)",
      }),
    );
    expect(open).toHaveBeenCalledWith("/docs", "_blank", "noopener,noreferrer");
  });
});
