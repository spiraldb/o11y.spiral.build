import { defineConfig } from "vitest/config";

export default defineConfig({
  test: {
    include: ["packages/**/*.test.ts", "apps/web/src/**/*.test.{ts,tsx}"],
    exclude: ["**/node_modules/**", ".upstream/**"],
    setupFiles: ["apps/web/src/test-setup.ts"],
  },
});
