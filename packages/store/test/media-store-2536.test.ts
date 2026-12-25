/**
 * The bytes of pictures and audio agents returned (#2536): kept once by hash, whole or not at all,
 * and removed only when no run's log names them any more.
 */
import { appendFile, mkdir, mkdtemp, readdir, readFile, rm, stat, symlink, utimes, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { newId, sha256, type OrreryEventInput } from "@orrery/core";
import {
  collectUnnamedMedia,
  FileMediaStore,
  fileStores,
  InMemoryMediaStore,
  MEDIA_GRACE_MS,
  sqliteStores,
  type MediaStore,
  type Stores,
} from "@orrery/store";

const PICTURE = Uint8Array.from([0x89, 0x50, 0x4e, 0x47, 0x00, 0xff, 0xfe, 0x0a]);
const OTHER = Uint8Array.from([0xff, 0xd8, 0xff, 0x00]);
const HASH = sha256(PICTURE);
const posixOnly = it.skipIf(process.platform === "win32");

const dirs: string[] = [];
const open: Stores[] = [];
afterEach(async () => {
  for (const stores of open.splice(0)) stores.close?.();
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});
async function storeDir(): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), "orrery-media-"));
  dirs.push(dir);
  return dir;
}
const bytesOf = async (media: MediaStore, hash: string) => {
  const bytes = await media.read(hash);
  return bytes && Uint8Array.from(bytes);
};
const update = (runId: string, bytes: Uint8Array): OrreryEventInput => ({
  type: "agent.update",
  runId,
  payload: {
    stepRunId: "s1",
    sessionId: "a1",
    update: {
      kind: "tool_call_update",
      media: [{ id: newId("med"), mediaType: "image/png", size: bytes.length, contentHash: sha256(bytes) }],
    },
  },
});

describe.each([
  ["on disk", async () => new FileMediaStore(await storeDir())],
  ["in memory", async () => new InMemoryMediaStore()],
] as const)("a media store %s", (_name, make) => {
  it("gives back what was put, byte for byte, and keeps the same bytes once", async () => {
    const media = await make();
    expect(await media.list()).toEqual([]);
    expect(await Promise.all([media.put(PICTURE), media.put(PICTURE), media.put(OTHER)])).toEqual([
      HASH,
      HASH,
      sha256(OTHER),
    ]);
    expect(await media.list()).toEqual([HASH, sha256(OTHER)].sort());
    expect(await bytesOf(media, HASH)).toEqual(PICTURE);
  });

  it("answers nothing for a hash it does not have, or that is not one", async () => {
    const media = await make();
    await media.put(PICTURE);
    for (const hash of [sha256(OTHER), "", "../runs/run_a.jsonl", HASH.toUpperCase()]) {
      expect(await media.read(hash)).toBeUndefined();
      expect(await media.remove(hash, Number.MAX_SAFE_INTEGER)).toBe(false);
    }
  });

  it("removes only what was put before the given time", async () => {
    const media = await make();
    await media.put(PICTURE);
    expect(await media.remove(HASH, Date.now() - 60_000)).toBe(false);
    expect(await media.remove(HASH, Date.now() + 60_000)).toBe(true);
    expect(await media.read(HASH)).toBeUndefined();
  });
});

describe("the media folder", () => {
  posixOnly("is private to its owner", async () => {
    const dir = await storeDir();
    await new FileMediaStore(dir).put(PICTURE);
    expect((await stat(join(dir, "media"))).mode & 0o777).toBe(0o700);
    expect((await stat(join(dir, "media", HASH))).mode & 0o777).toBe(0o600);
  });

  it("leaves another writer's staging file alone, and none of its own", async () => {
    const dir = await storeDir();
    await mkdir(join(dir, "media"));
    const inert = join(dir, "media", `.${HASH}.0b7c0d8e-0000-4000-8000-000000000000.tmp`);
    await writeFile(inert, "half a pic");
    const media = new FileMediaStore(dir);
    await media.put(PICTURE);
    expect(await bytesOf(media, HASH)).toEqual(PICTURE);
    expect(await readFile(inert, "utf8")).toBe("half a pic");
    expect((await readdir(join(dir, "media"))).sort()).toEqual([
      `.${HASH}.0b7c0d8e-0000-4000-8000-000000000000.tmp`,
      HASH,
    ]);
    expect(await media.list()).toEqual([HASH]);
  });

  it("never answers damaged bytes, and mends them when they are put again", async () => {
    const dir = await storeDir();
    const media = new FileMediaStore(dir);
    await media.put(PICTURE);
    await writeFile(join(dir, "media", HASH), "not the picture");
    expect(await media.read(HASH)).toBeUndefined();
    await media.put(PICTURE);
    expect(await bytesOf(media, HASH)).toEqual(PICTURE);
  });

  posixOnly("does not write through a link put in a hash's place", async () => {
    const dir = await storeDir();
    const target = join(dir, "someone-elses-file");
    await writeFile(target, "keep me");
    await mkdir(join(dir, "media"));
    await symlink(target, join(dir, "media", HASH));
    const media = new FileMediaStore(dir);
    expect(await media.read(HASH)).toBeUndefined();
    await media.put(PICTURE);
    expect(await readFile(target, "utf8")).toBe("keep me");
    expect(await bytesOf(media, HASH)).toEqual(PICTURE);
  });

  it("removes its own staging file when it cannot publish", async () => {
    const dir = await storeDir();
    // A folder where the bytes belong: the rename over it fails.
    await mkdir(join(dir, "media", HASH), { recursive: true });
    await writeFile(join(dir, "media", HASH, "x"), "x");
    await expect(new FileMediaStore(dir).put(PICTURE)).rejects.toThrow();
    expect(await readdir(join(dir, "media"))).toEqual([HASH]);
  });
});

describe.each([
  ["files", (dir: string) => fileStores(dir)],
  ["SQLite", (dir: string) => sqliteStores(dir)],
] as const)("collecting media no log names, with logs in %s", (backend, make) => {
  async function setUp() {
    const dir = await storeDir();
    const stores = make(dir);
    open.push(stores);
    const file = (bytes: Uint8Array) => join(dir, "media", sha256(bytes));
    /** Make kept bytes look `ms` old. */
    const age = async (bytes: Uint8Array, ms = 2 * MEDIA_GRACE_MS) => {
      const then = new Date(Date.now() - ms);
      await utimes(file(bytes), then, then);
    };
    return { dir, stores: { ...stores, media: stores.media! }, age };
  }

  it("keeps bytes that a log names, and removes old bytes that none does", async () => {
    const { stores, age } = await setUp();
    await stores.media.put(PICTURE);
    await stores.events.append(update("run_a", PICTURE));
    await stores.media.put(OTHER);
    await age(PICTURE);
    await age(OTHER);
    expect(await collectUnnamedMedia(stores)).toEqual([sha256(OTHER)]);
    expect(await stores.media.list()).toEqual([HASH]);
  });

  it("leaves bytes just stored, or stored again: the event naming them may be on its way", async () => {
    const { stores, age } = await setUp();
    await stores.media.put(PICTURE);
    expect(await collectUnnamedMedia(stores)).toEqual([]);
    await age(PICTURE);
    await stores.media.put(PICTURE);
    expect(await collectUnnamedMedia(stores)).toEqual([]);
    expect(await bytesOf(stores.media, HASH)).toEqual(PICTURE);
  });

  it.runIf(backend === "files")("keeps bytes two runs name until the last of them is removed", async () => {
    const { dir, stores, age } = await setUp();
    for (const runId of ["run_a", "run_b"]) {
      await stores.media.put(PICTURE);
      await stores.events.append(update(runId, PICTURE));
    }
    await age(PICTURE);
    await rm(join(dir, "runs", "run_a.jsonl"));
    expect(await collectUnnamedMedia(fileCopy(dir))).toEqual([]);
    await rm(join(dir, "runs", "run_b.jsonl"));
    expect(await collectUnnamedMedia(fileCopy(dir))).toEqual([HASH]);
  });

  it.runIf(backend === "files")("removes nothing when a log cannot be read whole", async () => {
    const { dir, stores, age } = await setUp();
    await stores.media.put(PICTURE);
    await stores.events.append(update("run_a", PICTURE));
    await stores.events.append(update("run_a", OTHER));
    await age(PICTURE);
    const log = join(dir, "runs", "run_a.jsonl");
    const [, second] = (await readFile(log, "utf8")).split("\n");
    await writeFile(log, "damaged\n");
    await appendFile(log, `${second}\n`);
    await expect(collectUnnamedMedia(fileCopy(dir))).rejects.toThrow(/run_a has a gap/);
    expect(await bytesOf(stores.media, HASH)).toEqual(PICTURE);
  });

  it("does not remove bytes that are put while it reads the logs", async () => {
    const { stores, age } = await setUp();
    await stores.media.put(PICTURE);
    await age(PICTURE);
    const listRuns = vi.fn(async () => {
      const runs = await stores.events.listRuns();
      await stores.media.put(PICTURE);
      return runs;
    });
    const events = { listRuns, read: (id: string) => stores.events.read(id) };
    expect(await collectUnnamedMedia({ events, media: stores.media })).toEqual([]);
    expect(listRuns).toHaveBeenCalledOnce();
  });
});

/** The store as another process would open it. */
function fileCopy(dir: string) {
  const stores = fileStores(dir);
  return { events: stores.events, media: stores.media! };
}

describe("a protected run's log", () => {
  it("keeps what names the media when a sensitive value happens to look like it", async () => {
    const stores = fileStores(await storeDir());
    const at = "run_secret";
    await stores.execution.putInputs({
      runId: at,
      workflowId: "w",
      workflowVersion: "1",
      vars: { pin: PICTURE.length, word: "image" },
      sensitiveNames: ["pin", "word"],
      secrets: [PICTURE.length, "image", "malformed", "a"],
    });
    const { type, payload } = update(at, PICTURE) as Extract<OrreryEventInput, { type: "agent.update" }>;
    const media = [{ ...payload.update.media![0]!, name: "image of a cat.png" }];
    const mediaOmitted = [{ reason: "malformed", detail: "Left out." }];
    await stores.events.append({
      type,
      runId: at,
      payload: { ...payload, update: { ...payload.update, media, mediaOmitted } },
    });
    const [event] = await stores.events.read(at);
    const logged = (event as { payload: typeof payload }).payload.update;
    expect(logged.media).toEqual([{ ...media[0], name: expect.not.stringContaining("image") as unknown }]);
    expect(logged.mediaOmitted![0]!.reason).toBe("malformed");
  });
});
