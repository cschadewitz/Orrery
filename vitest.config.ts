/** Vitest setup: `@orrery/*` resolves to package sources, so tests never depend on a build. */
import { defineConfig, type Plugin } from "vitest/config";
import { availableParallelism } from "node:os";
import { fileURLToPath } from "node:url";

const src = (name: string, module: string) =>
  fileURLToPath(new URL(`./packages/${name}/src/${module}.ts`, import.meta.url));
const pkg = (name: string) => src(name, "index");

/**
 * The dashboard's UI runtime is Preact (#2009). Its source is written against React's JSX and
 * hooks, and its build resolves React's module names to Preact's (`REACT_TO_PREACT` in
 * packages/dashboard/vite.config.ts); its tests do the same here, for files under
 * `packages/dashboard/` only, so they render with the runtime the page ships. The desktop
 * renderer, which is React, is untouched.
 */
const DASHBOARD = fileURLToPath(new URL("./packages/dashboard/", import.meta.url));
const REACT_TO_PREACT: Readonly<Record<string, string>> = {
  react: "preact/compat",
  "react-dom": "preact/compat",
  "react-dom/client": "preact/compat/client",
  "react/jsx-runtime": "preact/jsx-runtime",
  "react/jsx-dev-runtime": "preact/jsx-dev-runtime",
};
const dashboardPreact: Plugin = {
  name: "orrery-dashboard-preact",
  enforce: "pre",
  resolveId(source, importer, options) {
    const target = REACT_TO_PREACT[source];
    if (!target || !importer?.startsWith(DASHBOARD)) return null;
    return this.resolve(target, importer, { ...options, skipSelf: true });
  },
};

export default defineConfig({
  plugins: [dashboardPreact],
  resolve: {
    // A string alias is a prefix match, so the `@orrery/core/schemas` subpath has to come
    // before `@orrery/core` or it would be rewritten to `…/src/index.ts/schemas`.
    alias: {
      "@orrery/core/schemas": src("core", "schemas"),
      "@orrery/core": pkg("core"),
      "@orrery/store": pkg("store"),
      "@orrery/agents/review-judge": src("agents", "review-judge/index"),
      "@orrery/agents/ask-agent": src("agents", "ask-agent/index"),
      "@orrery/agents/judge-budget": src("agents", "review-judge/judge-budget"),
      "@orrery/agents": pkg("agents"),
      "@orrery/engine": pkg("engine"),
      "@orrery/testing/child-bundle": src("testing", "child-bundle"),
      "@orrery/testing/bare-remote": src("testing", "bare-remote"),
      "@orrery/testing/fake-github": src("testing", "fake-github"),
      "@orrery/testing/fake-tracker": src("testing", "fake-tracker"),
      "@orrery/testing/tracker-conformance": src("testing", "tracker-conformance"),
      "@orrery/testing/two-daemons": src("testing", "two-daemons"),
      "@orrery/testing/tailnet-machines": src("testing", "tailnet-machines"),
      "@orrery/testing/two-machines": src("testing", "two-machines"),
      "@orrery/testing": pkg("testing"),
      "@orrery/integrations/mcp": src("integrations", "mcp/index"),
      "@orrery/integrations/github": src("integrations", "github/index"),
      "@orrery/integrations": pkg("integrations"),
      "@orrery/protocol/update-window": src("protocol", "update-window"),
      "@orrery/protocol/first-run-fence": src("protocol", "first-run-fence"),
      "@orrery/protocol/update-handoff": src("protocol", "update-handoff"),
      "@orrery/protocol/update-go-back": src("protocol", "update-go-back"),
      "@orrery/protocol/remote-access": src("protocol", "remote-access"),
      "@orrery/protocol/remote-files": src("protocol", "remote-files"),
      "@orrery/protocol/server-setup": src("protocol", "server-setup"),
      "@orrery/protocol/host-setup": src("protocol", "host-setup"),
      "@orrery/protocol/tailnet": src("protocol", "tailnet"),
      "@orrery/protocol/server-courier": src("protocol", "server-courier"),
      "@orrery/protocol/server-host": src("protocol", "server-host"),
      "@orrery/protocol/windows-remote": src("protocol", "windows-remote"),
      "@orrery/protocol/server-repository": src("protocol", "server-repository"),
      "@orrery/protocol/server-agents": src("protocol", "server-agents"),
      "@orrery/protocol/server-workflows": src("protocol", "server-workflows"),
      "@orrery/protocol": pkg("protocol"),
      "@orrery/daemon": pkg("daemon"),
      "@orrery/design": pkg("design"),
    },
  },
  test: {
    // The renderer is its own TypeScript project (DOM lib, bundler resolution), so its
    // tests live next to it rather than in packages/app/test. `tools/` is plain JavaScript
    // with no build step — scripts CI and the release workflows run directly — so its tests
    // are JavaScript too, and stay out of the workspace's tsconfig like the scripts do.
    include: [
      "packages/*/test/**/*.test.ts",
      "packages/app/renderer/test/**/*.test.{ts,tsx}",
      "packages/dashboard/test/**/*.test.tsx",
      "tools/test/**/*.test.js",
    ],
    // One directory per run that test child processes are prebuilt into, instead of each
    // launch transpiling its TypeScript through tsx (packages/testing/src/child-bundle.ts).
    globalSetup: ["./vitest.global-setup.ts"],
    // Shorter default polling for `vi.waitFor` (vitest.poll-setup.ts).
    setupFiles: ["./vitest.poll-setup.ts"],
    testTimeout: 30_000,
    hookTimeout: 30_000,
    // Vitest's default is one worker per core less one, so the suite's memory footprint is a
    // property of whatever machine it lands on and nothing bounds what two concurrent runs
    // cost. On 2026-09-20 two agents ran the suite at once on an 8-core box and the kernel
    // OOM-killed both of them mid-run, losing uncommitted work. Measured there: 8 workers is
    // 45s at 3,249 MB peak, 4 is 50s at 2,217 MB — 11% slower for a third less memory,
    // because the suite is startup- and I/O-bound well before it is CPU-bound.
    //
    // `min` with the default, not a bare 4, and that distinction is load-bearing: a plain 4
    // RAISES the worker count on a 2- or 4-core CI runner, where the default is 1 or 3. The
    // first cut of this did exactly that and reddened CI with two timeout-shaped flakes it
    // had made more likely. This can only ever reduce concurrency, never add to it.
    maxWorkers: Number(process.env.VITEST_MAX_WORKERS ?? Math.min(4, Math.max(1, availableParallelism() - 1))),
    coverage: {
      provider: "v8",
      // Every source file, not just the ones a test happened to import: a module nobody
      // covers shows up as 0%, rather than being missing from the report.
      include: ["packages/*/src/**/*.ts", "packages/app/renderer/src/**/*.{ts,tsx}"],
      // Barrels re-export and nothing else. `testing` (the scripted agent) is test
      // infrastructure, and the e2e tests drive it as a real subprocess - v8 coverage
      // collected in this process cannot see any of it, so its number would be fiction.
      // The app's main and preload processes only run inside Electron; its daemon client
      // and preferences are plain Node and are covered. The design package's src is
      // generated tokens and a documentation-only .d.ts; its tests check the JSON sources,
      // not the output.
      //
      // The renderer is in the include as of #154, with its own thresholds below. Two of
      // its modules are not: `renderer/src/main.tsx` is the entry point, which only ever
      // runs inside a real Electron window (the smoke test is what exercises it), and
      // `renderer/src/preview` is the dev-build `#preview` route - a gallery of the
      // primitives, not app code, and the thing a person looks at rather than a test.
      exclude: [
        "packages/*/src/index.ts",
        "**/main.ts",
        "packages/testing/**",
        "packages/app/src/main/**",
        "packages/app/src/preload/**",
        "packages/design/src/**",
        "packages/app/renderer/src/main.tsx",
        "packages/app/renderer/src/preview/**",
      ],
      reporter: ["text-summary", "html", "lcov", "json-summary"],
      // Ratchets, each set just under what the suite covers today. Raise them as coverage
      // improves; never lower one to make a red CI go green.
      //
      // The bare numbers are the whole report; the glob keys are *extra* checks on a
      // subset, not a partition of it (a file under a glob is still counted globally
      // too). packages/app gets its own so it cannot coast on the engine's coverage, and
      // its two halves are separate entries because they are tested in different
      // environments - the renderer in happy-dom, the Node side as plain modules - and
      // regress independently.
      //
      // A CI shard runs a part of the files and only records its coverage, so it has no thresholds:
      // ci.yml's `coverage` job applies them to the merged reports of all shards. Only that
      // workflow's shard step sets VITEST_SHARD_REPORT.
      thresholds: process.env.VITEST_SHARD_REPORT
        ? {}
        : {
            // The whole report: 89.3 / 78.3 / 90.0 / 92.1 today. These sat at 78/65/80/81 until
            // v0.3.0 - written for a suite that covered 79/66/81.5/82 and never raised as it
            // grew, which left roughly ten points of slack a regression could have landed in.
            statements: 88,
            branches: 77,
            functions: 89,
            lines: 91,
            // The renderer: 87.2 / 86.0 / 84.5 / 89.5.
            "**/packages/app/renderer/src/**": { statements: 86, branches: 85, functions: 83, lines: 88 },
            // The app's Node half - daemon client, preferences, connection: 100 / 92.9 / 100 / 100.
            "**/packages/app/src/**": { statements: 95, branches: 92, functions: 95, lines: 99 },
          },
    },
  },
});
