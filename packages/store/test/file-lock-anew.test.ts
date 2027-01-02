/**
 * Between a contender's look at the names in a lock and its next call on the token, the lock is given
 * up and another contender has made its own, not filled yet. On macOS that directory lets nobody look
 * for a token in it (#2491), so the call gives EACCES, where other systems say ENOENT.
 */
import { mkdirSync, rmSync } from "node:fs";
import { mkdir, mkdtemp, readdir, readFile, rm, unlink, writeFile } from "node:fs/promises";
import { hostname, tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { withFileLock } from "../src/file-lock.js";

vi.mock("node:fs/promises", async (original) => {
  const actual = await original<typeof import("node:fs/promises")>();
  return { ...actual, readFile: vi.fn(actual.readFile), unlink: vi.fn(actual.unlink) };
});

/** The mode this build gives a lock it has not filled yet; macOS drops the sticky bit. */
const UNFILLED = process.platform === "darwin" ? 0o600 : 0o1500;
/** Above every pid a system gives out. */
const DEAD = 2_147_483_647;

const dirs: string[] = [];
async function scratch(): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), "orrery-lock-anew-"));
  dirs.push(dir);
  return dir;
}
afterEach(async () => {
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});

/** A lock held by `pid`, whose first `call` on the token gives EACCES: with the new lock there first if `anew`. */
async function refusing(call: "readFile" | "unlink", pid: number, anew: boolean) {
  const dir = await scratch();
  const lock = join(dir, "x.lock");
  await mkdir(lock);
  await writeFile(join(lock, `owner.${pid}.dead-beef.json`), JSON.stringify({ pid, at: 0, host: hostname() }));
  vi.mocked(call === "unlink" ? unlink : readFile).mockImplementationOnce(async () => {
    if (anew) {
      rmSync(lock, { recursive: true });
      mkdirSync(lock, { mode: UNFILLED });
    }
    throw Object.assign(new Error("EACCES: refused"), { code: "EACCES" });
  });
  return { dir, lock };
}

describe.runIf(process.platform !== "win32")("a lock made anew under a contender", () => {
  it.each([
    ["readFile", process.pid],
    ["unlink", DEAD],
  ] as const)("is waited for like any other (%s)", async (call, pid) => {
    const { dir, lock } = await refusing(call, pid, true);
    // Nobody fills it, so this contender takes it over in the end.
    expect(await withFileLock(lock, async () => "written", { timeoutMs: 5_000 })).toBe("written");
    expect(await readdir(dir)).toEqual([]);
  });

  it.each([
    ["readFile", process.pid],
    ["unlink", DEAD],
  ] as const)("is not taken for the reason while the token is still there (%s)", async (call, pid) => {
    const { lock } = await refusing(call, pid, false);
    let wrote = false;
    const work = async () => {
      wrote = true;
    };
    await expect(withFileLock(lock, work, { timeoutMs: 5_000 })).rejects.toMatchObject({ code: "EACCES" });
    expect(wrote).toBe(false);
    expect(await readdir(lock)).toEqual([`owner.${pid}.dead-beef.json`]);
  });

  // The same with nothing made up: what this system really says to contenders that never pause.
  it("is waited for when many want one lock", { timeout: 60_000 }, async () => {
    const dir = await scratch();
    const contend = async () => {
      for (let i = 0; i < 150; i++)
        await withFileLock(join(dir, "x.lock"), async () => undefined, { timeoutMs: 20_000 });
    };
    await Promise.all(Array.from({ length: 8 }, contend));
    expect(await readdir(dir)).toEqual([]);
  });
});
