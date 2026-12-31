/**
 * Ends the process just before its n-th file change under INTERRUPT_ROOT (INTERRUPT_AT), as a
 * SIGKILL or a Windows `Stop-Process -Force` does: no catch, finally or exit handler runs. With
 * INTERRUPT_TORN the change it ends at is a file created empty, its contents never written. Every
 * change is listed in INTERRUPT_LOG. It never ends before the change INTERRUPT_NOT names, but
 * before the next one. Loaded with `--import`, before any module binds `fs`.
 */
import fs from "node:fs";
import { syncBuiltinESMExports } from "node:module";

const root = process.env.INTERRUPT_ROOT;
const at = Number(process.env.INTERRUPT_AT || 0);
const log = process.env.INTERRUPT_LOG;
const torn = process.env.INTERRUPT_TORN === "1";
const append = fs.appendFileSync.bind(fs);
const create = fs.writeFileSync.bind(fs);
const CHANGES = /^(?:mkdir|writeFile|appendFile|open|rename|unlink|rmdir|link|copyFile|rm|symlink)(?:Sync)?$/;
const not = process.env.INTERRUPT_NOT;
let count = 0;

function change(kind, path) {
  if (!String(path).startsWith(root)) return;
  // With `/` on Windows too, or INTERRUPT_NOT would match nothing there.
  const named = `${kind} ${String(path).slice(root.length).replaceAll("\\", "/")}`;
  if (named === not) return;
  count++;
  if (log) append(log, `${named}\n`);
  if (count !== at) return;
  if (torn && kind.startsWith("writeFile")) create(path, "");
  process.kill(process.pid, "SIGKILL");
}
for (const api of [fs, fs.promises])
  for (const kind of Object.keys(api)) {
    if (!CHANGES.test(kind)) continue;
    const real = api[kind];
    api[kind] = function (...args) {
      const reads = kind.startsWith("open") && (args[1] === undefined || args[1] === "r");
      if (!reads) change(kind, args[0]);
      return real.apply(this, args);
    };
  }
syncBuiltinESMExports();
