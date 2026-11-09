// @vitest-environment jsdom
import { afterEach, expect, it } from "vitest";

import { configuration, createRuntime } from "./auth.ts";

afterEach(() => {
  localStorage.clear();
  sessionStorage.clear();
});

it("restores a session saved by an earlier browser session", () => {
  const config = configuration(
    { VITE_SPIRAL_CLIENT_ID: "client_ui" },
    "http://localhost:5173",
  )!;
  const first = createRuntime(config, () => new Promise<Response>(() => {}));
  expect(first.auth.getState().status).toBe("signed-out");
  first.auth.dispose();

  // A closed tab loses sessionStorage; the refresh token must outlive it.
  const key = `spiral.auth.${config.authUrl}.${config.clientId}.refresh`;
  localStorage.setItem(key, "refresh-from-yesterday");
  sessionStorage.clear();

  const reopened = createRuntime(config, () => new Promise<Response>(() => {}));
  expect(reopened.auth.getState().status).toBe("restoring");
  reopened.auth.dispose();
});
