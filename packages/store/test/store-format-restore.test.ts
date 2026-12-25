/**
 * Restoring a Windows store-format backup (#1797): a verified copy in a new folder, or nothing at
 * all. Runs on any platform, as store-format-windows-slots.test.ts does; what Windows assigns to
 * the restored entries is checked on NTFS by packages/cli/native-probe/store-carryover-probe.ts.
 */
import { cp, lstat, mkdir, mkdtemp, readdir, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { writeArchiveSlot } from "../src/backup-archive.js";
import { snapshotStore } from "../src/store-format-carryover.js";
import {
  carryStoreForward,
  enterStoreFormat,
  posixPrivateCopy,
  readStoreFormat,
  restoreFormatBackup,
  STORE_FORMAT_BACKUP_DIR,
  STORE_FORMAT_BACKUP_MANIFEST,
  STORE_FORMAT_FILE,
  STORE_FORMAT_HISTORY,
  type PrivateCopyBackend,
} from "../src/index.js";

const dirs: string[] = [];
afterEach(async () => {
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});
const temporary = async () => {
  const dir = await mkdtemp(join(tmpdir(), "orrery-store-restore-"));
  dirs.push(dir);
  return dir;
};
const FILES: Record<string, string> = {
  ".workspace-identified": "1\n",
  "private-execution/payload": "opaque",
  "work/item/Cargo.lock": "locked",
  "work/item/empty": "",
  "runs/run_old.jsonl":
    JSON.stringify({
      id: "evt_0",
      seq: 0,
      runId: "run_old",
      at: "2026-01-02T03:04:00.000Z",
      type: "run.created",
      payload: { workflowId: "review", workflowVersion: "1", workspace: { hostId: "local", cwd: "/w" }, vars: {} },
    }) + "\n",
};
const contents = async (dir: string): Promise<Record<string, string>> => {
  const out: Record<string, string> = {};
  for (const [path, entry] of await snapshotStore(dir))
    out[path] = entry.type === "dir" ? "" : `file:${await readFile(join(dir, path), "utf8")}`;
  return out;
};
const windows = { appVersion: "0.11.0", platform: "win32" as const, privacy: posixPrivateCopy };
/** A store carried forward as on Windows, and the slot archive holding it as it was before. */
async function carried(epoch?: string): Promise<{ root: string; store: string; archive: string }> {
  const root = await temporary();
  const store = join(root, ".orrery");
  for (const [path, text] of Object.entries(FILES)) {
    await mkdir(dirname(join(store, path)), { recursive: true, mode: 0o700 });
    await writeFile(join(store, path), text, { mode: 0o600 });
  }
  await mkdir(join(store, "empty-dir"));
  if (epoch)
    await writeFile(
      join(store, STORE_FORMAT_FILE),
      JSON.stringify({ format: 1, epoch, writtenBy: "0.6.9", updatedAt: "2026-01-02T03:04:00.000Z" }),
    );
  await expect(carryStoreForward(store, { ...windows, bootId: () => 41 })).rejects.toMatchObject({
    reason: "UNDURABLE",
  });
  const outcome = await carryStoreForward(store, { ...windows, bootId: () => 42 });
  if (outcome.status !== "carried") throw new Error("not carried");
  return { root, store, archive: outcome.backup };
}
const options = { appVersion: "0.11.0", privacy: posixPrivateCopy };
const manifest = (over: Record<string, unknown> = {}) =>
  JSON.stringify({
    format: 1,
    rule: 2,
    tool: "orca-store-format", // rename-keep: persisted name kept on purpose
    from: "unmarked",
    to: "operator-journals-v4",
    createdAt: "2026-01-02T03:04:00.000Z",
    files: 1,
    signature: "0".repeat(64),
    ...over,
  });
/** An archive holding these files under exactly these names, listed after `folders`. */
async function archiveOf(files: { path: string; text: string }[], folders: string[] = []): Promise<string> {
  const path = join(await temporary(), "store-backup-1.zip");
  await writeFile(path, "");
  await writeArchiveSlot(
    path,
    dirname(path),
    folders.map((folder) => ({ path: folder, type: "dir" as const })),
    files,
  );
  return path;
}

describe("restoring a Windows store-format backup (#1797)", () => {
  it("restores the store as it was before the carryover, leaving the backup and its store alone", async () => {
    const { root, store, archive } = await carried();
    // Written after the backup: not in it.
    await writeFile(join(store, "runs", "run_new.jsonl"), "later\n");
    const before = await contents(store);
    const bytes = await readFile(archive);
    const target = join(root, "restored");

    expect(await restoreFormatBackup(archive, target, options)).toEqual({
      storeDir: target,
      from: "unmarked",
      createdAt: expect.any(String),
      files: Object.keys(FILES).length,
    });

    const restored = await contents(target);
    for (const [path, text] of Object.entries(FILES)) expect(restored[path]).toBe(`file:${text}`);
    expect(Object.keys(restored).sort()).toEqual(
      [...Object.keys(FILES), "empty-dir", "private-execution", "runs", "work", "work/item"].sort(),
    );
    // No marker, as the release that wrote it left it, and not the backup's own manifest.
    expect((await readdir(target)).filter((name) => name.includes("format"))).toEqual([]);
    const was = (await lstat(join(store, "runs", "run_old.jsonl"))).mtimeMs;
    expect(Math.abs((await lstat(join(target, "runs", "run_old.jsonl"))).mtimeMs - was)).toBeLessThanOrEqual(2000);
    expect(await contents(store)).toEqual(before);
    expect(await readFile(archive)).toEqual(bytes);
    expect((await readdir(root)).sort()).toEqual([".orrery", "restored"]);
    // This Orrery sees the older store it is, and can carry it forward again.
    await expect(enterStoreFormat(target, { appVersion: "0.11.0", mode: "read" })).rejects.toMatchObject({
      reason: "CARRYOVER_REQUIRED",
    });
  });

  it("marks a store whose format was recorded with that format", async () => {
    const older = STORE_FORMAT_HISTORY.at(-2)!.epoch;
    const { root, archive } = await carried(older);
    const target = join(root, "restored");
    expect(await restoreFormatBackup(archive, target, options)).toMatchObject({ from: older });
    expect(await readStoreFormat(target)).toMatchObject({ epoch: older, writtenBy: "0.11.0" });
    expect((await readStoreFormat(target))?.backup).toBeUndefined();
  });

  it.skipIf(process.platform === "win32")("creates every entry private to this user", async () => {
    const { root, archive } = await carried();
    const target = join(root, "restored");
    await restoreFormatBackup(archive, target, options);
    expect((await lstat(target)).mode & 0o777).toBe(0o700);
    for (const [path, entry] of await snapshotStore(target))
      expect([path, entry.mode]).toEqual([path, entry.type === "dir" ? 0o700 : 0o600]);
  });

  it("puts nothing at the destination until every entry is verified private", async () => {
    const { root, archive } = await carried();
    const target = join(root, "restored");
    const checked: string[] = [];
    const recording: PrivateCopyBackend = {
      ...posixPrivateCopy,
      privateEntry: async (path, kind) => {
        await expect(lstat(target)).rejects.toMatchObject({ code: "ENOENT" });
        checked.push(`${kind}:${path.slice(path.indexOf(".restoring-") + ".restoring-".length + 36)}`);
        return true;
      },
    };
    await restoreFormatBackup(archive, target, { ...options, privacy: recording });
    for (const path of Object.keys(FILES)) expect(checked).toContain(`file:/${path}`);
    expect(checked).toContain("dir:/private-execution");

    // One entry that is not private, or cannot be checked, refuses the whole restore.
    for (const [index, verdict] of [
      () => Promise.resolve(false),
      () => Promise.reject(new Error("no ACL")),
    ].entries()) {
      const refused = join(root, `refused-${index}`);
      await expect(
        restoreFormatBackup(archive, refused, {
          ...options,
          privacy: {
            ...posixPrivateCopy,
            privateEntry: (path) => (basename(path) === "payload" ? verdict() : Promise.resolve(true)),
          },
        }),
      ).rejects.toMatchObject({ reason: "BACKUPS_UNSAFE" });
    }
    await expect(
      restoreFormatBackup(archive, join(root, "refused"), {
        ...options,
        privacy: { ...posixPrivateCopy, mkdir: () => Promise.reject(new Error("unsafe parent")) },
      }),
    ).rejects.toMatchObject({ reason: "BACKUPS_UNSAFE" });
    expect((await readdir(root)).sort()).toEqual([".orrery", "restored"]);
  });

  it("refuses when the extracted files are not exactly the backup's", async () => {
    const { root, archive } = await carried();
    const tampering: ((staging: string) => Promise<void>)[] = [
      (staging) => writeFile(join(staging, "private-execution", "payload"), "0paque"),
      (staging) => writeFile(join(staging, "extra"), ""),
      (staging) => rm(join(staging, "empty-dir"), { recursive: true }),
      (staging) => rm(join(staging, "work", "item", "empty")),
      ...(process.platform === "win32"
        ? []
        : [
            async (staging: string) => {
              await rm(join(staging, ".workspace-identified"));
              await symlink(join(root, ".orrery", ".workspace-identified"), join(staging, ".workspace-identified"));
            },
          ]),
    ];
    for (const afterExtract of tampering)
      await expect(
        restoreFormatBackup(archive, join(root, "restored"), { ...options, afterExtract }),
      ).rejects.toMatchObject({ reason: "UNREADABLE" });
    expect(await readdir(root)).toEqual([".orrery"]);
  });

  it("refuses a damaged, short or foreign archive before creating anything", async () => {
    const { root, archive } = await carried();
    const whole = await readFile(archive);
    const flipped = Buffer.from(whole);
    flipped[whole.indexOf("opaque")]! ^= 1;
    const bad = join(root, "bad.zip");
    for (const bytes of [flipped, whole.subarray(0, whole.length - 30), Buffer.from('{"tool":"orca-backup-slot"}')]) {
      // rename-keep: persisted name kept on purpose
      await writeFile(bad, bytes);
      await expect(restoreFormatBackup(bad, join(root, "restored"), options)).rejects.toMatchObject({
        reason: "UNREADABLE",
      });
    }
    await expect(restoreFormatBackup(join(root, "none.zip"), join(root, "restored"), options)).rejects.toMatchObject({
      reason: "UNREADABLE",
    });
    const file = { path: "a", text: "x" };
    for (const files of [
      [file],
      [file, { path: STORE_FORMAT_BACKUP_MANIFEST, text: "{}" }],
      [file, { path: STORE_FORMAT_BACKUP_MANIFEST, text: manifest({ files: 2 }) }],
    ])
      await expect(restoreFormatBackup(await archiveOf(files), join(root, "restored"), options)).rejects.toMatchObject({
        reason: "UNREADABLE",
      });
    await expect(
      restoreFormatBackup(
        await archiveOf([file, { path: STORE_FORMAT_BACKUP_MANIFEST, text: manifest({ from: "future-v9" }) }]),
        join(root, "restored"),
        options,
      ),
    ).rejects.toMatchObject({ reason: "NEWER" });
    expect((await readdir(root)).sort()).toEqual([".orrery", "bad.zip"]);
  });

  it("refuses names that would leave the new folder, or that are listed twice", async () => {
    const root = await temporary();
    const end = { path: STORE_FORMAT_BACKUP_MANIFEST, text: manifest() };
    const cases: [string, string[]][] = [
      ["../escaped", [".."]],
      ["a/../../escaped", ["a", "a/..", "a/../.."]],
      ["a/.. /escaped", ["a", "a/.. "]],
      ["/escaped", [""]],
      ["C:escaped", []],
      ["a:stream", []],
      ["..\\escaped", []],
      ["./a", ["."]],
      ["a/b", []],
    ];
    for (const [path, folders] of cases)
      await expect(
        restoreFormatBackup(await archiveOf([{ path, text: "x" }, end], folders), join(root, "restored"), options),
        path,
      ).rejects.toMatchObject({ reason: "UNREADABLE" });
    const twice = { path: "a", text: "x" };
    await expect(
      restoreFormatBackup(await archiveOf([twice, twice, end]), join(root, "restored"), options),
    ).rejects.toMatchObject({ reason: "UNREADABLE", message: expect.stringContaining("listed twice") });
    expect(await readdir(root)).toEqual([]);
  });

  it("restores only into a new folder outside any store", async () => {
    const { root, store, archive } = await carried();
    await mkdir(join(root, "taken"));
    for (const [target, message] of [
      [join(root, "taken"), "already exists"],
      [store, "already exists"],
      [join(root, "no", "parent"), "does not exist"],
      [join(store, "restored"), "inside the store"],
      [join(store, STORE_FORMAT_BACKUP_DIR, "restored"), "inside the store"],
    ] as const)
      await expect(restoreFormatBackup(archive, target, options)).rejects.toMatchObject({
        code: "CONFIG_INVALID",
        message: expect.stringContaining(message),
      });
    expect(await readdir(join(root, "taken"))).toEqual([]);
    expect((await readdir(root)).sort()).toEqual([".orrery", "taken"]);
  });

  it("refuses a folder inside another store, also one no release has marked", async () => {
    const { root, archive } = await carried();
    // The backup copied away from its own store, as onto another disk.
    const copy = join(root, "copied.zip");
    await cp(archive, copy);
    const other = join(root, "other");
    const refusedIn = async (parent: string) => {
      const before = await contents(other);
      await expect(restoreFormatBackup(copy, join(parent, "restored"), options), parent).rejects.toMatchObject({
        code: "CONFIG_INVALID",
        message: expect.stringContaining(`inside the store ${other}`),
      });
      expect(await contents(other)).toEqual(before);
      await rm(other, { recursive: true });
    };

    // The store 0.6.0 wrote: no marker, no backups, no workspace identity.
    await cp(join(import.meta.dirname, "../../app/test/fixtures/store-v0.6.0/store"), other, { recursive: true });
    await expect(lstat(join(other, ".workspace-identified"))).rejects.toMatchObject({ code: "ENOENT" });
    await refusedIn(join(other, "work"));

    // Each thing an early store may hold on its own.
    for (const files of [
      [".workspace-identified"],
      ["workspace-identity/id"],
      ["private-execution/.execution-key"],
      ["work-items.json"],
      ["requests.json", "plans.json"],
      ["runs/run_old.jsonl"],
      ["plans/plan_old.jsonl"],
      ["leases/run_old.json"],
      ["claims/wi_old.json"],
      ["artifacts/index.jsonl", "artifacts/blobs/0"],
    ]) {
      for (const file of files) {
        await mkdir(dirname(join(other, file)), { recursive: true });
        await writeFile(join(other, file), "");
      }
      await refusedIn(other);
    }

    // A project with folders of the same names is not one: a restore goes beside its store.
    for (const file of ["runs/1.log", "plans/q3.md", "artifacts/app.zip", "plans.json"]) {
      await mkdir(dirname(join(other, file)), { recursive: true });
      await writeFile(join(other, file), "");
    }
    await restoreFormatBackup(copy, join(other, "restored"), options);
    expect(await readFile(join(other, "restored", "private-execution", "payload"), "utf8")).toBe("opaque");
  });

  it("is what a refused store's message points to, and works from that store's backup", async () => {
    const { root, store, archive } = await carried();
    // The marker lost and the store changed since: refused as INTERRUPTED.
    await rm(join(store, STORE_FORMAT_FILE));
    await writeFile(join(store, "runs", "run_new.jsonl"), "later\n");
    await expect(carryStoreForward(store, { ...windows, bootId: () => 43 })).rejects.toMatchObject({
      reason: "INTERRUPTED",
      message: expect.stringContaining(`orrery store restore "${archive}" <new folder>`),
    });
    await restoreFormatBackup(archive, join(root, "restored"), options);
    expect(await readFile(join(root, "restored", "private-execution", "payload"), "utf8")).toBe("opaque");
  });
});
