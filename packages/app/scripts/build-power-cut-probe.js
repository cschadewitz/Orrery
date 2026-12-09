/**
 * Bundle the power-cut test's guest payloads beside a copy of the packaged x64 first-run boundary, as the daemon bundle
 * is laid out: packages/cli/native-probe/power-cut-probe.ts (store carryover, #947) as bin/power-cut.mjs and
 * packages/daemon/native-probe/judge-budget-power-cut-probe.ts (the judge budget ledger, #701) as
 * bin/judge-budget-power-cut.mjs.
 */
import { copyFileSync, mkdirSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";

const here = fileURLToPath(new URL(".", import.meta.url));
const repo = join(here, "../../..");
const out = process.argv[2];
if (!out) throw new Error("usage: node build-power-cut-probe.js <output directory>");
for (const [entry, name] of [
  ["packages/cli/native-probe/power-cut-probe.ts", "power-cut.mjs"],
  ["packages/daemon/native-probe/judge-budget-power-cut-probe.ts", "judge-budget-power-cut.mjs"],
])
  await build({
    entryPoints: [join(repo, entry)],
    outfile: join(out, "bin", name),
    bundle: true,
    platform: "node",
    format: "esm",
    target: "node24",
    banner: {
      js: "import { createRequire as __createRequire } from 'node:module';\nconst require = __createRequire(import.meta.url);",
    },
    define: { __ORRERY_FIRST_RUN_BUNDLED__: "true", __ORRERY_VERSION__: '"0.0.0-power-cut"' },
    logLevel: "info",
  });
const native = join(out, "native", "diagnostics", "win32-x64");
mkdirSync(native, { recursive: true });
for (const name of ["first_run_windows.node", "diagnostics_clock.node"])
  copyFileSync(join(repo, "packages/app/dist/diagnostics-native/win32-x64", name), join(native, name));
