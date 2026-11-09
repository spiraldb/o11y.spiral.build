// @vitest-environment jsdom
import { fireEvent, screen, within } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";

import { fixture, platformResponse, resetRuntimeFixtures, show, signedIn } from "./test-support.tsx";

afterEach(resetRuntimeFixtures);

it("keeps Organization switching available without exposing the Organization ID in the header", async () => {
  const f = fixture(signedIn);
  show(f.runtime);
  // With no sinks yet, the console opens sink setup.
  await screen.findByRole("heading", { name: "Create a logs sink" });
  const header = within(screen.getByRole("banner"));
  await header.findByText("Alex");
  expect(header.queryByText(/org_one/)).toBeNull();
  expect(header.queryByTitle("org_one")).toBeNull();
  fireEvent.click(header.getByRole("button", { name: "Change Organization" }));
  expect(f.signIn).toHaveBeenCalledWith({ prompt: "consent", returnTo: "/" });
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
