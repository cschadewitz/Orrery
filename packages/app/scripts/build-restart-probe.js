/**
 * Bundle packages/app/test/windows-restart/restart-probe.ts into one ESM file for the Windows 11
 * restart check (#1768). Unlike the power-cut probe it carries no native addons: it runs in the
 * installed app (Orrery.exe as Node) and loads the installed build's own first-run boundary.
 */
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";

const here = fileURLToPath(new URL(".", import.meta.url));
const out = process.argv[2];
if (!out) throw new Error("usage: node build-restart-probe.js <output directory>");
await build({
  entryPoints: [join(here, "../test/windows-restart/restart-probe.ts")],
  outfile: join(out, "restart-probe.mjs"),
  bundle: true,
  platform: "node",
  format: "esm",
  target: "node22",
  banner: {
    js: "import { createRequire as __createRequire } from 'node:module';\nconst require = __createRequire(import.meta.url);",
  },
  // __ORRERY_FIRST_RUN_BUNDLED__ stays undefined on purpose: the boundary then loads its addons
  // from the installed app's resources, as the app's own main process does.
  define: { __ORRERY_VERSION__: '"0.0.0-restart-check"' },
  logLevel: "info",
});
