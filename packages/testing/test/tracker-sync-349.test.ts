/** `syncTracker` (#349) against the fake tracker: it can stop anywhere, repeats nothing and loses nothing. */
import { beforeEach, describe, expect, it } from "vitest";
import {
  syncTracker,
  trackerRecordId,
  TrackerSourceRecordSchema,
  type TrackerSourceRecord,
  type TrackerSyncOptions,
} from "@orrery/core";
import { FakeTracker } from "@orrery/testing/fake-tracker";

let tracker: FakeTracker;
let kept: TrackerSourceRecord;
let waits: number[];

const save = async (record: TrackerSourceRecord) =>
  (kept = TrackerSourceRecordSchema.parse(structuredClone({ ...record, revision: kept.revision + 1 })));
const sync = (options: Partial<TrackerSyncOptions> = {}) =>
  syncTracker(tracker, kept, {
    save,
    saveEveryMs: 0,
    now: () => 0,
    sleep: async (ms) => void waits.push(ms),
    ...options,
  });
const actions = (result: Awaited<ReturnType<typeof sync>>) =>
  result.changes.map((change) => `${change.action} ${change.proposal.title}`);

beforeEach(() => {
  tracker = new FakeTracker();
  waits = [];
  kept = {
    version: 1,
    id: trackerRecordId(tracker.source),
    creation: "00000000-0000-4000-8000-000000000001",
    revision: 1,
    source: tracker.source,
    name: "fake",
    secret: "token",
    state: "on",
    createdAt: "2026-01-01T00:00:00.000Z",
    mappings: [],
  };
});

describe("syncing a tracker", () => {
  it("reads everything first, then only what changed, and keeps each link", async () => {
    const items = ["a", "b", "c", "d", "e"].map((title) => tracker.add({ title }));
    const first = await sync();
    expect(first.full).toBe(true);
    expect(actions(first)).toEqual(["add a", "add b", "add c", "add d", "add e"]);
    const slugs = kept.mappings.map((m) => m.slug);

    expect(await sync()).toMatchObject({ full: false, changes: [] });
    tracker.edit(items[1]!.ref, { title: "b2" });
    expect(actions(await sync())).toEqual(["update b2"]);
    expect(kept.mappings.map((m) => m.slug)).toEqual(slugs);
  });

  it("reports an item once when what it waits for comes on a later page", async () => {
    const [first, , last] = ["a", "b", "c"].map((title) => tracker.add({ title }));
    tracker.edit(first!.ref, { dependencies: [last!.ref] });
    tracker.edit(last!.ref, { title: "c2" });
    const { changes } = await sync();
    expect(changes).toHaveLength(3);
    const a = changes.find((c) => c.proposal.title === "a")!;
    expect(a.proposal.dependsOn).toEqual([changes.find((c) => c.proposal.title === "c2")!.proposal.slug]);
    expect(a.proposal.notes).toEqual([]);
  });

  it("goes on after an interruption at any read, with the result of one that was not interrupted", async () => {
    const seed = kept;
    for (const title of ["a", "b", "c", "d", "e"]) tracker.add({ title });
    await sync();
    const whole = kept.mappings;
    for (let reads = 0; reads < 3; reads++) {
      kept = seed;
      let left = reads;
      const changes = tracker.changes.bind(tracker);
      tracker.changes = async (from) => {
        if (left-- === 0) throw new Error("the process stopped");
        return changes(from);
      };
      await expect(sync()).rejects.toThrow("the process stopped");
      tracker.changes = changes;
      expect(kept.mappings).toHaveLength(reads * 2);
      expect(kept.checkpoint).toBeUndefined();
      await sync();
      expect(kept.mappings).toEqual(whole);
      expect(kept.scan).toBeUndefined();
    }
  });

  it("saves what was read when a later read fails, even when no save was due", async () => {
    for (const title of ["a", "b", "c"]) tracker.add({ title });
    const changes = tracker.changes.bind(tracker);
    let calls = 0;
    tracker.changes = async (from) => {
      if (calls++ === 1) throw new Error("lost");
      return changes(from);
    };
    await expect(sync({ saveEveryMs: 60_000 })).rejects.toThrow("lost");
    expect(kept.mappings).toHaveLength(2);
  });

  it("finds what left the list only with a full read, and keeps its link", async () => {
    const [gone, hidden, moved, stays] = ["gone", "hidden", "moved", "stays"].map((title) => tracker.add({ title }));
    await sync();
    tracker.remove(gone!.ref);
    tracker.hide(hidden!.ref);
    tracker.move(moved!.ref, "https://tracker.test/elsewhere/1");
    expect((await sync()).changes).toEqual([]);

    expect(actions(await sync({ full: true }))).toEqual(["gone gone", "not-visible hidden", "moved moved"]);
    expect(kept.mappings).toHaveLength(4);
    expect(kept.mappings.find((m) => m.item.ref.nativeId === stays!.ref.nativeId)?.presence).toBe("present");

    tracker.show(hidden!.ref);
    expect(actions(await sync({ full: true }))).toEqual(["returned hidden"]);
  });

  it("finishes a full read that stopped among its lookups before reading anything else", async () => {
    const items = ["a", "b", "c"].map((title) => tracker.add({ title }));
    await sync();
    for (const item of items) tracker.remove(item.ref);
    const lookup = tracker.lookup.bind(tracker);
    const asked: string[] = [];
    tracker.lookup = async (target) => {
      if (asked.length === 1) {
        asked.push("stopped");
        throw new Error("the process stopped");
      }
      asked.push(target.displayId);
      return lookup(target);
    };
    await expect(sync({ full: true })).rejects.toThrow("the process stopped");
    expect(await sync()).toMatchObject({ full: true });
    expect(asked).toEqual(["FAKE-1", "stopped", "FAKE-2", "FAKE-3"]);
    expect(kept.mappings.map((m) => m.presence)).toEqual(["gone", "gone", "gone"]);
  });

  it("looks up a link whose newest state the reads cannot tell, also after an interruption", async () => {
    const item = tracker.add({ title: "a" });
    await sync();
    // No time passes, so the two states share an update time.
    tracker.edit(item.ref, { title: "a2" });
    const lookup = tracker.lookup.bind(tracker);
    tracker.lookup = async () => Promise.reject(new Error("the process stopped"));
    await expect(sync()).rejects.toThrow("the process stopped");
    expect(kept.mappings).toMatchObject([{ unsettled: true, item: { title: "a" } }]);
    tracker.lookup = lookup;
    expect(actions(await sync())).toEqual(["update a2"]);
    expect(kept.mappings[0]).not.toHaveProperty("unsettled");
  });

  it("makes a full read by itself once a week, where an incremental one cannot promise to be complete", async () => {
    const day = 24 * 60 * 60 * 1_000;
    const item = tracker.add({ title: "a" });
    await sync();
    tracker.remove(item.ref);
    expect(await sync({ now: () => 8 * day })).toMatchObject({ full: false });
    tracker.capabilities.incremental = "best-effort";
    expect(await sync({ now: () => 6 * day })).toMatchObject({ full: false });
    expect(await sync({ now: () => 8 * day })).toMatchObject({ full: true, changes: [{ action: "gone" }] });
    expect(await sync({ now: () => 9 * day })).toMatchObject({ full: false });
  });

  it("waits as long as the tracker asks, a few times, and never longer than allowed", async () => {
    tracker.add({ title: "a" });
    tracker.failNext("read", "retry-later", { retryAt: 30_000 });
    tracker.failNext("read", "retry-later");
    await sync();
    expect(waits).toEqual([30_000, 4_000]);

    tracker.failNext("read", "retry-later", { retryAt: 3_600_000 });
    await expect(sync()).rejects.toMatchObject({ kind: "retry-later" });
    expect(waits).toHaveLength(2);

    for (let i = 0; i < 3; i++) tracker.failNext("read", "retry-later");
    await expect(sync()).rejects.toMatchObject({ kind: "retry-later" });
    expect(waits).toHaveLength(4);
  });

  it("changes no link when access to the whole source is lost", async () => {
    tracker.add({ title: "a" });
    await sync();
    const before = kept.mappings;
    tracker.failNext("read", "refused");
    await expect(sync({ full: true })).rejects.toMatchObject({ kind: "refused" });
    expect(kept.mappings).toEqual(before);
  });

  it("stops when the record was changed meanwhile", async () => {
    tracker.add({ title: "a" });
    const changed = async () => Promise.reject(new Error("changed"));
    await expect(sync({ save: changed })).rejects.toThrow("changed");
  });
});
