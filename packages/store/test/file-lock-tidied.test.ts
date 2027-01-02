/** Another process tidies a lock's claim that has no token yet: its maker starts over (#2491). */
import { rmdirSync, writeFileSync } from "node:fs";
import { mkdtemp, readdir, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { Worker } from "node:worker_threads";
import { afterEach, describe, expect, it, vi } from "vitest";
import { withFileLock } from "../src/file-lock.js";

vi.mock("node:fs", async (original) => {
  const actual = await original<typeof import("node:fs")>();
  return { ...actual, writeFileSync: vi.fn(actual.writeFileSync) };
});

const dirs: string[] = [];
async function scratch(): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), "orrery-lock-tidied-"));
  dirs.push(dir);
  return dir;
}
afterEach(async () => {
  vi.mocked(writeFileSync).mockClear();
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});

/** Refuses the first token that is written with `code`, and tidies its claim first if `gone`. */
function refuseFirst(code: string, gone: boolean) {
  vi.mocked(writeFileSync).mockImplementationOnce((token) => {
    const claim = dirname(String(token));
    expect(basename(claim)).toMatch(/^\.orrery-host-/);
    if (gone) rmdirSync(claim);
    throw Object.assign(new Error(`${code}: refused`), { code });
  });
}

describe("a claim tidied by another process", () => {
  // macOS has said EINVAL of a token in a directory that went at that moment, where Linux says ENOENT.
  it.each(["ENOENT", "EINVAL"])("is made again when the system says %s of it", async (code) => {
    const dir = await scratch();
    refuseFirst(code, true);
    expect(await withFileLock(join(dir, "x.lock"), async () => "written", { timeoutMs: 5_000 })).toBe("written");
    expect(await readdir(dir)).toEqual([]);
  });

  it("is not taken for the reason while the claim is still there", async () => {
    const dir = await scratch();
    refuseFirst("EINVAL", false);
    let wrote = false;
    const work = async () => {
      wrote = true;
    };
    await expect(withFileLock(join(dir, "x.lock"), work, { timeoutMs: 5_000 })).rejects.toMatchObject({
      code: "EINVAL",
    });
    expect(wrote).toBe(false);
    expect(await readdir(dir)).toEqual([]);
  });

  // The same with nothing made up: what this system really says.
  it("is made again while another process never stops tidying", { timeout: 60_000 }, async () => {
    const dir = await scratch();
    const tidying = new Worker(
      `const { readdirSync, rmdirSync } = require("node:fs");
       const { join } = require("node:path");
       const { workerData: dir } = require("node:worker_threads");
       for (;;)
         for (const name of readdirSync(dir))
           if (name.startsWith(".orrery-host-"))
             try { rmdirSync(join(dir, name)); } catch {}`,
      { eval: true, workerData: dir },
    );
    try {
      await new Promise((resolve) => tidying.once("online", resolve));
      for (let i = 0; i < 300; i++)
        await withFileLock(join(dir, "x.lock"), async () => undefined, { timeoutMs: 20_000 });
    } finally {
      await tidying.terminate();
    }
    expect(await readdir(dir)).toEqual([]);
  });
});
