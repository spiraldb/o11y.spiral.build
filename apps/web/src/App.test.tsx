// @vitest-environment jsdom
import { StrictMode } from "react";
import { BrowserRouter } from "react-router";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { Theme } from "@spiraldb/react/theme";
import { AuthError } from "@spiraldb/sdk";
import { afterEach, describe, expect, it, vi } from "vitest";

import { App } from "./App.tsx";
import { sinkPath } from "./routes.ts";
import {
  fixture,
  installation,
  logResponse,
  openAccountMenu,
  openSinkView,
  platformResponse,
  resetRuntimeFixtures,
  sink,
  show,
  signedIn,
} from "./test-support.tsx";

afterEach(resetRuntimeFixtures);

describe("browser-authenticated application", () => {
  it("keeps an unconfigured deployment honest and uses the shared theme", () => {
    const { container } = show();
    expect(
      container.querySelector(".sp-theme[data-appearance=dark]"),
    ).not.toBeNull();
    expect(
      (
        screen.getByRole("button", {
          name: "Sign in with Spiral",
        }) as HTMLButtonElement
      ).disabled,
    ).toBe(true);
    expect(screen.getByText(/Sign-in is not configured/)).toBeTruthy();
  });

  it("uses SDK sign-in, waits during restore, and offers recovery after auth failure", async () => {
    const f = fixture({ status: "restoring" });
    show(f.runtime);
    // A restoring session waits on a loading screen, not the signed-out splash.
    expect(await screen.findByText("Loading Spiral Observability…")).toBeTruthy();
    expect(screen.queryByRole("button", { name: /Sign in with Spiral/ })).toBeNull();
    act(() => f.emit({ status: "signed-out" }));
    fireEvent.click(
      screen.getByRole("button", { name: /Sign in with Spiral/ }),
    );
    await waitFor(() =>
      expect(f.signIn).toHaveBeenCalledWith({ returnTo: "/" }),
    );
    act(() =>
      f.emit({
        status: "error",
        error: new AuthError("invalid_grant", "SDK failure"),
      }),
    );
    expect(screen.getByText("Sign-in needs attention")).toBeTruthy();
  });

  it("asks the SDK to return to the workspace link that prompted sign-in", async () => {
    const destination = sinkPath(sink.id, "Metrics") + "?from=link#filters";
    window.history.replaceState(null, "", destination);
    const f = fixture();
    show(f.runtime);
    fireEvent.click(screen.getByRole("button", { name: "Sign in with Spiral" }));
    await waitFor(() =>
      expect(f.signIn).toHaveBeenCalledWith({ returnTo: destination }),
    );
  });

  it("uses verified installation setup links and the cookie binding for platform requests", async () => {
    const f = fixture(signedIn, async (input) =>
      String(input).includes("/project-sink-setups/") ? new Response(null, {status: 412}) : platformResponse(input),
    );
    show(f.runtime);
    fireEvent.change(await screen.findByLabelText("Service account unique ID"), { target: {value:"1234"} });
    fireEvent.click(screen.getByRole("button", {name: "Set up in Spiral"}));
    const setup = await screen.findByRole("link", { name: "Configure access" });
    expect(setup.getAttribute("href")).toBe(installation.configurationUrl);
    const calls = f.request.mock.calls.filter(([input]) =>
      String(input).includes("/api/apps/user/installation"),
    );
    expect(calls.length).toBeGreaterThan(0);
    expect(new Headers(calls[0][1]?.headers).get("x-o11y-session")).toBe("test-binding");
    fireEvent.click(
      within(await openAccountMenu()).getByRole("menuitem", { name: "Sign out" }),
    );
    await waitFor(() => expect(f.signOut).toHaveBeenCalledOnce());
    expect(screen.queryByRole("link", { name: "Configure access" })).toBeNull();
    expect(screen.getByRole("button", { name: /Sign in with Spiral/ })).toBeTruthy();
  });

  it("opens the authenticated workspace under the production StrictMode tree", async () => {
    const f = fixture(signedIn, async (input) => {
      const path = new URL(String(input)).pathname;
      if (path === "/api/sinks/list") return Response.json({ sinks: [sink] });
      if (path === `/api/sinks/${sink.id}`) return Response.json(sink);
      if (path.endsWith("/logs/search")) return Response.json(logResponse());
      return platformResponse(input);
    });
    render(
      <StrictMode>
        <Theme appearance="dark">
          <BrowserRouter>
            <App runtime={f.runtime} />
          </BrowserRouter>
        </Theme>
      </StrictMode>,
    );
    await screen.findByRole("heading", { name: "Explore logs" });
    expect(screen.queryByRole("link", { name: "Configure access" })).toBeNull();
    await openSinkView("Manage");
    expect(screen.getByRole("link", { name: "Configure access" }).getAttribute("href"))
      .toBe(installation.configurationUrl);
    await screen.findByText("No logs matched");
  });

  it("does not restore retired installation results after sign-out", async () => {
    let resolve!: (value: Response) => void;
    const pending = new Promise<Response>((done) => {
      resolve = done;
    });
    const f = fixture(signedIn, async (input) =>
      String(input).endsWith("/userinfo")
        ? Response.json({ sub: "user_one" })
        : pending,
    );
    show(f.runtime);
    await waitFor(() => expect(f.request).toHaveBeenCalled());
    act(() => f.emit({ status: "signed-out" }));
    await act(async () => {
      resolve(Response.json(installation));
      await pending;
    });
    expect(screen.queryByRole("link", { name: "Configure access" })).toBeNull();
    expect(screen.getByRole("button", { name: /Sign in with Spiral/ })).toBeTruthy();
  });

  it("shows installation failures without inventing setup or tenant data", async () => {
    const f = fixture(signedIn, async (input) =>
      String(input).endsWith("/userinfo")
        ? Response.json({ sub: "user_one" })
        : new Response("unavailable", {
            status: 503,
            headers: { "retry-after": "0" },
          }),
    );
    show(f.runtime);
    await screen.findByText("Could not check installation");
    expect(
      screen.getByText("The service is unavailable. Try again shortly."),
    ).toBeTruthy();
    expect(screen.queryByRole("link", { name: "Configure access" })).toBeNull();
  });
});
