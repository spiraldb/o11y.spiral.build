import { defineConfig } from "vite";

export default defineConfig({
  server: {
    port: 5183,
    strictPort: true,
    proxy: {
      "/api": process.env.O11Y_API_ORIGIN ?? "http://127.0.0.1:8080",
      "/sinks": process.env.O11Y_API_ORIGIN ?? "http://127.0.0.1:8080",
    },
  },
});
