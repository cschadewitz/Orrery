/**
 * Once per test run: the directory test child processes are prebuilt into
 * (`packages/testing/src/child-bundle.ts`). Workers and the processes they start inherit it
 * through the environment; the bundles themselves are built lazily, on first use, and the
 * directory goes when the run ends, so no bundle outlives the sources it was built from.
 */
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { TestProject } from "vitest/node";
import { CHILD_BUNDLE_DIR_ENV } from "./packages/testing/src/child-bundle.js";

/**
 * Node's on-disk compile cache for this run: every worker loads the same npm dependencies (zod,
 * yaml, ajv, the agent SDKs) natively, and each worker after the first reuses the compiled code.
 * Workers and the child processes that inherit the environment share it.
 *
 * Never in a coverage run: Node documents V8 coverage as less precise for functions read from the
 * cache. There it is switched off, whatever the caller set, for the workers and their children too.
 * Otherwise a NODE_COMPILE_CACHE or NODE_DISABLE_COMPILE_CACHE the caller set is left alone.
 */
function compileCache(coverage: boolean, dir: string): Record<string, string | undefined> {
  if (coverage) return { NODE_COMPILE_CACHE: undefined, NODE_DISABLE_COMPILE_CACHE: "1" };
  if (process.env.NODE_COMPILE_CACHE !== undefined || process.env.NODE_DISABLE_COMPILE_CACHE) return {};
  return { NODE_COMPILE_CACHE: dir };
}

export default function setup(project: TestProject): () => void {
  const before: Record<string, string | undefined> = {};
  const assign = (values: Record<string, string | undefined>) => {
    for (const [name, value] of Object.entries(values))
      if (value === undefined) delete process.env[name];
      else process.env[name] = value;
  };
  const set = (values: Record<string, string | undefined>) => {
    for (const name of Object.keys(values)) before[name] = process.env[name];
    assign(values);
  };

  const coverage = project.vitest.config.coverage.enabled;
  // An outer run (a test that starts Vitest itself) keeps its own directory, and
  // ORRERY_TEST_BUNDLES=0 runs every child from its TypeScript sources through tsx.
  if (process.env[CHILD_BUNDLE_DIR_ENV] || process.env.ORRERY_TEST_BUNDLES === "0") {
    if (coverage) set(compileCache(true, ""));
    return () => assign(before);
  }
  const dir = mkdtempSync(join(tmpdir(), "orrery-test-bundles-"));
  set({ [CHILD_BUNDLE_DIR_ENV]: dir, ...compileCache(coverage, join(dir, "compile-cache")) });
  return () => {
    assign(before);
    // Node writes a process's compile cache as it exits, so one that is still ending can add a file
    // while the directory goes (seen on Windows: ENOTEMPTY failed a run whose tests had all passed).
    rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
  };
}
