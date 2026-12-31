/**
 * Once per test run: the directory test child processes are prebuilt into
 * (`packages/testing/src/child-bundle.ts`). Workers and the processes they start inherit it
 * through the environment; the bundles themselves are built lazily, on first use, and the
 * directory goes when the run ends, so no bundle outlives the sources it was built from.
 */
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { CHILD_BUNDLE_DIR_ENV } from "./packages/testing/src/child-bundle.js";

export default function setup(): () => void {
  // An outer run (a test that starts Vitest itself) keeps its own directory, and
  // ORRERY_TEST_BUNDLES=0 runs every child from its TypeScript sources through tsx.
  if (process.env[CHILD_BUNDLE_DIR_ENV] || process.env.ORRERY_TEST_BUNDLES === "0") return () => {};
  const dir = mkdtempSync(join(tmpdir(), "orrery-test-bundles-"));
  process.env[CHILD_BUNDLE_DIR_ENV] = dir;
  // Node's on-disk compile cache for this run: every worker loads the same npm dependencies
  // (zod, yaml, ajv, the agent SDKs) natively, and each worker after the first reuses the
  // compiled code instead of parsing them again. Workers and the child processes that inherit
  // the environment share it. Workspace sources go through Vite and are not affected, so
  // coverage of them is unchanged. A NODE_COMPILE_CACHE the caller set is left alone, and
  // Node's own NODE_DISABLE_COMPILE_CACHE=1 turns it off.
  const ownCompileCache = process.env.NODE_COMPILE_CACHE === undefined && !process.env.NODE_DISABLE_COMPILE_CACHE;
  if (ownCompileCache) process.env.NODE_COMPILE_CACHE = join(dir, "compile-cache");
  return () => {
    delete process.env[CHILD_BUNDLE_DIR_ENV];
    if (ownCompileCache) delete process.env.NODE_COMPILE_CACHE;
    rmSync(dir, { recursive: true, force: true });
  };
}
