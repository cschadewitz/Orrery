// The repository's own Vitest setup, with daemon starts watched. Used by the runner (run.mjs).
import { mergeConfig } from "vitest/config";
import { fileURLToPath } from "node:url";
import base from "../../vitest.config.ts";

export default mergeConfig(base, {
  root: fileURLToPath(new URL("../../", import.meta.url)),
  test: { setupFiles: [fileURLToPath(new URL("./vitest.setup.mjs", import.meta.url))] },
});
