/** The tracker source files (#349): revisions, slugs across sources, damage, and the flag. */
import { mkdtemp, readdir, readFile, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { trackerItemKey, trackerRecordId, type TrackerMapping, type TrackerSourceRecord } from "@orrery/core";
import { FileTrackerSourceStore, TRACKER_SOURCES_DIR } from "@orrery/store";

const AT = "2026-01-01T00:00:00.000Z";
const ON = { env: { ORRERY_INCUBATING: "planning-trackers" } };
let dir: string;
let store: FileTrackerSourceStore;

function source(n: number, slugs: string[] = []): Omit<TrackerSourceRecord, "creation" | "revision"> {
  const source = { provider: "github", instance: "https://api.github.com", namespace: `repository:${n}` };
  const mappings = slugs.map((slug, i): TrackerMapping => {
    const ref = { source, nativeId: String(i + 1) };
    return {
      key: trackerItemKey(ref),
      slug,
      presence: "present",
      item: {
        ref,
        displayId: `#${i + 1}`,
        url: `https://github.com/acme/w/issues/${i + 1}`,
        title: slug,
        body: "",
        state: { status: "open" },
        labels: [],
        dependencies: [],
        hasChildren: false,
        assignees: [],
        releaseGroups: [],
        unread: [],
        notes: [],
        createdAt: AT,
        updatedAt: AT,
        revision: "1",
      },
    };
  });
  return {
    version: 1,
    id: trackerRecordId(source),
    source,
    name: `acme/w${n}`,
    secret: "gh-issues",
    state: "off",
    createdAt: AT,
    mappings,
  };
}

beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-trackers-"));
  store = new FileTrackerSourceStore(dir, { features: ON });
});
afterEach(() => rm(dir, { recursive: true, force: true }));

describe("tracker source store", () => {
  it("keeps a source across processes, in a file only its owner reads", async () => {
    expect(await store.list()).toEqual([]);
    expect(await readdir(dir)).toEqual([]);
    const made = await store.create(source(1, ["one"]));
    const saved = await store.save({ ...made, state: "on" });
    expect(saved).toEqual({ ...made, state: "on", revision: 2 });
    expect(await new FileTrackerSourceStore(dir, { features: ON }).list()).toEqual([saved]);
    if (process.platform !== "win32")
      expect((await stat(join(dir, TRACKER_SOURCES_DIR, `${made.id}.json`))).mode & 0o777).toBe(0o600);
    await expect(store.create(source(1))).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });

  it("refuses a save or a removal of a source that was changed or removed meanwhile", async () => {
    const read = await store.create(source(1));
    await store.save({ ...read, state: "on" });
    await expect(store.save(read)).rejects.toMatchObject({ code: "REVISION_STALE" });
    await expect(store.remove(read)).rejects.toMatchObject({ code: "REVISION_STALE" });
    const now = (await store.get(read.id))!;
    expect(now.state).toBe("on");
    await store.remove(now);
    await expect(store.save(now)).rejects.toMatchObject({ code: "REVISION_STALE" });
    expect(await store.list()).toEqual([]);
  });

  it("keeps a source that was added again from a save or a removal begun before it was removed", async () => {
    const old = await store.create(source(1, ["old"]));
    await store.remove(old);
    const again = await store.create(source(1, ["new"]));
    // The same id, revision and creation time: only the creation tells them apart.
    expect({ ...again, creation: old.creation, mappings: old.mappings }).toEqual(old);
    await expect(store.save({ ...old, state: "on" })).rejects.toMatchObject({ code: "REVISION_STALE" });
    await expect(store.remove(old)).rejects.toMatchObject({ code: "REVISION_STALE" });
    expect(await store.list()).toEqual([again]);
    // A creation is the store's to give, so an old record cannot bring its own back.
    await store.remove(again);
    expect((await store.create(old)).creation).not.toBe(old.creation);
  });

  it("never lets two sources use one slug", async () => {
    await store.create(source(1, ["one"]));
    const second = await store.create(source(2));
    await expect(store.save({ ...second, mappings: source(2, ["one"]).mappings })).rejects.toMatchObject({
      code: "REVISION_STALE",
    });
    await store.save({ ...second, mappings: source(2, ["two"]).mappings });
  });

  it("refuses a damaged file and leaves it as it is", async () => {
    const { id } = await store.create(source(1, ["one"]));
    const file = join(dir, TRACKER_SOURCES_DIR, `${id}.json`);
    const good = await readFile(file, "utf8");
    for (const text of [good.slice(0, 40), good.replace('"slug":"one"', '"slug":"-"'), "{}"]) {
      await writeFile(file, text);
      await expect(store.get(id)).rejects.toMatchObject({ code: "CONFIG_INVALID" });
      await expect(store.create(source(1))).rejects.toMatchObject({ code: "CONFIG_INVALID" });
      expect(await readFile(file, "utf8")).toBe(text);
    }
  });

  it("does nothing while the flag is off", async () => {
    const off = new FileTrackerSourceStore(dir, { features: { env: {} } });
    await expect(off.list()).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    await expect(off.create(source(1))).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
    expect(await readdir(dir)).toEqual([]);
  });
});
