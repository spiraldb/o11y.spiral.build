// @vitest-environment jsdom
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { App } from "./App.tsx";
import {
  fixture,
  openAccountMenu,
  resetRuntimeFixtures,
  show,
  signedIn,
} from "./test-support.tsx";

function expectDocumentationLink(link: HTMLElement) {
  expect(link.getAttribute("href")).toBe("/docs");
  expect(link.getAttribute("target")).toBe("_blank");
  expect(link.getAttribute("rel")?.split(" ")).toContain("noopener");
  expect(link.getAttribute("title")).toBe("Opens in a new tab");
  expect(link.querySelector('svg[aria-hidden="true"]')).not.toBeNull();
}

function expectDocumentationLinks() {
  const links = screen.getAllByRole("link", {
    name: "Documentation (opens in a new tab)",
  });
  expect(links).toHaveLength(2);
  links.forEach(expectDocumentationLink);
  expect(screen.getByRole("banner").contains(links[0])).toBe(true);
  expect(screen.getByRole("contentinfo").contains(links[1])).toBe(true);
}

const auth = vi.hoisted(() => ({
  configuration: vi.fn(),
  createRuntime: vi.fn(),
  finishRedirect: vi.fn(),
}));
vi.mock("./auth.ts", async (original) => {
  const actual = await original<typeof import("./auth.ts")>();
  auth.configuration.mockImplementation(actual.configuration);
  auth.createRuntime.mockImplementation(actual.createRuntime);
  auth.finishRedirect.mockImplementation(actual.finishRedirect);
  return { ...actual, ...auth };
});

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
    const requests = vi
      .spyOn(globalThis, "fetch")
      .mockRejectedValue(new Error("Unexpected request"));
    try {
      await act(async () => {
        await import("./main.tsx");
      });
      expect(screen.getByRole("main")).toBeTruthy();
      expect(screen.getByRole("navigation")).toBeTruthy();
      expect(
        screen.getByRole("link", { name: "Spiral Observability home" })
          .getAttribute("href"),
      ).toBe("/");
      expect(element.querySelector(".sp-theme[data-appearance=dark]")).not.toBeNull();
      expect(auth.configuration).not.toHaveBeenCalled();
      expect(auth.createRuntime).not.toHaveBeenCalled();
      expect(auth.finishRedirect).not.toHaveBeenCalled();
      expect(requests).not.toHaveBeenCalled();
    } finally {
      requests.mockRestore();
      element.remove();
    }
  });

  it("links to documentation when deployment configuration is missing", () => {
    render(<App />);
    expectDocumentationLinks();
  });

  it.each(["signed-out", "signed-in"] as const)("keeps documentation available while %s", async (status) => {
    const f = fixture(
      status === "signed-in" ? signedIn : { status: "signed-out" },
    );
    show(f.runtime);
    if (status === "signed-out") {
      expectDocumentationLinks();
      return;
    }
    await screen.findByRole("heading", { name: "Create a logs sink" });
    // The signed-in console keeps documentation in the sidebar's account menu.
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
