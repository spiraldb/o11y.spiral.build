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
import { finishRedirect } from "./auth.ts";
import { sinkPath } from "./routes.ts";
import {
  fixture,
  installation,
  logResponse,
  openAccountMenu,
  openSinkView,
  platformResponse,
  resetRuntimeFixtures,
  row,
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
    expect(screen.getByText("Loading Spiral Observability…")).toBeTruthy();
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

  it("returns to the requested workspace after completing a single-use callback", async () => {
    const f = fixture();
    window.history.replaceState(
      null,
      "",
      "/oauth/callback?state=opaque&code=one-use",
    );
    const destination = sinkPath(sink.id, "Traces") + "?from=log#result";
    const callback = vi
      .spyOn(f.runtime.auth, "handleRedirect")
      .mockResolvedValue({ returnTo: destination });
    await finishRedirect(f.runtime, window.location, window.history);
    render(
      <StrictMode>
        <Theme appearance="dark">
          <BrowserRouter>
            <App runtime={f.runtime} />
          </BrowserRouter>
        </Theme>
      </StrictMode>,
    );
    expect(callback).toHaveBeenCalledTimes(1);
    const { pathname, search, hash } = window.location;
    expect(pathname + search + hash).toBe(destination);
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

  it.each(["https://other.example/setup", "/oauth/callback", "/unrecognized"])(
    "falls back to home for an invalid callback destination %s",
    async (returnTo) => {
      const f = fixture();
      window.history.replaceState(null, "", "/oauth/callback?state=opaque&code=one-use");
      vi.spyOn(f.runtime.auth, "handleRedirect").mockResolvedValue({ returnTo });
      await finishRedirect(f.runtime, window.location, window.history);
      expect(window.location.pathname + window.location.search).toBe("/");
    },
  );

  it("uses verified installation setup links and the same delegated token for platform requests", async () => {
    const f = fixture(signedIn);
    show(f.runtime);
    const setup = await screen.findByRole("link", { name: "Configure access" });
    expect(setup.getAttribute("href")).toBe(installation.configurationUrl);
    const calls = f.request.mock.calls.filter(([input]) =>
      String(input).includes("/api/apps/user/installation"),
    );
    expect(calls.length).toBeGreaterThan(0);
    expect(new Headers(calls[0][1]?.headers).get("authorization")).toBe(
      "Bearer delegated-user-token",
    );
    fireEvent.click(
      within(await openAccountMenu()).getByRole("menuitem", { name: "Sign out" }),
    );
    await waitFor(() => expect(f.signOut).toHaveBeenCalledOnce());
    expect(screen.queryByRole("link", { name: "Configure access" })).toBeNull();
    expect(screen.getByRole("button", { name: /Sign in with Spiral/ })).toBeTruthy();
  });

  it("reports a failed callback even when the SDK retains an existing session", async () => {
    const f = fixture(signedIn);
    window.history.replaceState(
      null,
      "",
      "/oauth/callback?state=opaque&error=access_denied",
    );
    vi.spyOn(f.runtime.auth, "handleRedirect").mockRejectedValue(
      new AuthError("authorization_failed", "Denied"),
    );
    const failure = await finishRedirect(
      f.runtime,
      window.location,
      window.history,
    );
    render(
      <Theme appearance="dark">
        <BrowserRouter>
          <App runtime={f.runtime} callbackFailure={failure} />
        </BrowserRouter>
      </Theme>,
    );
    expect(screen.getByText("Spiral sign-in did not complete")).toBeTruthy();
    expect(window.location.search).toBe("");
    await screen.findByRole("link", { name: "Configure access" });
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

  it("resolves the SDK token again for each generated app request", async () => {
    const f = fixture(signedIn);
    vi.mocked(f.runtime.auth.getAccessToken)
      .mockResolvedValueOnce("first-delegated-token")
      .mockResolvedValueOnce("renewed-delegated-token");
    await f.runtime.api.listSinks({});
    await f.runtime.api.listSinks({});
    const tokens = f.request.mock.calls.map(([, init]) =>
      new Headers(init?.headers).get("authorization"),
    );
    expect(tokens).toEqual([
      "Bearer first-delegated-token",
      "Bearer renewed-delegated-token",
    ]);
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

  it("discards a previous Organization's in-flight logs after switching", async () => {
    let resolveLogs!: (response: Response) => void;
    const pendingLogs = new Promise<Response>((resolve) => {
      resolveLogs = resolve;
    });
    let logsSignal: AbortSignal | null | undefined;
    let switched = false;
    const f = fixture(signedIn, async (input, init) => {
      const path = new URL(String(input)).pathname;
      if (path === "/api/apps/user/installation" && switched) {
        return Response.json({ installation: null });
      }
      if (path === "/api/sinks/list") return Response.json({ sinks: [sink] });
      if (path === `/api/sinks/${sink.id}`) return Response.json(sink);
      if (path.endsWith("/logs/search")) {
        logsSignal = init?.signal;
        return pendingLogs;
      }
      return platformResponse(input);
    });
    show(f.runtime);
    await screen.findByRole("heading", { name: "Explore logs" });
    await waitFor(() => expect(logsSignal?.aborted).toBe(false));

    switched = true;
    act(() => {
      f.emit({
        status: "signed-in",
        userId: "user_one",
        organizationId: "org_two",
        expiresAt: Date.now() + 300_000,
      });
    });
    await screen.findByRole("heading", { name: "Install Observability" });
    expect(logsSignal?.aborted).toBe(true);

    await act(async () => {
      resolveLogs(Response.json(logResponse([row("Previous Organization log")])));
      await pendingLogs;
    });
    expect(screen.queryByText("Previous Organization log")).toBeNull();
    expect(screen.queryByRole("heading", { name: "Explore logs" })).toBeNull();
    expect(
      screen.getByRole("heading", { name: "Install Observability" }),
    ).toBeTruthy();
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
