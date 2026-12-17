/**
 * The `package.json` that makes the ESM helpers beside the daemon bundle (the host-resources
 * telemetry worker, a `.js` file) load as modules. build-daemon.js writes the bundle into any
 * directory `--outfile` names, so this never replaces a manifest already there: one that already
 * says `"type": "module"` is kept exactly as it is, and any other is refused before anything is
 * built, since overwriting it would change how every other `.js` file there loads.
 */
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const MODULE_MANIFEST = `${JSON.stringify({ type: "module" })}\n`;

/**
 * Check `dir` before the build: `"write"` when there is no manifest, `"keep"` when the one there
 * already makes `.js` files ESM. Throws, naming the file, for any other manifest.
 */
export function checkModuleManifest(dir) {
  const path = join(dir, "package.json");
  if (!existsSync(path)) return "write";
  let type;
  try {
    type = JSON.parse(readFileSync(path, "utf8"))?.type;
  } catch {
    throw new Error(`${path} is not JSON; refusing to replace it`);
  }
  if (type !== "module")
    throw new Error(`${path} does not say "type": "module"; refusing to replace it (pick another --outfile directory)`);
  return "keep";
}

/** Write the manifest when `checkModuleManifest` said `"write"`; otherwise leave it untouched. */
export function placeModuleManifest(dir, decision) {
  if (decision === "write") writeFileSync(join(dir, "package.json"), MODULE_MANIFEST, { flag: "wx" });
}
