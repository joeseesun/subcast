import { defineConfig } from "vitest/config";

// App-only tests: `src/**/*.test.ts(x)`. The shared-subtitle server has its own
// suite (`node --test` in server/), so it is excluded here.
export default defineConfig({
  test: {
    include: ["src/**/*.test.{ts,tsx}"],
    environment: "jsdom",
    exclude: ["node_modules/**", "src-tauri/**", "server/**", "dist/**"],
  },
});
