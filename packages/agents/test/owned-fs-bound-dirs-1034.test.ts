/**
 * A new file that needs directories made first is created anchored to the checked directory on
 * Linux (#1034): every directory is made and opened through the checked, open directory above
 * it, and the file is created through the last one. Nothing is made outside the checked anchor.
 * It is recorded `compatibility`, not `bound`: the directories it makes are checked only for type
 * and device, which does not prove they stay inside the authorized tree (#1034 review).
 */
import { lstat, mkdir, mkdtemp, readdir, readFile, rename, rm, symlink, writeFile } from "node:fs/promises";
import { existsSync, realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";

/** Runs once right after each `mkdir` the module under test makes, to stage a race there. */
const afterMkdir = vi.hoisted(() => ({ hook: undefined as undefined | ((path: string) => Promise<void>) }));
vi.mock("node:fs/promises", async (importOriginal) => {
  const real = await importOriginal<typeof import("node:fs/promises")>();
  const wrapped = async (...args: Parameters<typeof real.mkdir>) => {
    const result = await real.mkdir(...args);
    const hook = afterMkdir.hook;
    if (hook) await hook(String(args[0]));
    return result;
  };
  return { ...real, mkdir: wrapped, default: { ...real, mkdir: wrapped } };
});

const { bindOwnedFs, newFileMode, OwnedFsFailedWithoutEffect, OwnedFsNotDispatched, writeBound, writeCompatibility } =
  await import("@orrery/agents");

const dirs: string[] = [];
afterEach(async () => {
  afterMkdir.hook = undefined;
  for (const d of dirs.splice(0)) await rm(d, { recursive: true, force: true });
});
async function dir(): Promise<string> {
  const d = realpathSync(await mkdtemp(join(tmpdir(), "orrery-bound-dirs-")));
  dirs.push(d);
  return d;
}

/** Whether an error says the write may have changed something (neither "not dispatched" nor "failed without effect"). */
const effectUnknown = (error: unknown) =>
  error instanceof Error && !(error instanceof OwnedFsNotDispatched) && !(error instanceof OwnedFsFailedWithoutEffect);

describe.runIf(process.platform === "linux")("a new file under directories still to be made, on Linux (#1034)", () => {
  it("is written anchored to the checked directory, directories and all, but never counted as bound", async () => {
    const d = await dir();
    const file = join(d, "x", "y", "new.ts");
    const binding = bindOwnedFs(file)!;
    expect(binding).toMatchObject({ exists: false, anchor: d });
    expect(newFileMode(binding)).toBe("compatibility");
    await expect(writeBound(binding, "new")).rejects.toBeInstanceOf(OwnedFsNotDispatched);
    expect(existsSync(join(d, "x"))).toBe(false);
    await writeCompatibility(binding, "new");
    expect(await readFile(file, "utf8")).toBe("new");
    expect((await lstat(join(d, "x"))).isDirectory()).toBe(true);
  });

  it("makes nothing when the anchor was replaced by another directory", async () => {
    const d = await dir();
    const under = join(d, "under");
    await mkdir(under);
    const binding = bindOwnedFs(join(under, "x", "new"))!;
    await rename(under, join(d, "moved"));
    await mkdir(under);
    await expect(writeCompatibility(binding, "new")).rejects.toBeInstanceOf(OwnedFsNotDispatched);
    expect(await readdir(under)).toEqual([]);
    expect(await readdir(join(d, "moved"))).toEqual([]);
  });

  it("makes nothing when the anchor became a link, there or where it leads", async () => {
    const d = await dir();
    const under = join(d, "under");
    const elsewhere = join(d, "elsewhere");
    await mkdir(under);
    await mkdir(elsewhere);
    const binding = bindOwnedFs(join(under, "x", "new"))!;
    await rm(under, { recursive: true });
    await symlink(elsewhere, under);
    await expect(writeCompatibility(binding, "new")).rejects.toBeInstanceOf(OwnedFsNotDispatched);
    expect(await readdir(elsewhere)).toEqual([]);
  });

  it("refuses as not dispatched a directory that appeared before the first was made, and leaves it alone", async () => {
    const d = await dir();
    const binding = bindOwnedFs(join(d, "x", "new"))!;
    await mkdir(join(d, "x"));
    await writeFile(join(d, "x", "theirs"), "theirs");
    await expect(writeCompatibility(binding, "new")).rejects.toBeInstanceOf(OwnedFsNotDispatched);
    expect(await readdir(join(d, "x"))).toEqual(["theirs"]);
  });

  it("refuses as an unknown effect a deeper directory that appeared after one was made", async () => {
    const d = await dir();
    const binding = bindOwnedFs(join(d, "x", "y", "new"))!;
    afterMkdir.hook = async (path) => {
      afterMkdir.hook = undefined;
      // `x` was just made through the anchor; `x/y` appears before Orrery makes it.
      expect(path).toMatch(/^\/proc\/self\/fd\/\d+\/x$/);
      await mkdir(join(d, "x", "y"));
    };
    const error = await writeCompatibility(binding, "new").catch((e: unknown) => e);
    expect(effectUnknown(error)).toBe(true);
    expect(await readdir(join(d, "x", "y"))).toEqual([]);
  });

  it("follows no link put in place of a directory it just made: nothing is created where it leads", async () => {
    const d = await dir();
    const elsewhere = join(d, "elsewhere");
    await mkdir(elsewhere);
    const binding = bindOwnedFs(join(d, "x", "new"))!;
    afterMkdir.hook = async () => {
      afterMkdir.hook = undefined;
      await rename(join(d, "x"), join(d, "made"));
      await symlink(elsewhere, join(d, "x"));
    };
    const error = await writeCompatibility(binding, "new").catch((e: unknown) => e);
    expect(effectUnknown(error)).toBe(true);
    expect(await readdir(elsewhere)).toEqual([]);
    expect(await readdir(join(d, "made"))).toEqual([]);
  });

  it("keeps to the checked directory when it is renamed away after a directory was made, never to a new one at its name", async () => {
    const d = await dir();
    const under = join(d, "under");
    await mkdir(under);
    const binding = bindOwnedFs(join(under, "x", "new"))!;
    afterMkdir.hook = async () => {
      afterMkdir.hook = undefined;
      // The checked anchor is renamed away and an empty directory takes its name: the work
      // continues through the open descriptors, inside the directory that was checked.
      await rename(under, join(d, "moved"));
      await mkdir(under);
    };
    await writeCompatibility(binding, "new");
    expect(existsSync(join(under, "x"))).toBe(false);
    expect(await readFile(join(d, "moved", "x", "new"), "utf8")).toBe("new");
  });
});

describe.runIf(process.platform === "linux")("a new file in a directory that exists, on Linux (#1034)", () => {
  it("is the bound path, recorded as such", async () => {
    const d = await dir();
    const binding = bindOwnedFs(join(d, "new.ts"))!;
    expect(newFileMode(binding)).toBe("bound");
    await expect(writeCompatibility(binding, "x")).rejects.toBeInstanceOf(OwnedFsNotDispatched);
    await writeBound(binding, "new");
    expect(await readFile(join(d, "new.ts"), "utf8")).toBe("new");
  });
});
