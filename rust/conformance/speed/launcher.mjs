/**
 * Stands between a measuring program and a daemon on Windows, which has no signals: a daemon there closes when its
 * launcher is gone (packages/cli/src/launcher-watch.ts). To end this program is to tell the daemon to close.
 *
 *   node launcher.mjs <script> [argument…]
 *
 * It starts `node` with the arguments as they are, with no shell in between, and says first which process that is.
 * Node on Windows ends what it started when it ends itself, unless that is `detached`.
 */
import { spawn } from "node:child_process";
import { writeSync } from "node:fs";

const child = spawn(process.execPath, process.argv.slice(2), {
  ...{ stdio: ["ignore", "inherit", "inherit"], detached: true, windowsHide: true },
});
writeSync(1, `launched ${child.pid}\n`);
child.once("error", (error) => {
  console.error(error.message);
  process.exitCode = 1;
});
child.once("exit", (code) => (process.exitCode = code ?? 1));
