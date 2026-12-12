/**
 * The daemon dashboard's build (#2008). Vite turns `index.html` and `src/` into content-hashed
 * files under `dist/web/`; `scripts/embed.js` then folds them into the one module the CLI hands
 * the daemon (`@orrery/dashboard/embedded`). The daemon serves the result under `/dashboard/`
 * with a strict Content-Security-Policy (`default-src 'none'`, `script-src 'self'`,
 * `style-src 'self'`), so the build must emit nothing that policy refuses:
 *
 * - no inline script and no inline style: the entry is one `<script type="module" src>` and the
 *   stylesheets are emitted as files. The module-preload polyfill is off, so Vite injects no
 *   code of its own.
 * - no `data:` fonts: `assetsInlineLimit: 0`, as in the desktop renderer, so every font is a
 *   hashed file that `font-src 'self'` allows.
 * - no source maps: they would double the size the daemon bundle carries, and the page is
 *   small enough to read without one.
 *
 * The UI runtime is Preact (#2009), not React: the source is written against React's JSX and
 * hooks (`import { useState } from "react"`), and `REACT_TO_PREACT` resolves those imports to
 * `preact/compat` and the JSX runtime to Preact's, in the build, the dev server and the tests
 * (vitest.config.ts uses the same table for files under `packages/dashboard/`). React DOM is
 * about 180 KiB of the page; Preact with its compat layer is about 15, which is what lets the
 * row screens fit the embedded budget without raising it.
 *
 * Development (`pnpm --filter @orrery/dashboard dev`) serves the page at
 * `http://127.0.0.1:5274/dashboard/` and proxies `/dashboard/api/` to a running daemon
 * (`ORRERY_DASHBOARD_DAEMON`, default the `orrery serve` address). `dev:fixtures` instead plays
 * back the canned packets in `packages/protocol/fixtures/dashboard-v1/` through the
 * `virtual:dashboard-fixtures` module, which a build always resolves to no fixtures at all.
 */
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { defineConfig, type Plugin } from "vite";

const here = fileURLToPath(new URL(".", import.meta.url));
const src = (name: string, module: string) => fileURLToPath(new URL(`../${name}/src/${module}.ts`, import.meta.url));
const pkg = (name: string) => src(name, "index");

/**
 * React's module names, resolved to Preact's (exact matches only). The JSX transform emits
 * `react/jsx-runtime` (tsconfig's `jsx: react-jsx`); the source imports hooks and types from
 * `react`. Nothing under `packages/dashboard` reaches React itself.
 */
export const REACT_TO_PREACT = [
  { find: /^react$/, replacement: "preact/compat" },
  { find: /^react-dom$/, replacement: "preact/compat" },
  { find: /^react-dom\/client$/, replacement: "preact/compat/client" },
  { find: /^react\/jsx-runtime$/, replacement: "preact/jsx-runtime" },
  { find: /^react\/jsx-dev-runtime$/, replacement: "preact/jsx-dev-runtime" },
] as const;

/** The packets `dev:fixtures` plays back (#2004 writes them). Missing: none, and the shell says so. */
export const FIXTURE_DIR = fileURLToPath(new URL("../protocol/fixtures/dashboard-v1/", import.meta.url));
const FIXTURE_MODULE = "virtual:dashboard-fixtures";

/** Every `.json` under `dir`, by its path relative to `dir`, parsed. */
function readFixtures(dir: string): Record<string, unknown> {
  if (!existsSync(dir)) return {};
  const found: Record<string, unknown> = {};
  const walk = (at: string) => {
    for (const entry of readdirSync(at, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
      const path = join(at, entry.name);
      if (entry.isDirectory()) walk(path);
      else if (entry.name.endsWith(".json"))
        found[relative(dir, path).split("\\").join("/")] = JSON.parse(readFileSync(path, "utf8"));
    }
  };
  walk(dir);
  return found;
}

/**
 * `virtual:dashboard-fixtures`: the fixture packets in the dev server's `fixtures` mode, `null`
 * in every other mode and in every build, so no fixture can reach the embedded bundle.
 */
function fixturesPlugin(playback: boolean): Plugin {
  const resolved = `\0${FIXTURE_MODULE}`;
  return {
    name: "orrery-dashboard-fixtures",
    resolveId: (id) => (id === FIXTURE_MODULE ? resolved : undefined),
    load(id) {
      if (id !== resolved) return undefined;
      const fixtures = playback ? readFixtures(FIXTURE_DIR) : null;
      return `export default ${JSON.stringify(fixtures)};`;
    },
  };
}

export default defineConfig(({ mode, command }) => {
  const daemon = process.env.ORRERY_DASHBOARD_DAEMON ?? "http://127.0.0.1:6722";
  return {
    root: here,
    // Absolute, because the daemon answers every navigation path under /dashboard/ with the
    // same shell, so a relative URL would resolve against whichever path was opened.
    base: "/dashboard/",
    plugins: [fixturesPlugin(mode === "fixtures" && command === "serve")],
    // JSX as tsconfig.json has it (`react-jsx`), resolved to Preact by the aliases below.
    oxc: { jsx: { runtime: "automatic", importSource: "react" } },
    resolve: {
      // The packages the dashboard may import, resolved to their sources as the desktop
      // renderer's build does (packages/app/vite.config.ts says why core is here too).
      alias: [
        { find: /^@orrery\/protocol$/, replacement: pkg("protocol") },
        { find: /^@orrery\/design$/, replacement: pkg("design") },
        { find: /^@orrery\/core\/schemas$/, replacement: src("core", "schemas") },
        { find: /^@orrery\/core$/, replacement: pkg("core") },
        ...REACT_TO_PREACT,
      ],
    },
    server: {
      host: "127.0.0.1",
      port: 5274,
      strictPort: true,
      // The daemon's own data routes. The Host and Origin it sees are its own, as they would
      // be for the page it serves itself, so its gate and route guards apply unchanged.
      proxy: {
        "/dashboard/api": {
          target: daemon,
          changeOrigin: true,
          configure: (proxy) => proxy.on("proxyReq", (req) => req.setHeader("origin", new URL(daemon).origin)),
        },
      },
    },
    build: {
      outDir: fileURLToPath(new URL("./dist/web", import.meta.url)),
      emptyOutDir: true,
      sourcemap: false,
      assetsInlineLimit: 0,
      modulePreload: { polyfill: false },
      // Every emitted file is content-hashed, so the daemon can serve it as immutable.
      rollupOptions: {
        output: {
          entryFileNames: "assets/[name]-[hash].js",
          chunkFileNames: "assets/[name]-[hash].js",
          assetFileNames: "assets/[name]-[hash][extname]",
        },
      },
    },
  };
});
