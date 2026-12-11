/**
 * Pruning format backups after a carryover: Windows can still list a scratch directory the same
 * start has just removed (its name stays until the last handle closes), so a listed scratch entry
 * that is already gone is skipped. Any other failure to inspect one still stops the start.
 */
import { mkdir, mkdtemp, readdir, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";

const vanished = new Set<string>();
const broken = new Set<string>();

vi.mock("node:fs/promises", async (importOriginal) => {
  const actual = await importOriginal<typeof import("node:fs/promises")>();
  const fail = (code: string, path: string) => Object.assign(new Error(`${code}: lstat '${path}'`), { code });
  return {
    ...actual,
    lstat: (async (path: string, options?: unknown) => {
      const name = String(path).split(/[\\/]/).pop()!;
      if (vanished.has(name)) throw fail("ENOENT", String(path));
      if (broken.has(name)) throw fail("EIO", String(path));
      return (actual.lstat as (p: string, o?: unknown) => Promise<unknown>)(path, options);
    }) as typeof actual.lstat,
  };
});

const { pruneFormatBackups } = await import("../src/store-format-carryover.js");
const { posixPrivateCopy, STORE_FORMAT_BACKUP_DIR } = await import("../src/index.js");

const SCRATCH_GONE = ".validate-987620a0-f4aa-49e4-9b44-4bfa12d60d10";
const SCRATCH_LEFT = ".partial-0b1c2d3e-4f50-4617-8899-aabbccddeeff";

async function storeWithScratch(): Promise<{ store: string; root: string }> {
  const store = join(await mkdtemp(join(tmpdir(), "orrery-store-prune-")), ".orrery");
  const root = join(store, STORE_FORMAT_BACKUP_DIR);
  await mkdir(root, { recursive: true, mode: 0o700 });
  for (const name of [SCRATCH_GONE, SCRATCH_LEFT]) {
    await mkdir(join(root, name), { mode: 0o700 });
    await writeFile(join(root, name, "x"), "x");
  }
  return { store, root };
}

afterEach(() => {
  vanished.clear();
  broken.clear();
});

describe.skipIf(process.platform === "win32")("pruneFormatBackups", () => {
  it("skips a listed scratch directory that is already gone and removes the rest", async () => {
    const { store, root } = await storeWithScratch();
    vanished.add(SCRATCH_GONE);
    await expect(pruneFormatBackups(store, join(root, "none"), posixPrivateCopy)).resolves.toBeUndefined();
    // The fake "gone" entry still exists on this file system; only the inspection was refused.
    expect((await readdir(root)).sort()).toEqual([SCRATCH_GONE]);
  });

  it("still stops when a scratch entry cannot be inspected for another reason", async () => {
    const { store, root } = await storeWithScratch();
    broken.add(SCRATCH_GONE);
    await expect(pruneFormatBackups(store, join(root, "none"), posixPrivateCopy)).rejects.toMatchObject({
      code: "EIO",
    });
  });
});
