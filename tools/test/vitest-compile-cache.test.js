/**
 * The root Vitest globalSetup shares Node's compile cache between the workers of a plain run and
 * switches it off, for workers and the processes they start, whenever coverage is measured.
 */
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { afterAll, beforeAll, expect, it } from "vitest";

const root = resolve(".");
let dir;
beforeAll(() => {
  // Inside the repository, so the inner run resolves vitest and its coverage provider.
  dir = mkdtempSync(join(root, "node_modules", ".compile-cache-test-"));
  writeFileSync(
    join(dir, "probe.test.js"),
    `import { execFileSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import { getCompileCacheDir } from "node:module";
import { expect, it } from "vitest";
it("reports", () => {
  const child = execFileSync(process.execPath, ["-p", "String(require('node:module').getCompileCacheDir())"], { encoding: "utf8" });
  const { NODE_COMPILE_CACHE, NODE_DISABLE_COMPILE_CACHE } = process.env;
  writeFileSync(process.env.PROBE_OUT, JSON.stringify({
    worker: String(getCompileCacheDir()), child: child.trim(), NODE_COMPILE_CACHE, NODE_DISABLE_COMPILE_CACHE,
  }));
  expect(1).toBe(1);
});
`,
  );
  writeFileSync(
    join(dir, "vitest.config.mjs"),
    `export default { test: { root: ${JSON.stringify(dir)}, include: ["probe.test.js"],
  globalSetup: ${JSON.stringify(join(root, "vitest.global-setup.ts"))},
  coverage: { provider: "v8", reporter: [], reportsDirectory: ${JSON.stringify(join(dir, "coverage"))} } } };
`,
  );
});
afterAll(() => rmSync(dir, { recursive: true, force: true }));

const probe = (args, env = {}) => {
  const out = join(dir, "out.json");
  const inherited = { ...process.env };
  // This suite's own run has set these; the inner run starts as a person's would.
  for (const name of Object.keys(inherited))
    if (/^(NODE_(DISABLE_)?COMPILE_CACHE|ORRERY_TEST_BUNDLE|VITEST|NODE_V8_COVERAGE)/.test(name))
      delete inherited[name];
  const result = spawnSync(
    process.execPath,
    [join(root, "node_modules/vitest/vitest.mjs"), "run", "--config", join(dir, "vitest.config.mjs"), ...args],
    { cwd: root, encoding: "utf8", env: { ...inherited, PROBE_OUT: out, ...env } },
  );
  expect(result.status, result.stdout + result.stderr).toBe(0);
  return JSON.parse(readFileSync(out, "utf8"));
};

it("shares a cache between the workers and children of a run without coverage", () => {
  const seen = probe([]);
  expect(seen.worker).toContain("compile-cache");
  expect(seen.child).toBe(seen.worker);
});

it.each([
  ["by default", {}],
  ["even when the caller set a cache", { NODE_COMPILE_CACHE: join(root, "node_modules/.vite/ignored-compile-cache") }],
  ["in a run started by another run", { ORRERY_TEST_BUNDLE_DIR: root }],
])("uses none anywhere under coverage, %s", (_label, env) => {
  expect(probe(["--coverage"], env)).toEqual({
    worker: "undefined",
    child: "undefined",
    NODE_DISABLE_COMPILE_CACHE: "1",
  });
});
