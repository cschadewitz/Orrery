/**
 * Bundle a native probe under packages/daemon/native-probe/ (by default judge-budget-probe.ts; the second argument
 * names another, such as lan-key-probe.ts for #2330) beside a copy of the packaged x64 first-run boundary, as the
 * daemon bundle is laid out.
 */
import { copyFileSync, mkdirSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";

const here = fileURLToPath(new URL(".", import.meta.url));
const repo = join(here, "../../..");
const out = process.argv[2];
if (!out) throw new Error("usage: node build-judge-budget-probe.js <output directory> [probe file]");
const probe = process.argv[3] ?? "judge-budget-probe.ts";
if (!/^[a-z][a-z-]*-probe\.ts$/.test(probe)) throw new Error(`not a native probe: ${probe}`);
await build({
  entryPoints: [join(repo, "packages/daemon/native-probe", probe)],
  outfile: join(out, "bin", "probe.mjs"),
  bundle: true,
  platform: "node",
  format: "esm",
  target: "node24",
  banner: {
    js: "import { createRequire as __createRequire } from 'node:module';\nconst require = __createRequire(import.meta.url);",
  },
  define: { __ORRERY_FIRST_RUN_BUNDLED__: "true", __ORRERY_VERSION__: '"0.0.0-probe"' },
  logLevel: "info",
});
const native = join(out, "native", "diagnostics", "win32-x64");
mkdirSync(native, { recursive: true });
for (const name of ["first_run_windows.node", "diagnostics_clock.node"])
  copyFileSync(join(repo, "packages/app/dist/diagnostics-native/win32-x64", name), join(native, name));
