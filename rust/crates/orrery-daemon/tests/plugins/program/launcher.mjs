/**
 * A trusted launcher as an operator writes one (docs/contracts/installed-plugin-release-v1.md), for
 * ../program.rs.
 *
 *   node --import tsx rust/crates/orrery-daemon/tests/plugins/program/launcher.mjs <directory> <flags> <reference>
 */
import { join } from "node:path";
import { serveWithInstalledPluginRelease } from "../../../../../../packages/cli/src/index.ts";

const [cwd, flags, reference] = process.argv.slice(2);
const context = {
  cwd,
  configPath: join(cwd, "orrery.config.yaml"),
  flags: JSON.parse(flags),
  positionals: [],
  out: (line) => process.stdout.write(`${line}\n`),
  err: (line) => process.stderr.write(`${line}\n`),
};
process.exitCode = await serveWithInstalledPluginRelease(context, JSON.parse(reference)).catch(({ message }) => {
  context.err(message);
  return 1;
});
