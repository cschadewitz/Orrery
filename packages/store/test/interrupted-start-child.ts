/**
 * The processes of interrupted-start-2491.test.ts, started with `<mode> <dir> ...`:
 *
 * - `start`: the store steps of a daemon's first start, in its order.
 * - `contend <kind> <rounds> [umask]`: takes one lock again and again, as this build (`new`) or as a release
 *   from before #2491 (`old`), and exits with 3 if anyone else is ever inside with it.
 */
import { randomUUID } from "node:crypto";
import { mkdir, readdir, readFile, rmdir, unlink, writeFile } from "node:fs/promises";
import { hostname } from "node:os";
import { join } from "node:path";
import { enterStoreFormat, withFileLock, workspaceIdentity } from "@orrery/store";

const [mode, dir, kind, rounds, umask] = process.argv.slice(2) as [string, string, string?, string?, string?];
if (umask) process.umask(Number.parseInt(umask, 8));
const code = (error: unknown) => (error as NodeJS.ErrnoException).code ?? "";
const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

/** `withFileLock` as 0.10 has it: `mkdir`, then the token; `unlink`, then `rmdir`. */
async function oldLock(path: string, fn: () => Promise<void>): Promise<void> {
  const token = `owner.${process.pid}.${randomUUID()}.json`;
  for (;;) {
    try {
      await mkdir(path);
      break;
    } catch (error) {
      if (!["EEXIST", "EPERM", "EACCES"].includes(code(error))) throw error;
    }
    try {
      const names = await readdir(path);
      if (names.length === 1) {
        const { pid } = JSON.parse(await readFile(join(path, names[0]!), "utf8")) as { pid: number };
        try {
          process.kill(pid, 0);
        } catch {
          await unlink(join(path, names[0]!));
          await rmdir(path);
          continue;
        }
      }
    } catch (error) {
      if (!(error instanceof SyntaxError) && !["ENOENT", "EPERM", "EACCES"].includes(code(error))) throw error;
    }
    await pause(Math.random() * 4);
  }
  // The gap an older release leaves: the lock is taken, and nothing says by whom.
  if (Math.random() < 0.3) await pause(Math.random() * 3);
  await writeFile(join(path, token), JSON.stringify({ pid: process.pid, at: Date.now(), host: hostname() }), {
    flag: "wx",
  });
  try {
    await fn();
  } finally {
    await unlink(join(path, token));
    await rmdir(path);
  }
}

if (mode === "start") {
  const store = join(dir, ".orrery");
  await enterStoreFormat(store, { appVersion: "0.11.0", mode: "write" });
  await workspaceIdentity(store);
  await mkdir(join(dir, "auth"), { recursive: true });
  await withFileLock(join(dir, "auth", "credentials.json.lock"), async () => undefined);
  process.stdout.write("started\n");
} else {
  const inside = join(dir, "..", "inside");
  const lock = join(dir, "x.lock");
  const work = async () => {
    try {
      await writeFile(inside, String(process.pid), { flag: "wx" });
    } catch (error) {
      if (code(error) === "EEXIST") process.exit(3);
      throw error;
    }
    if (Math.random() < 0.2) await pause(1);
    await unlink(inside);
  };
  for (let i = 0; i < Number(rounds); i++) await (kind === "old" ? oldLock(lock, work) : withFileLock(lock, work));
}
