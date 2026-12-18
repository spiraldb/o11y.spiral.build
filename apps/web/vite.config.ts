import { appearanceBootstrapScript } from "@spiraldb/appkit";
import { defineConfig } from "vite";

import { APPEARANCE_STORAGE_KEY } from "./src/appearance-storage.ts";

export default defineConfig({
  plugins: [
    {
      // Set the stored colour scheme in the page's head, before the bundle loads, so a dark
      // page does not flash light.
      name: "o11y-appearance-bootstrap",
      transformIndexHtml: () => [
        {
          tag: "script",
          children: appearanceBootstrapScript(APPEARANCE_STORAGE_KEY),
          injectTo: "head-prepend",
        },
      ],
    },
  ],
  build: {
    rolldownOptions: {
      // @spiraldb/react/table reaches the SPQL renderer catalog, whose lazy
      // 3D family imports the optional `three` peer. Bundlers resolve lazy
      // imports at build time, and this app never draws SPQL pictures, so
      // shim the absent peer's named imports instead of installing three.js.
      // TODO(ngates): drop once @spiraldb/react/table/core is released
      // (spiraldb/spiraldb#9872) and the log table imports it.
      shimMissingExports: true,
    },
  },
  server: {
    port: 5183,
    strictPort: true,
    // Everything but the page goes to the app's Worker under `wrangler dev`, which holds the
    // session and relays to Spiral and the o11y service as it does in production
    // (apps/worker/README.md).
    proxy: Object.fromEntries(
      ["/session", "/oauth/", "/spiral/", "/api/", "/sinks/", "/projects/"].map((path) => [
        path,
        process.env.O11Y_WORKER_ORIGIN ?? "http://127.0.0.1:8787",
      ]),
    ),
  },
});
