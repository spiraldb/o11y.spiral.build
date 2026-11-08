// @vitest-environment jsdom
import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { App } from "./App.tsx";
import { fixture, resetRuntimeFixtures, show, signedIn } from "./test-support.tsx";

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
    expect(
      screen.getAllByRole("link", { name: "Documentation" })
        .every((link) => link.getAttribute("href") === "/docs"),
    ).toBe(true);
    expect(
      screen.getByRole("banner").querySelector('a[href="/docs"]'),
    ).not.toBeNull();
    expect(
      screen.getByRole("contentinfo").querySelector('a[href="/docs"]'),
    ).not.toBeNull();
  });

  it.each(["signed-out", "signed-in"] as const)("keeps documentation available while %s", (status) => {
    const f = fixture(
      status === "signed-in" ? signedIn : { status: "signed-out" },
    );
    show(f.runtime);
    expect(
      screen.getByRole("banner").querySelector('a[href="/docs"]'),
    ).not.toBeNull();
    expect(
      screen.getByRole("contentinfo").querySelector('a[href="/docs"]'),
    ).not.toBeNull();
  });
});
