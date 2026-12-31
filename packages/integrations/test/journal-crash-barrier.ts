/** Test-only crash placement: retain a real published journal owner until SIGKILL. */
import { access, readFile, writeFile } from "node:fs/promises";
import { basename, dirname, join } from "node:path";
import { until } from "./mcp-operator-production-fixture.js";

export function journalCrashBarrier(root: string) {
  const armFile = join(root, "journal-crash-arm");
  const readyFile = join(root, "journal-crash-ready");
  let selectedLock: string | undefined;
  let ownerPath: string | undefined;
  // Forward every actual rename unchanged. The one that publishes the selected lock, with its owner
  // token in it (#2491), is held once complete:
  // the daemon stands still with the lock until it is killed. The daemon takes other locks at the
  // same time (the run's lease, for one), but none is caught half taken: a lock's directory is
  // created and filled in one synchronous stretch, and released by one rename.
  // There is no replacement store, handler, credential or recovery implementation.
  const preload = `
import fs from 'node:fs';
import { join } from 'node:path';
import { syncBuiltinESMExports } from 'node:module';
const { renameSync, readFileSync, readdirSync, unlinkSync, writeFileSync } = fs;
let held = false;
fs.renameSync = (...args) => {
  renameSync(...args);
  const lock = String(args[1]);
  if (held || !lock.endsWith('.jsonl.lock')) return;
  let selected;
  try { selected = readFileSync(${JSON.stringify(armFile)}, 'utf8'); }
  catch (error) { if (error.code === 'ENOENT') return; throw error; }
  if (lock !== selected) return;
  held = true;
  const [token] = readdirSync(lock);
  unlinkSync(${JSON.stringify(armFile)});
  // Publish the ready file whole: a reader must never see it created but still empty.
  writeFileSync(${JSON.stringify(readyFile + ".tmp")}, join(lock, token), {flag: 'wx'});
  renameSync(${JSON.stringify(readyFile + ".tmp")}, ${JSON.stringify(readyFile)});
  // Stand still until SIGKILL, before withFileLock can run its callback or release the lock.
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0);
};
syncBuiltinESMExports();
// A daemon that is no Node program (#2519) loads none of this. It stops itself at the same place.
process.env.ORRERY_TEST_LOCK_BARRIER = ${JSON.stringify(JSON.stringify({ arm: armFile, ready: readyFile }))};
`;
  return {
    preload,
    async arm(lock: string) {
      selectedLock = lock;
      await writeFile(armFile, lock, { flag: "wx" });
    },
    async publishedOwner() {
      const path = await until(
        async () => {
          try {
            return await readFile(readyFile, "utf8");
          } catch (error) {
            if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
            throw error;
          }
        },
        (value) => value !== undefined,
        "published journal lock owner crash barrier",
      );
      if (!path || dirname(path) !== selectedLock || !/^owner\.\d+\.[a-f0-9-]+\.json$/.test(basename(path)))
        throw new Error("Unexpected journal crash boundary");
      ownerPath = path;
      return JSON.parse(await readFile(path, "utf8")) as { pid: number; host: string; at: number };
    },
    async ownerPresent() {
      if (!ownerPath) throw new Error("Journal owner has not been observed");
      const path = ownerPath;
      // On macOS the folder that the lock's next holder makes is closed to its owner too, until the token is in it
      // (`UNFILLED_MODE` in the store's file-lock.ts). For that moment nobody can say what is inside.
      const present = await until(
        async () => {
          try {
            await access(path);
            return true;
          } catch (error) {
            const { code } = error as NodeJS.ErrnoException;
            if (code === "ENOENT") return false;
            if (code === "EACCES" && process.platform === "darwin") return undefined;
            throw error;
          }
        },
        (value) => value !== undefined,
        "the journal lock's folder to open",
      );
      return present!;
    },
  };
}
