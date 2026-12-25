/** Test-only crash placement: retain a real published journal owner until SIGKILL. */
import { access, readFile, writeFile } from "node:fs/promises";
import { basename, dirname, join } from "node:path";
import { until } from "./mcp-operator-production-fixture.js";

export function journalCrashBarrier(root: string) {
  const armFile = join(root, "journal-crash-arm");
  const readyFile = join(root, "journal-crash-ready");
  let selectedLock: string | undefined;
  let ownerPath: string | undefined;
  // Forward every actual write unchanged. Only the selected owner's completed
  // publication is held, before withFileLock can run its callback or unlink it.
  // The daemon takes other locks at the same time (the run's lease, for one), and a lock
  // directory is empty for a moment between mkdir and its owner's publication, and between
  // the owner's unlink and rmdir. A kill there leaves a lock production never breaks, so
  // from the hold on no lock is taken or released, and the ready file waits until those
  // already in such a moment have left it.
  // There is no replacement store, handler, credential or recovery implementation.
  const preload = `
import fs from 'node:fs/promises';
import { basename, dirname } from 'node:path';
import { syncBuiltinESMExports } from 'node:module';
const { writeFile, mkdir, unlink, rmdir } = fs;
const forever = () => new Promise(() => {});
const isLock = (path) => String(path).endsWith('.lock');
const isOwner = (path) => isLock(dirname(String(path))) && /^owner\\..*\\.json$/.test(basename(String(path)));
// One entry per lock that may be an empty directory now, found by its path once it is ours.
const empty = new Set();
const entered = new Map();
const enter = async (lock, act) => {
  if (held) return forever();
  const entry = Symbol(lock);
  empty.add(entry);
  try {
    const result = await act();
    entered.set(lock, entry);
    return result;
  } catch (error) { empty.delete(entry); throw error; }
};
const leave = (lock) => empty.delete(entered.get(lock));
let held = false;
fs.mkdir = (path, ...rest) =>
  isLock(path) ? enter(String(path), () => mkdir(path, ...rest)) : mkdir(path, ...rest);
fs.unlink = (path) => (isOwner(path) ? enter(dirname(String(path)), () => unlink(path)) : unlink(path));
fs.rmdir = async (path, ...rest) => {
  const result = await rmdir(path, ...rest);
  leave(String(path));
  return result;
};
fs.writeFile = async (...args) => {
  const result = await writeFile(...args);
  const path = String(args[0]);
  if (isOwner(path)) leave(dirname(path));
  if (held || !dirname(path).endsWith('.jsonl.lock') || !/^owner\\.\\d+\\.[a-f0-9-]+\\.json$/.test(basename(path))) return result;
  let selected;
  try { selected = await fs.readFile(${JSON.stringify(armFile)}, 'utf8'); }
  catch (error) { if (error.code === 'ENOENT') return result; throw error; }
  if (dirname(path) !== selected) return result;
  held = true;
  await fs.unlink(${JSON.stringify(armFile)});
  while (empty.size) await new Promise((resolve) => setTimeout(resolve, 1));
  // Publish the ready file whole: a reader must never see it created but still empty.
  await writeFile(${JSON.stringify(readyFile + ".tmp")}, path, {flag: 'wx'});
  await fs.rename(${JSON.stringify(readyFile + ".tmp")}, ${JSON.stringify(readyFile)});
  await forever();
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
