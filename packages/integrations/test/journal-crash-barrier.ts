/** Test-only crash placement: retain a real published journal owner until SIGKILL. */
import { access, readFile, writeFile } from "node:fs/promises";
import { basename, dirname, join } from "node:path";
import { until } from "./mcp-operator-production-fixture.js";

export function journalCrashBarrier(root: string) {
  const armFile = join(root, "journal-crash-arm");
  const readyFile = join(root, "journal-crash-ready");
  let selectedLock: string | undefined;
  let ownerPath: string | undefined;
  // Forward every actual rename unchanged. Only the one that publishes the selected lock with its
  // owner token in it (#2491) is held once complete, before withFileLock can run its callback or
  // release the lock. There is no replacement store, handler, credential or recovery implementation.
  const preload = `
import fs from 'node:fs/promises';
import { join } from 'node:path';
import { syncBuiltinESMExports } from 'node:module';
const rename = fs.rename;
let held = false;
fs.rename = async (...args) => {
  const result = await rename(...args);
  const lock = String(args[1]);
  if (held || !lock.endsWith('.jsonl.lock')) return result;
  let selected;
  try { selected = await fs.readFile(${JSON.stringify(armFile)}, 'utf8'); }
  catch (error) { if (error.code === 'ENOENT') return result; throw error; }
  if (lock !== selected) return result;
  held = true;
  const [token] = await fs.readdir(lock);
  await fs.unlink(${JSON.stringify(armFile)});
  // Publish the ready file whole: a reader must never see it created but still empty.
  await fs.writeFile(${JSON.stringify(readyFile + ".tmp")}, join(lock, token), {flag: 'wx'});
  await rename(${JSON.stringify(readyFile + ".tmp")}, ${JSON.stringify(readyFile)});
  await new Promise(() => {});
};
syncBuiltinESMExports();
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
      try {
        await access(ownerPath);
        return true;
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code === "ENOENT") return false;
        throw error;
      }
    },
  };
}
