import { readFile } from "node:fs/promises";
import { afterAll, describe, expect, it } from "vitest";
import {
  APP_STATE_EPOCH,
  BUILD_STORE_EPOCH,
  feedInstalledIdentity,
  INSTALLED_IDENTITY_FEED_KEYS,
  installedIdentity,
  installedManifest,
  ownRollbackState,
  ROLLBACK_CONTRACT,
  rollbackCompatible,
  updateGoBackEnabled,
  type RollbackState,
} from "../src/update-go-back.js";

const json = async (path: string) => JSON.parse(await readFile(new URL(path, import.meta.url), "utf8"));
const own: RollbackState = { storeEpoch: "operator-journals-v4", appStateEpoch: APP_STATE_EPOCH, electronMajor: 45 };

describe("update-go-back flag (#995)", () => {
  it("is off unless ORRERY_INCUBATING names it", () => {
    expect(updateGoBackEnabled({ env: {} })).toBe(false);
    expect(updateGoBackEnabled({ env: { ORRERY_EXPERIMENTAL: "update-go-back" } })).toBe(false);
    expect(updateGoBackEnabled({ env: { ORRERY_INCUBATING: "update-go-back" } })).toBe(true);
    expect(updateGoBackEnabled({ env: { ORRERY_INCUBATING: "all" } })).toBe(true);
  });
});

describe("rollback compatibility contract (#995)", () => {
  it("is the block release-compatibility.json carries", async () => {
    const release = await json("../../../release-compatibility.json");
    expect(release.rollback).toEqual(ROLLBACK_CONTRACT);
  });

  it("promises only this build's own state: store epoch, app-state epoch and Electron major", async () => {
    const release = await json("../../../release-compatibility.json");
    const app = await json("../../app/package.json");
    const electronMajor = Number(/(\d+)\./.exec(app.devDependencies.electron)?.[1]);
    expect(electronMajor).toBeGreaterThan(0);
    // Anything else would be a promise about an older format this build cannot check. A release
    // that lists more must replace this test with the evidence that the older version reads it.
    for (const entry of ROLLBACK_CONTRACT.predecessors)
      expect(entry).toEqual({ storeEpoch: release.storeEpoch, appStateEpoch: APP_STATE_EPOCH, electronMajor });
  });

  it("matches a predecessor exactly, never by a single field", () => {
    expect(rollbackCompatible(ROLLBACK_CONTRACT, own)).toBe(true);
    expect(rollbackCompatible(ROLLBACK_CONTRACT, { ...own, storeEpoch: "operator-journals-v3" })).toBe(false);
    expect(rollbackCompatible(ROLLBACK_CONTRACT, { ...own, appStateEpoch: "app-state-v0" })).toBe(false);
    expect(rollbackCompatible(ROLLBACK_CONTRACT, { ...own, electronMajor: 44 })).toBe(false);
  });

  it("refuses an empty contract and anything malformed", () => {
    expect(rollbackCompatible({ version: 1, predecessors: [] }, own)).toBe(false);
    expect(rollbackCompatible({ version: 2, predecessors: [own] } as never, own)).toBe(false);
    expect(rollbackCompatible(ROLLBACK_CONTRACT, { ...own, extra: true } as never)).toBe(false);
    expect(rollbackCompatible(ROLLBACK_CONTRACT, { ...own, electronMajor: 45.5 })).toBe(false);
  });
});

describe("own rollback state (#995)", () => {
  it("is this build's store epoch, app-state epoch and the running Electron major", async () => {
    const release = await json("../../../release-compatibility.json");
    expect(BUILD_STORE_EPOCH).toBe(release.storeEpoch);
    expect(ownRollbackState("45.5.0")).toEqual({
      storeEpoch: release.storeEpoch,
      appStateEpoch: APP_STATE_EPOCH,
      electronMajor: 45,
    });
    expect(rollbackCompatible(ROLLBACK_CONTRACT, ownRollbackState("45.5.0")!)).toBe(true);
    expect(ownRollbackState(undefined)).toBeUndefined();
    expect(ownRollbackState("x.y")).toBeUndefined();
  });
});

describe("installed identity (#995 stage 3)", () => {
  const dirs: string[] = [];
  const tree = async (files: Record<string, string>) => {
    const { mkdtemp, mkdir, writeFile } = await import("node:fs/promises");
    const { tmpdir } = await import("node:os");
    const { dirname, join } = await import("node:path");
    const root = await mkdtemp(join(tmpdir(), "orrery-identity-"));
    dirs.push(root);
    for (const [path, text] of Object.entries(files)) {
      await mkdir(dirname(join(root, path)), { recursive: true });
      await writeFile(join(root, path), text);
    }
    return root;
  };
  afterAll(async () => {
    const { rm } = await import("node:fs/promises");
    for (const dir of dirs) await rm(dir, { recursive: true, force: true });
  });

  it("is the same for the unpacked build and the install, which adds only the uninstaller", async () => {
    const build = { "Orrery.exe": "exe", "resources/app.asar": "asar", "resources/daemon/orrery-daemon.mjs": "d" };
    const unpacked = await installedIdentity(await tree(build));
    const installed = await installedIdentity(await tree({ ...build, "Uninstall Orrery.exe": "generated" }));
    expect(unpacked).toEqual(installed);
    expect(unpacked?.files).toBe(3);
  });

  it("changes when any file's bytes, name or presence changes", async () => {
    const base = await installedIdentity(await tree({ "Orrery.exe": "exe", "resources/app.asar": "asar" }));
    for (const files of [
      { "Orrery.exe": "exe", "resources/app.asar": "other" },
      { "Orrery.exe": "exe", "resources/app2.asar": "asar" },
      { "Orrery.exe": "exe", "resources/app.asar": "asar", "extra.dll": "x" },
      { "Orrery.exe": "exe" },
      // An uninstaller-like name below the top level is a real file, not the generated one.
      { "Orrery.exe": "exe", "resources/app.asar": "asar", "resources/Uninstall Orrery.exe": "x" },
    ])
      expect(await installedIdentity(await tree(files))).not.toEqual(base);
  });

  it("is a stable manifest: sorted, one line per file, paths with slashes", () => {
    expect(
      installedManifest([
        { path: "b", sha512: "2" },
        { path: "a/c", sha512: "1" },
        { path: "Uninstall Orrery.exe", sha512: "3" },
      ]),
    ).toBe("a/c\u00001\nb\u00002\n");
    expect(() =>
      installedManifest([
        { path: "a", sha512: "1" },
        { path: "a", sha512: "2" },
      ]),
    ).toThrow("duplicate");
  });

  it("refuses links and empty or missing directories", async () => {
    const { symlink } = await import("node:fs/promises");
    const { join } = await import("node:path");
    const root = await tree({ "Orrery.exe": "exe" });
    await symlink(join(root, "Orrery.exe"), join(root, "link.exe"));
    expect(await installedIdentity(root)).toBeUndefined();
    expect(await installedIdentity(await tree({}))).toBeUndefined();
    expect(await installedIdentity(join(root, "missing"))).toBeUndefined();
  });
});

describe("feedInstalledIdentity", () => {
  it("reads the channel file's two flat keys, and nothing when neither is there", () => {
    expect(feedInstalledIdentity({ version: "0.9.1", orreryInstalledSha512: "x", orreryInstalledFiles: 3 })).toEqual({
      sha512: "x",
      files: 3,
    });
    // Half an identity is passed on as is, for the schema to refuse.
    expect(feedInstalledIdentity({ orreryInstalledSha512: "x" })).toEqual({ sha512: "x", files: undefined });
    expect(feedInstalledIdentity({ version: "0.9.1" })).toBeUndefined();
    expect(INSTALLED_IDENTITY_FEED_KEYS).toEqual({ sha512: "orreryInstalledSha512", files: "orreryInstalledFiles" });
  });
});
