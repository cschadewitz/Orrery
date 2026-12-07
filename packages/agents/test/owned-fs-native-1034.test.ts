/**
 * Directory-bound new-file creation on macOS and Windows through the desktop app's native addon
 * (#1034, `owned-fs-native.ts`, `packages/app/native/diagnostics/owned-fs.c`).
 *
 * The first block needs no addon: a stand-in shows how the daemon maps its answers. The second
 * runs against the real addon named by `ORRERY_OWNED_FS_ADDON_TEST` (the Owned fs native
 * workflow builds it on Linux, macOS and Windows); `ORRERY_OWNED_FS_NATIVE_REQUIRED=1` makes a
 * missing addon a failure rather than a skip.
 */
import { lstat, mkdir, mkdtemp, readdir, readFile, rename, rm, stat, symlink, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  bindOwnedFs,
  loadOwnedFsNativeAddon,
  newFileMode,
  OwnedFsFailedWithoutEffect,
  OwnedFsNotDispatched,
  ownedFsNativeAddon,
  setOwnedFsNativeAddonForTest,
  writeBound,
  writeCompatibility,
  type OwnedFsNativeAddon,
  type OwnedFsNativeResult,
} from "@orrery/agents";

const dirs: string[] = [];
afterEach(async () => {
  setOwnedFsNativeAddonForTest(undefined);
  for (const d of dirs.splice(0)) await rm(d, { recursive: true, force: true });
});
async function dir(): Promise<string> {
  const d = realpathSync(await mkdtemp(join(tmpdir(), "orrery-owned-native-")));
  dirs.push(d);
  return d;
}

const asPlatform = async <T>(platform: NodeJS.Platform, work: () => Promise<T>): Promise<T> => {
  const original = Object.getOwnPropertyDescriptor(process, "platform")!;
  Object.defineProperty(process, "platform", { value: platform });
  try {
    return await work();
  } finally {
    Object.defineProperty(process, "platform", original);
  }
};

/** Whether an error says the write may have changed something. */
const effectUnknown = (error: unknown) =>
  error instanceof Error && !(error instanceof OwnedFsNotDispatched) && !(error instanceof OwnedFsFailedWithoutEffect);

describe("the daemon's side of the native addon (#1034)", () => {
  const standIn = (result: OwnedFsNativeResult, calls: unknown[][] = []): OwnedFsNativeAddon => ({
    create: (...args) => {
      calls.push(args);
      return Promise.resolve(result);
    },
  });

  it("takes a new file on macOS and Windows the bound way only once the addon is loaded", async () => {
    const d = await dir();
    const binding = bindOwnedFs(join(d, "new"))!;
    for (const platform of ["darwin", "win32"] as const) {
      await asPlatform(platform, async () => {
        setOwnedFsNativeAddonForTest(undefined);
        expect(newFileMode(binding)).toBe("compatibility");
        setOwnedFsNativeAddonForTest(standIn({ code: 0, message: "" }));
        expect(newFileMode(binding)).toBe("bound");
        // The compatibility path is then refused before any change, as on Linux.
        await expect(writeCompatibility(binding, "x")).rejects.toBeInstanceOf(OwnedFsNotDispatched);
      });
    }
  });

  it("creates a new file whose directories must be made through the addon, but never counts it as bound", async () => {
    const d = await dir();
    const binding = bindOwnedFs(join(d, "x", "new"))!;
    for (const platform of ["darwin", "win32"] as const) {
      const calls: unknown[][] = [];
      setOwnedFsNativeAddonForTest(standIn({ code: 0, message: "" }, calls));
      await asPlatform(platform, async () => {
        expect(newFileMode(binding)).toBe("compatibility");
        await expect(writeBound(binding, "x")).rejects.toBeInstanceOf(OwnedFsNotDispatched);
        await writeCompatibility(binding, "x");
      });
      expect(calls).toHaveLength(1);
    }
  });

  it("is never used on Linux, which binds in JavaScript", async () => {
    setOwnedFsNativeAddonForTest(standIn({ code: 0, message: "" }));
    await asPlatform("linux", () => Promise.resolve(expect(ownedFsNativeAddon()).toBeUndefined()));
  });

  it("hands the addon the anchor, its identity, the directories to make and the file's name", async () => {
    const d = await dir();
    const binding = bindOwnedFs(join(d, "x", "y", "new.ts"))!;
    const calls: unknown[][] = [];
    setOwnedFsNativeAddonForTest(standIn({ code: 0, message: "" }, calls));
    await asPlatform("darwin", () => writeCompatibility(binding, "ünï"));
    expect(calls).toHaveLength(1);
    const [anchor, identity, names, file, content] = calls[0]!;
    expect([anchor, identity, names, file]).toEqual([d, binding.identity, ["x", "y"], "new.ts"]);
    expect((content as Buffer).toString("utf8")).toBe("ünï");
  });

  it("maps each answer to what it says about the effect", async () => {
    const d = await dir();
    const binding = bindOwnedFs(join(d, "new"))!;
    const outcome = async (result: OwnedFsNativeResult) => {
      setOwnedFsNativeAddonForTest(standIn(result));
      return asPlatform("win32", () =>
        writeBound(binding, "x").then(
          () => "created",
          (e: unknown) => e,
        ),
      );
    };
    expect(await outcome({ code: 0, message: "" })).toBe("created");
    expect(await outcome({ code: 1, message: "a file appeared before it was created" })).toBeInstanceOf(
      OwnedFsNotDispatched,
    );
    expect(await outcome({ code: 2, message: "the directory could not be opened" })).toBeInstanceOf(
      OwnedFsFailedWithoutEffect,
    );
    expect(effectUnknown(await outcome({ code: 3, message: "the write stopped" }))).toBe(true);
  });

  it("takes an addon that refused its arguments as failed without effect", async () => {
    const d = await dir();
    setOwnedFsNativeAddonForTest({ create: () => Promise.reject(new TypeError("owned-fs: invalid arguments")) });
    const error = await asPlatform("darwin", () =>
      writeBound(bindOwnedFs(join(d, "new"))!, "x").catch((e: unknown) => e),
    );
    expect(error).toBeInstanceOf(OwnedFsFailedWithoutEffect);
  });

  it("loads only an absolute path on a platform that uses it, and only an addon of the expected shape", async () => {
    const d = await dir();
    await writeFile(join(d, "not-an-addon.js"), "module.exports = { create() {} };");
    await asPlatform("darwin", () => {
      expect(loadOwnedFsNativeAddon("relative/owned_fs.node")).toBe(false);
      expect(loadOwnedFsNativeAddon(join(d, "missing.node"))).toBe(false);
      // No `ownedFsVersion: 1`: not this addon.
      expect(loadOwnedFsNativeAddon(join(d, "not-an-addon.js"))).toBe(false);
      return Promise.resolve();
    });
    expect(loadOwnedFsNativeAddon(join(d, "not-an-addon.js"))).toBe(false);
  });
});

const addonPath = process.env.ORRERY_OWNED_FS_ADDON_TEST;
const required = process.env.ORRERY_OWNED_FS_NATIVE_REQUIRED === "1";

describe.runIf(addonPath !== undefined || required)("the native addon itself (#1034)", () => {
  it("is present when the workflow says it must be", () => {
    expect(addonPath).toBeDefined();
  });

  /** The real addon, loaded directly (it runs on Linux too, where the daemon does not use it). */
  const real = async (): Promise<OwnedFsNativeAddon> => {
    const { createRequire } = await import("node:module");
    return createRequire(import.meta.url)(addonPath!) as OwnedFsNativeAddon;
  };
  const idOf = async (path: string) => {
    const s = await stat(path, { bigint: true });
    return `${s.dev}:${s.ino}`;
  };

  it("checks the anchor by the same identity Node's stat reports, and makes the directories and the file", async () => {
    const d = await dir();
    const addon = await real();
    const result = await addon.create(d, await idOf(d), ["x", "y"], "new.ts", Buffer.from("new"));
    expect(result).toEqual({ code: 0, message: "" });
    expect(await readFile(join(d, "x", "y", "new.ts"), "utf8")).toBe("new");
  });

  it("refuses, making nothing, an anchor that is not the bound directory", async () => {
    const d = await dir();
    const under = join(d, "under");
    await mkdir(under);
    const identity = await idOf(under);
    await rename(under, join(d, "moved"));
    await mkdir(under);
    const addon = await real();
    expect((await addon.create(under, identity, ["x"], "new", Buffer.from("x"))).code).toBe(1);
    expect(await readdir(under)).toEqual([]);
    expect(await readdir(join(d, "moved"))).toEqual([]);
  });

  it("refuses, making nothing there or where it leads, an anchor that became a link or junction", async () => {
    const d = await dir();
    const under = join(d, "under");
    const elsewhere = join(d, "elsewhere");
    await mkdir(under);
    await mkdir(elsewhere);
    const identity = await idOf(under);
    await rm(under, { recursive: true });
    await symlink(elsewhere, under, process.platform === "win32" ? "junction" : "dir");
    const addon = await real();
    expect((await addon.create(under, identity, ["x"], "new", Buffer.from("x"))).code).toBe(1);
    expect(await readdir(elsewhere)).toEqual([]);
  });

  it("refuses as not dispatched a name that already exists, a directory or the file, and leaves it alone", async () => {
    const d = await dir();
    await mkdir(join(d, "x"));
    await writeFile(join(d, "f"), "theirs");
    const addon = await real();
    expect((await addon.create(d, await idOf(d), ["x"], "new", Buffer.from("x"))).code).toBe(1);
    expect(await readdir(join(d, "x"))).toEqual([]);
    expect((await addon.create(d, await idOf(d), [], "f", Buffer.from("x"))).code).toBe(1);
    expect(await readFile(join(d, "f"), "utf8")).toBe("theirs");
  });

  it("follows no link already at the file's name: an exclusive create refuses it", async () => {
    const d = await dir();
    const elsewhere = join(d, "elsewhere");
    await mkdir(elsewhere);
    if (process.platform === "win32") await symlink(elsewhere, join(d, "f"), "junction");
    else await symlink(join(elsewhere, "target"), join(d, "f"));
    const addon = await real();
    expect((await addon.create(d, await idOf(d), [], "f", Buffer.from("x"))).code).toBe(1);
    expect(await readdir(elsewhere)).toEqual([]);
  });

  it("refuses arguments outside its contract before doing anything", async () => {
    const d = await dir();
    const addon = await real();
    const id = await idOf(d);
    for (const args of [
      [d, id, ["a/b"], "new", Buffer.from("x")],
      [d, id, [], "a/b", Buffer.from("x")],
      [d, id, [""], "new", Buffer.from("x")],
      [d, id, ["."], "new", Buffer.from("x")],
      [d, id, [], "new", "not a buffer"],
      [d, id, [".."], "new", Buffer.from("x")],
      [d, id, "not an array", "new", Buffer.from("x")],
    ] as const)
      expect(() => (addon.create as (...a: unknown[]) => unknown)(...args)).toThrow(TypeError);
    expect(await readdir(d)).toEqual([]);
  });

  it.runIf(process.platform === "darwin" || process.platform === "win32")(
    "is what the daemon's own write uses once loaded: bound in a directory that exists, compatibility with directories to make",
    async () => {
      expect(loadOwnedFsNativeAddon(addonPath!)).toBe(true);
      const d = await dir();
      const file = join(d, "x", "y", "new.ts");
      const binding = bindOwnedFs(file)!;
      expect(newFileMode(binding)).toBe("compatibility");
      await writeCompatibility(binding, "new");
      expect(await readFile(file, "utf8")).toBe("new");
      expect((await lstat(join(d, "x"))).isDirectory()).toBe(true);
      const sibling = bindOwnedFs(join(d, "x", "y", "sibling.ts"))!;
      expect(newFileMode(sibling)).toBe("bound");
      await writeBound(sibling, "s");
      expect(await readFile(join(d, "x", "y", "sibling.ts"), "utf8")).toBe("s");
      // A file that appeared meanwhile is left alone and the write is not dispatched.
      const again = bindOwnedFs(join(d, "x", "other"))!;
      await writeFile(join(d, "x", "other"), "theirs");
      await expect(writeBound(again, "mine")).rejects.toBeInstanceOf(OwnedFsNotDispatched);
      expect(await readFile(join(d, "x", "other"), "utf8")).toBe("theirs");
    },
  );
});
