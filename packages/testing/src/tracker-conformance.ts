/**
 * What every tracker adapter has to do (#348, contract version 1), as cases a test file runs against
 * its own provider:
 *
 *   describe("my tracker", () => {
 *     for (const c of trackerConformance(openHarness)) it.skipIf(!c.applies(capabilities))(c.name, () => c.run());
 *   });
 *
 * A `TrackerHarness` is one fresh provider with the adapter under test, and the means to act on it
 * as people do. The cases use `node:assert`, so this module needs no test runner. A case that needs
 * something the adapter says it cannot do does not apply; what it says it can do is always tested.
 */
import assert from "node:assert/strict";
import {
  TRACKER_FIELDS,
  TrackerCapabilitiesSchema,
  TrackerCheckpointSchema,
  TrackerError,
  TrackerItemSchema,
  planTrackerImport,
  unsettledMappings,
  runTrackerWrite,
  trackerCreateEffectId,
  trackerItemKey,
  trackerUpdateEffectId,
  type TrackerAdapter,
  type TrackerCapabilities,
  type TrackerCheckpoint,
  type TrackerItem,
  type TrackerOwnership,
  type TrackerTarget,
  type TrackerWriteIntent,
} from "@orrery/core";

export interface TrackerHarness {
  adapter: TrackerAdapter;
  /** An adapter for another namespace of the same provider. */
  other: TrackerAdapter;
  /** Create an item as a person. In `other` when asked. */
  add(item: { title: string; body?: string; labels?: string[] }, where?: "other"): Promise<TrackerTarget>;
  /** Edit an item as a person. */
  edit(target: TrackerTarget, change: { title?: string; body?: string; open?: boolean }): Promise<void>;
  /** Make `target` wait for `blocker`. */
  block(target: TrackerTarget, blocker: TrackerTarget): Promise<void>;
  remove(target: TrackerTarget): Promise<void>;
  /** Move the item to `other`. */
  move(target: TrackerTarget): Promise<void>;
  /** Take away the account's access to `adapter`'s source. */
  revokeAccess(): Promise<void>;
  /** Refuse the next read for being asked too often, until `retryAt` (milliseconds). */
  throttle(): Promise<{ retryAt: number }>;
  /** Let time pass, so that the next change is later than the last. */
  tick(): void;
  /** Lose the answer to the next write, after it took effect. Needed when the adapter can write. */
  loseNextAnswer?(): void;
  close(): Promise<void>;
}

export interface TrackerConformanceCase {
  name: string;
  applies(capabilities: TrackerCapabilities): boolean;
  run(): Promise<void>;
}

/** More items than any page the harness's adapter reads: harnesses use a page of 2 or 3. */
const MANY = 7;
/** Far more than any case needs, even where an adapter reads pages again to be sure of them. */
const MAX_PAGES = 1_000;
const always = () => true;
const NOW = "2026-01-01T00:00:00.000Z";
const TITLE_IS_ORRERYS: TrackerOwnership = {
  ...(Object.fromEntries(TRACKER_FIELDS.map((field) => [field, "human"])) as TrackerOwnership),
  title: "orrery",
};

/** Read until caught up. Bounded, so an adapter that never finishes fails instead of hanging. */
async function readAll(adapter: TrackerAdapter, from: TrackerCheckpoint) {
  const items: TrackerItem[] = [];
  let checkpoint = from;
  for (let pages = 0; pages < MAX_PAGES; pages++) {
    const page = await adapter.changes(checkpoint);
    items.push(...page.items);
    // A checkpoint has to survive being stored.
    checkpoint = TrackerCheckpointSchema.parse(JSON.parse(JSON.stringify(page.checkpoint)));
    if (page.caughtUp) return { items, checkpoint };
  }
  throw new assert.AssertionError({ message: "the adapter did not catch up" });
}

const keys = (items: readonly { ref: TrackerItem["ref"] }[]) =>
  [...new Set(items.map((item) => trackerItemKey(item.ref)))].sort();
const observed = (items: readonly TrackerItem[]) => items.map((item) => ({ kind: "item" as const, item }));

async function present(adapter: TrackerAdapter, target: TrackerTarget): Promise<TrackerItem> {
  const found = await adapter.lookup(target);
  assert.equal(found.state, "present");
  return (found as { item: TrackerItem }).item;
}

async function fails(promise: Promise<unknown>, kind: TrackerError["kind"]): Promise<TrackerError> {
  const error = await promise.then(
    () => undefined,
    (e: unknown) => e,
  );
  assert.ok(error instanceof TrackerError, `expected a TrackerError, got ${String(error)}`);
  assert.equal(error.kind, kind);
  return error;
}

export function trackerConformance(open: () => Promise<TrackerHarness>): TrackerConformanceCase[] {
  const it = (
    name: string,
    applies: TrackerConformanceCase["applies"],
    body: (h: TrackerHarness) => Promise<void>,
  ) => ({
    name,
    applies,
    run: async () => {
      const harness = await open();
      try {
        await body(harness);
      } finally {
        await harness.close();
      }
    },
  });
  const canCreate = (c: TrackerCapabilities) => c.create && c.correlation;
  const canUpdate = (c: TrackerCapabilities) => c.update && c.fields.title.write;

  const createIntent = (h: TrackerHarness, title: string): TrackerWriteIntent => ({
    kind: "tracker-create",
    effectId: trackerCreateEffectId(h.adapter.source, "wi_1"),
    createdAt: NOW,
    source: h.adapter.source,
    fields: { title },
  });
  const updateIntent = (item: TrackerItem, title: string): TrackerWriteIntent => ({
    kind: "tracker-update",
    effectId: trackerUpdateEffectId(item.ref, item.revision, { title }),
    createdAt: NOW,
    ref: item.ref,
    displayId: item.displayId,
    expectedRevision: item.revision,
    fields: { title },
  });

  return [
    it("states every field's capability", always, async ({ adapter }) => {
      const capabilities = TrackerCapabilitiesSchema.parse(adapter.capabilities);
      assert.deepEqual(Object.keys(capabilities.fields).sort(), [...TRACKER_FIELDS].sort());
      assert.equal(typeof adapter.create === "function", capabilities.create);
      assert.equal(typeof adapter.update === "function", capabilities.update);
      assert.equal(typeof adapter.findByCorrelation === "function", capabilities.correlation);
    }),

    it("reads an item, by change and by lookup, as the same valid item", always, async (h) => {
      const target = await h.add({ title: "First", body: "Written by a person.\n", labels: ["planning"] });
      const { items } = await readAll(h.adapter, h.adapter.start());
      assert.deepEqual(keys(items), keys([target]));
      const item = TrackerItemSchema.parse(items.at(-1));
      assert.equal(item.title, "First");
      assert.equal(item.body, "Written by a person.\n");
      assert.deepEqual(item.labels, ["planning"]);
      assert.deepEqual(item.state, { status: "open" });
      assert.deepEqual(await present(h.adapter, target), item);
    }),

    it("notes every field it could not read", always, async (h) => {
      const item = await present(h.adapter, await h.add({ title: "First" }));
      for (const field of TRACKER_FIELDS) {
        if (h.adapter.capabilities.fields[field].read === "none") assert.ok(item.unread.includes(field), field);
        if (item.unread.includes(field))
          assert.ok(
            item.notes.some((note) => note.field === field),
            `${field} is unread without a note`,
          );
      }
    }),

    it("reads every item over many pages, whether or not they changed at the same moment", always, async (h) => {
      const targets = [];
      for (let n = 0; n < MANY; n++) targets.push(await h.add({ title: `Together ${n}` }));
      for (let n = 0; n < MANY; n++) {
        h.tick();
        targets.push(await h.add({ title: `Apart ${n}` }));
      }
      const { items } = await readAll(h.adapter, h.adapter.start());
      assert.deepEqual(keys(items), keys(targets));
    }),

    it("continues from any stored checkpoint without skipping an item", always, async (h) => {
      const targets = [];
      for (let n = 0; n < MANY; n++) {
        if (n % 3 === 0) h.tick();
        targets.push(await h.add({ title: `Item ${n}` }));
      }
      let checkpoint = h.adapter.start();
      const read: TrackerItem[] = [];
      for (let stop = 0; ; stop++) {
        assert.ok(stop < 100);
        const page = await h.adapter.changes(checkpoint);
        // Interrupted before it was dealt with: the same page is asked for again.
        const again = await h.adapter.changes(checkpoint);
        assert.deepEqual(keys(again.items), keys(page.items));
        read.push(...again.items);
        checkpoint = again.checkpoint;
        if (again.caughtUp) break;
      }
      assert.deepEqual(keys(read), keys(targets));
    }),

    it("does not skip an item when another changes during the read", always, async (h) => {
      const targets: TrackerTarget[] = [];
      for (let n = 0; n < MANY; n++) {
        h.tick();
        targets.push(await h.add({ title: `Item ${n}` }));
      }
      const first = await h.adapter.changes(h.adapter.start());
      h.tick();
      // It leaves its place on the first page for the end of the list, and the rest move up.
      await h.edit(targets[0]!, { title: "Edited meanwhile" });
      const rest = await readAll(h.adapter, first.checkpoint);
      assert.deepEqual(keys([...first.items, ...rest.items]), keys(targets));
      assert.equal(rest.items.findLast((i) => i.ref.nativeId === targets[0]!.ref.nativeId)?.title, "Edited meanwhile");
    }),

    it("does not skip one of many items changed at one moment when others leave it", always, async (h) => {
      // Whatever leaves, and after whichever page: the rest move up into pages already read.
      for (const leaves of ["edit", "remove"] as const)
        for (let after = 1; after < MANY; after++) {
          const added: TrackerTarget[] = [];
          h.tick();
          const { checkpoint: start } = await readAll(h.adapter, h.adapter.start());
          for (let n = 0; n < MANY; n++) added.push(await h.add({ title: `Together ${n}` }));
          h.tick();
          added.push(await h.add({ title: "Later" }));
          const read: TrackerItem[] = [];
          let checkpoint = start;
          for (let pages = 1; ; pages++) {
            assert.ok(pages < MAX_PAGES);
            const page = await h.adapter.changes(checkpoint);
            read.push(...page.items);
            checkpoint = page.checkpoint;
            if (page.caughtUp) break;
            if (pages !== after) continue;
            h.tick();
            for (const target of added.slice(0, 2))
              if (leaves === "edit") await h.edit(target, { title: "Edited meanwhile" });
              else await h.remove(target);
          }
          const missed = keys(leaves === "edit" ? added : added.slice(2)).filter((key) => !keys(read).includes(key));
          assert.deepEqual(missed, [], `${leaves} after page ${after}`);
        }
    }),

    it("settles two states that share an update time by a lookup", always, async (h) => {
      const target = await h.add({ title: "First" });
      const before = await present(h.adapter, target);
      await h.edit(target, { title: "Second" });
      const after = await present(h.adapter, target);
      assert.equal(after.updatedAt, before.updatedAt, "no time passed between them");
      for (const items of [
        [before, after],
        [after, before],
        [before, after, before],
      ]) {
        const { mappings } = planTrackerImport([], observed(items));
        assert.deepEqual(unsettledMappings(mappings).length, 1);
        const lookup = { kind: "lookup" as const, ref: target.ref, lookup: await h.adapter.lookup(target) };
        const settled = planTrackerImport(mappings, [lookup]).mappings;
        assert.deepEqual(unsettledMappings(settled), []);
        assert.equal(settled[0]!.item.title, "Second");
      }
    }),

    it("reads only what changed after a checkpoint, and keeps the identity through an edit", always, async (h) => {
      const targets: TrackerTarget[] = [];
      for (let n = 0; n < MANY; n++) {
        h.tick();
        targets.push(await h.add({ title: `Item ${n}` }));
      }
      const { items, checkpoint } = await readAll(h.adapter, h.adapter.start());
      const first = planTrackerImport([], observed(items));
      h.tick();
      await h.edit(targets[1]!, { title: "Renamed" });
      const later = await readAll(h.adapter, checkpoint);
      assert.ok(later.items.length < MANY, "an incremental read is not a full scan");
      const second = planTrackerImport(first.mappings, observed(later.items));
      assert.equal(second.mappings.length, MANY);
      assert.deepEqual(
        second.changes.map((change) => [change.action, change.key, change.fields]),
        [["update", trackerItemKey(targets[1]!.ref), ["title"]]],
      );
      assert.equal(second.changes[0]!.proposal.slug, first.mappings[1]!.slug);
    }),

    it("gives a changed item a new revision, and an unchanged one the same", always, async (h) => {
      const target = await h.add({ title: "First" });
      const before = await present(h.adapter, target);
      assert.equal((await present(h.adapter, target)).revision, before.revision);
      // No tick: a tracker that keeps whole seconds still has to tell the two apart.
      await h.edit(target, { body: "More" });
      assert.notEqual((await present(h.adapter, target)).revision, before.revision);
    }),

    it("keeps two namespaces of one provider apart", always, async (h) => {
      const here = await h.add({ title: "Same title" });
      const there = await h.add({ title: "Same title" }, "other");
      assert.notEqual(trackerItemKey(here.ref), trackerItemKey(there.ref));
      const items = [
        ...(await readAll(h.adapter, h.adapter.start())).items,
        ...(await readAll(h.other, h.other.start())).items,
      ];
      const { mappings } = planTrackerImport([], observed(items));
      assert.equal(mappings.length, 2);
      assert.equal(new Set(mappings.map((mapping) => mapping.slug)).size, 2);
      await fails(h.other.changes(h.adapter.start()), "invalid");
    }),

    it("reads a close and a reopen as changes of state", always, async (h) => {
      const target = await h.add({ title: "First" });
      h.tick();
      await h.edit(target, { open: false });
      assert.equal((await present(h.adapter, target)).state.status, "closed");
      const { items } = await readAll(h.adapter, h.adapter.start());
      assert.equal(items.at(-1)?.state.status, "closed", "a closed item is still read");
      h.tick();
      await h.edit(target, { open: true });
      assert.deepEqual((await present(h.adapter, target)).state, { status: "open" });
    }),

    it(
      "reads what an item waits for as the other item's identity",
      (c) => c.fields.dependencies.read !== "none",
      async (h) => {
        const blocker = await h.add({ title: "First" });
        const target = await h.add({ title: "Second" });
        await h.block(target, blocker);
        const item = await present(h.adapter, target);
        assert.deepEqual(item.dependencies, [{ kind: "item", ref: blocker.ref }]);
      },
    ),

    it("tells a deleted, a moved and a hidden item from one that is there", always, async (h) => {
      const deleted = await h.add({ title: "Deleted" });
      const moved = await h.add({ title: "Moved" });
      const kept = await h.add({ title: "Kept" });
      await h.remove(deleted);
      await h.move(moved);
      assert.ok(["gone", "not-visible"].includes((await h.adapter.lookup(deleted)).state));
      const lookup = await h.adapter.lookup(moved);
      assert.equal(lookup.state, "moved");
      assert.ok(URL.canParse((lookup as { url: string }).url));
      assert.equal((await h.adapter.lookup(kept)).state, "present");
      await h.revokeAccess();
      assert.equal((await h.adapter.lookup(kept)).state, "not-visible");
    }),

    it("passes on the provider's wait, and does not wait or retry itself", always, async (h) => {
      await h.add({ title: "First" });
      const { retryAt } = await h.throttle();
      const error = await fails(h.adapter.changes(h.adapter.start()), "retry-later");
      assert.equal(error.details.retryAt, retryAt);
    }),

    it("creates an item it can read back and find again", canCreate, async (h) => {
      const intent = createIntent(h, "Made by Orrery");
      const result = await runTrackerWrite(h.adapter, intent, { attempt: "new" });
      assert.ok(result.state === "recorded" && result.outcome.outcome === "success");
      const { items } = await readAll(h.adapter, h.adapter.start());
      assert.deepEqual(keys(items), [trackerItemKey(result.outcome.ref!)]);
      const found = await h.adapter.findByCorrelation!(intent.effectId);
      assert.deepEqual(keys(found.items), keys(items));
    }),

    it("creates one item when the first answer was lost", canCreate, async (h) => {
      const intent = createIntent(h, "Made by Orrery");
      h.loseNextAnswer!();
      const first = await runTrackerWrite(h.adapter, intent, { attempt: "new" });
      assert.ok(first.state === "recorded" && first.outcome.outcome === "uncertain");
      // The index of a real provider may lag, so it may take more than one look.
      for (let looks = 0; looks < 20; looks++) {
        const next = await runTrackerWrite(h.adapter, intent, { attempt: "open" });
        assert.ok(next.state === "recorded");
        if (next.outcome.outcome === "success") break;
        assert.equal(next.outcome.outcome, "uncertain");
      }
      assert.equal(keys((await readAll(h.adapter, h.adapter.start())).items).length, 1);
    }),

    it("changes only the field it was given, and leaves people's text alone", canUpdate, async (h) => {
      const item = await present(h.adapter, await h.add({ title: "First", body: "By a person", labels: ["theirs"] }));
      const result = await runTrackerWrite(h.adapter, updateIntent(item, "Renamed"), {
        attempt: "new",
        ownership: TITLE_IS_ORRERYS,
      });
      assert.ok(result.state === "recorded" && result.outcome.outcome === "success");
      const after = await present(h.adapter, item);
      assert.deepEqual([after.title, after.body, after.labels], ["Renamed", "By a person", ["theirs"]]);
    }),

    it("does not write over an edit made since the item was read", canUpdate, async (h) => {
      const target = await h.add({ title: "First" });
      const item = await present(h.adapter, target);
      await h.edit(target, { title: "By a person" });
      await fails(h.adapter.update!(target, { title: "By Orrery" }, item.revision), "conflict");
      const result = await runTrackerWrite(h.adapter, updateIntent(item, "By Orrery"), {
        attempt: "open",
        ownership: TITLE_IS_ORRERYS,
      });
      assert.ok(result.state === "recorded" && result.outcome.outcome === "held");
      assert.equal(result.outcome.reason, "conflict");
      assert.equal((await present(h.adapter, target)).title, "By a person");
    }),
  ];
}
