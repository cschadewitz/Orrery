// The app's Playwright configuration, with daemon starts watched. Used by the runner (run.mjs).
import { fileURLToPath } from "node:url";
import base from "../../packages/app/test/smoke/playwright.config.ts";
import { watchStarts } from "./starts.mjs";

// Loaded by the main process and by every worker, so each start is seen where it happens.
watchStarts(process.env.ORRERY_CONFORMANCE_SUITE);

export default {
  ...base,
  // Relative folders are resolved against this file, and the base's are absolute already.
  testDir: fileURLToPath(new URL("../../packages/app/test/smoke", import.meta.url)),
};
