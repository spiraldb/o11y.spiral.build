// @vitest-environment jsdom
import { fireEvent, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";

import {
  fixture,
  openAccountMenu,
  platformResponse,
  resetRuntimeFixtures,
  show,
  signedIn,
} from "./test-support.tsx";

afterEach(resetRuntimeFixtures);

it("keeps Organization switching available without exposing the Organization ID in the top bar", async () => {
  const f = fixture(signedIn);
  show(f.runtime);
  // With no sinks yet, the console opens sink setup.
  await screen.findByRole("heading", { name: "Create a logs sink" });
  const topbar = within(screen.getByRole("banner", { name: "Observability" }));
  await topbar.findByRole("button", { name: "Account menu for Alex" });
  expect(topbar.queryByText(/org_one/)).toBeNull();
  expect(topbar.queryByTitle("org_one")).toBeNull();
  const menu = within(await openAccountMenu());
  expect(menu.getByText("Alex")).toBeTruthy();
  expect(await menu.findByText("Analytical Engines")).toBeTruthy();
  expect(menu.queryByText(/org_one/)).toBeNull();
  // appkit signs in again through the backend, asking Spiral for its Organization chooser.
  let posted: Record<string, string> | undefined;
  const submit = vi
    .spyOn(HTMLFormElement.prototype, "submit")
    .mockImplementation(function (this: HTMLFormElement) {
      posted = {
        action: new URL(this.action).pathname,
        ...Object.fromEntries(new FormData(this) as unknown as Iterable<[string, string]>),
      };
    });
  fireEvent.click(menu.getByRole("menuitem", { name: "Switch organization" }));
  expect(posted).toMatchObject({ action: "/oauth/cookie/login", prompt: "select_account" });
  submit.mockRestore();
});

it("uses a descriptive heading while the Organization still needs installation", async () => {
  const f = fixture(signedIn, async (input) => {
    if (new URL(String(input)).pathname === "/api/apps/user/installation") {
      return Response.json({ installation: null });
    }
    return platformResponse(input);
  });
  show(f.runtime);
  await screen.findByRole("heading", { name: "Install Observability" });
  expect(screen.getByRole("heading", { level: 1, name: "Organization access" })).toBeTruthy();
  expect(screen.queryByRole("heading", { name: "org_one" })).toBeNull();
});
