import { defineConfig } from "vitest/config";

export default defineConfig({
  test: {
    include: ["packages/**/*.test.ts", "apps/web/src/**/*.test.{ts,tsx}", "apps/worker/src/**/*.test.ts"],
    exclude: ["**/node_modules/**", ".upstream/**"],
    setupFiles: ["apps/web/src/test-setup.ts"],
    // View tests walk several asynchronous steps, each allowed testing-library's 5 s wait.
    testTimeout: 20_000,
  },
});
