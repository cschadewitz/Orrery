/**
 * Ends the process just before its n-th file change under INTERRUPT_ROOT (INTERRUPT_AT), as a
 * SIGKILL or a Windows `Stop-Process -Force` does: no catch, finally or exit handler runs. With
 * INTERRUPT_TORN the change it ends at is a file created empty, its contents never written. Every
 * change is listed in INTERRUPT_LOG. It never ends before the change INTERRUPT_NOT names, but
 * before the next one. Loaded with `--import`, before any module binds `fs`.
 *
 * With INTERRUPT_FULL the process is not ended: from its n-th change on the disk is full (#2607).
 * Nothing more can be made or written (ENOSPC), but renaming and removing still work. `names` also
 * leaves room for the names of new files, which are then empty, as a disk with free inodes does.
 * INTERRUPT_HITS lists each change that was refused so, or that left its file `empty`.
 */
import fs from "node:fs";
import { syncBuiltinESMExports } from "node:module";

const root = process.env.INTERRUPT_ROOT;
const at = Number(process.env.INTERRUPT_AT || 0);
const log = process.env.INTERRUPT_LOG;
const torn = process.env.INTERRUPT_TORN === "1";
const full = process.env.INTERRUPT_FULL;
const hits = process.env.INTERRUPT_HITS;
const append = fs.appendFileSync.bind(fs);
const create = fs.writeFileSync.bind(fs);
const CHANGES = /^(?:mkdir|writeFile|appendFile|open|rename|unlink|rmdir|link|copyFile|rm|symlink)(?:Sync)?$/;
/** The changes that need free space; an `open` that gets here is one for writing. */
const GROWS = /^(?:mkdir|writeFile|appendFile|open|link|copyFile|symlink)/;
const not = process.env.INTERRUPT_NOT;
let count = 0;
const hit = (how, kind, path) => {
  if (hits) append(hits, `${how} ${kind} ${String(path).slice(root.length).replaceAll("\\", "/")}\n`);
};
const noSpace = (kind, path) =>
  Object.assign(new Error(`ENOSPC: no space left on device, ${kind} '${path}'`), { code: "ENOSPC", syscall: kind });

/** What a call does on the full disk: throw, or open a file that takes no contents. */
function onFull(kind, real, self, args) {
  if (full !== "names" || !/^(?:writeFile|open)/.test(kind)) {
    hit("refused", kind, args[0]);
    throw noSpace(kind, args[0]);
  }
  if (kind.startsWith("writeFile")) {
    create(args[0], "", args[2]);
    hit("empty", kind, args[0]);
    throw noSpace("write", args[0]);
  }
  const opened = real.apply(self, args);
  // `openSync` gives a number, which cannot be followed to its write: that fails at once.
  if (typeof opened === "number") {
    fs.closeSync(opened);
    hit("empty", kind, args[0]);
    throw noSpace("write", args[0]);
  }
  return opened?.then((handle) => {
    hit("empty", kind, args[0]);
    for (const write of ["write", "writeFile", "writev", "appendFile"])
      handle[write] = () => Promise.reject(noSpace("write", args[0]));
    return handle;
  });
}

function change(kind, path) {
  if (!String(path).startsWith(root)) return;
  // With `/` on Windows too, or INTERRUPT_NOT would match nothing there.
  const named = `${kind} ${String(path).slice(root.length).replaceAll("\\", "/")}`;
  if (named === not) return;
  count++;
  if (log) append(log, `${named}\n`);
  if (full || count !== at) return;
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
      const filled = full && !reads && count >= at && GROWS.test(kind) && String(args[0]).startsWith(root);
      if (!filled) return real.apply(this, args);
      if (api === fs) return onFull(kind, real, this, args);
      return (async () => onFull(kind, real, this, args))();
    };
  }
syncBuiltinESMExports();
