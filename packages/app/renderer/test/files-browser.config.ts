/**
 * A file preview, and the files of a run, in a standalone Chromium. Launches Vite only; no Electron
 * and no daemon. Run by hand:
 * `pnpm exec playwright test -c packages/app/renderer/test/files-browser.config.ts`
 */
import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: ".",
  testMatch: ["files-browser.spec.ts", "run-files-browser.spec.ts"],
  outputDir: "/tmp/orrery-files-browser-results",
  workers: 1,
  timeout: 120_000,
  use: {
    baseURL: "http://127.0.0.1:5276",
    viewport: { width: 420, height: 620 },
    actionTimeout: 10_000,
    navigationTimeout: 20_000,
  },
  webServer: {
    command: "pnpm --filter @orrery/app exec vite --host 127.0.0.1 --port 5276",
    cwd: "../../../..",
    url: "http://127.0.0.1:5276",
    reuseExistingServer: false,
  },
});
