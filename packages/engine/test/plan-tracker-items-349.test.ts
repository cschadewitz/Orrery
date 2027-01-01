/** Putting chosen tracker items in a plan (#349): once, whatever stopped or came first. */
import { beforeEach, describe, expect, it } from "vitest";
import {
  FakeClock,
  planTrackerImport,
  type Plan,
  type TrackerItem,
  type TrackerMapping,
  type WorkItem,
} from "@orrery/core";
import { addTrackerItems, PlanService } from "@orrery/engine";
import { memoryStores, type Stores } from "@orrery/store";
import { FakeTracker } from "@orrery/testing/fake-tracker";

const origin = { kind: "human" as const, actor: "test" };
const features = { env: { ORRERY_INCUBATING: "planning-trackers" } };
let tracker: FakeTracker;
let stores: Stores;
let service: PlanService;
let plan: Plan;
let mappings: TrackerMapping[];

beforeEach(async () => {
  tracker = new FakeTracker();
  const clock = new FakeClock();
  stores = memoryStores(clock);
  service = new PlanService({ stores, clock });
  plan = await service.ensurePlan({ key: "roadmap" });
});

/** Read the whole tracker. */
async function read() {
  let checkpoint = tracker.start();
  mappings ??= [];
  for (let caughtUp = false; !caughtUp;) {
    const page = await tracker.changes(checkpoint);
    mappings = planTrackerImport(
      mappings,
      page.items.map((item) => ({ kind: "item", item })),
    ).mappings;
    ({ checkpoint, caughtUp } = page);
  }
}
beforeEach(() => void (mappings = []));

/** A later sync finds that the item waits for nothing any more. */
async function unblock({ ref, displayId }: TrackerItem) {
  tracker.edit(ref, { dependencies: [] });
  const lookup = await tracker.lookup({ ref, displayId });
  mappings = planTrackerImport(mappings, [{ kind: "lookup", ref, lookup }]).mappings;
}

const pick = (titles: string[], into = plan) =>
  addTrackerItems(
    { plan: service, stores },
    {
      plan: into,
      mappings,
      picked: titles.map((title) => mappings.find((m) => m.item.title === title)!.key),
      origin,
      features,
    },
  );
const waits = async (item: WorkItem) =>
  (await service.snapshot(plan.id)).dependencies.filter((d) => d.from === item.id).map((d) => d.target);

describe("adding tracker items to a plan", () => {
  it("adds one once, with what it waited for when it was picked", async () => {
    const a = tracker.add({ title: "a" });
    const b = tracker.add({ title: "b" });
    const c = tracker.add({ title: "c", dependencies: [a.ref, b.ref] });
    await read();
    await pick(["a"]);
    const [first] = await pick(["c", "c"]);
    expect(first).toMatchObject({ added: true, waitsOutside: [mappings[1]!.slug] });
    const complete = await waits(first!.workItem);
    expect(complete.map((target) => target.kind).sort()).toEqual(["external", "work-item"]);
    expect(await stores.requests.get(first!.workItem.requestId)).toMatchObject({
      source: { kind: "issue", url: mappings[2]!.item.url },
    });

    await unblock(c);
    expect(mappings[2]!.item.dependencies).toEqual([]);
    expect(await pick(["c"])).toMatchObject([{ added: false, workItem: { id: first!.workItem.id } }]);
    expect(await waits(first!.workItem)).toEqual(complete);
    expect(await stores.workItems.list()).toHaveLength(2);
    expect(await stores.requests.list()).toHaveLength(2);
  });

  it("offers an item only once all it waits for is stored, wherever a pick stops", async () => {
    const [a, b] = ["a", "b"].map((title) => tracker.add({ title }));
    tracker.add({ title: "c", dependencies: [a!.ref, b!.ref] });
    await read();
    const titles = async (by: PlanService) => {
      const { ready } = await by.schedule(plan.id);
      const { items } = await by.snapshot(plan.id);
      return ready.map((r) => items.find((item) => item.id === r.workItemId)!.title).sort();
    };
    const written = [stores.requests, stores.workItems, stores.plan.plans, stores.plan.dependencies] as {
      put(doc: unknown): Promise<void>;
      putMany(docs: readonly unknown[]): Promise<void>;
    }[];
    const collections = written.map((store) => ({
      store,
      put: store.put.bind(store),
      putMany: store.putMany.bind(store),
    }));
    const restore = () => collections.forEach(({ store, put, putMany }) => Object.assign(store, { put, putMany }));

    let stops = 0;
    for (let at = 1, done = false; !done; at++) {
      let writes = 0;
      for (const { store, put, putMany } of collections) {
        const write = async (real: (value: never) => Promise<void>, value: unknown) => {
          // Whoever schedules between two writes: another process, reading the same store.
          expect(await titles(new PlanService({ stores }))).not.toContain("c");
          if (++writes === at) throw new Error("stopped");
          await real(value as never);
        };
        store.put = (doc) => write(put, doc);
        store.putMany = (docs) => write(putMany, docs);
      }
      done = await pick(["c", "a"]).then(
        () => true,
        (error: Error) => {
          expect(error.message).toBe("stopped");
          return false;
        },
      );
      restore();
      // Opened again before anyone retries.
      expect(await titles(new PlanService({ stores }))).not.toContain("c");
      if (!done) stops++;
    }
    expect(stops).toBeGreaterThanOrEqual(5);

    await pick(["b"]);
    expect(await titles(service)).toEqual(["a", "b"]);
    for (const item of (await service.snapshot(plan.id)).items)
      if (item.title !== "c") await service.updateWorkItem(item.id, { status: "done" }, origin);
    expect(await titles(service)).toEqual(["c"]);
  });

  it("binds an item to exactly the one it waits for when that is imported and picked later", async () => {
    const b = tracker.add({ title: "b" });
    tracker.add({ title: "other" });
    tracker.add({ title: "a", dependencies: [b.ref] });
    await read();
    const all = mappings;
    mappings = all.filter((mapping) => mapping.item.title !== "b");
    const [a] = await pick(["a"]);
    const [outside] = a!.waitsOutside;
    expect(outside).not.toBe(all[0]!.slug);
    const ready = async () => (await service.schedule(plan.id)).ready.map((r) => r.workItemId);

    mappings = all;
    const [other] = await pick(["other"]);
    await service.updateWorkItem(other!.workItem.id, { status: "done" }, origin);
    // Imported, but not picked: still outside, and still waited for.
    expect(await pick(["a"])).toMatchObject([{ added: false, waitsOutside: [outside] }]);
    expect(await ready()).toEqual([]);

    const [picked] = await pick(["b"]);
    expect(await waits(a!.workItem)).toEqual([{ kind: "work-item", workItemId: picked!.workItem.id }]);
    expect(await ready()).toEqual([picked!.workItem.id]);
    await service.updateWorkItem(picked!.workItem.id, { status: "done" }, origin);
    expect(await ready()).toEqual([a!.workItem.id]);
  });

  it("forgets what a pick that added nothing had stored", async () => {
    const a = tracker.add({ title: "a" });
    const c = tracker.add({ title: "c", dependencies: [a.ref] });
    await read();
    const put = stores.workItems.put.bind(stores.workItems);
    stores.workItems.put = async () => {
      throw new Error("stopped");
    };
    await expect(pick(["c"])).rejects.toThrow("stopped");
    stores.workItems.put = put;
    await unblock(c);
    const [added] = await pick(["c"]);
    expect(await waits(added!.workItem)).toEqual([]);
  });

  it("is not taken for free by a schedule that began to read before the item was there", async () => {
    const a = tracker.add({ title: "a" });
    tracker.add({ title: "c", dependencies: [a.ref] });
    await read();
    const list = stores.workItems.list.bind(stores.workItems);
    stores.workItems.list = async (predicate) => {
      stores.workItems.list = list;
      await pick(["c"]);
      return list(predicate);
    };
    const schedule = await service.schedule(plan.id);
    expect(schedule.ready).toEqual([]);
    expect(schedule.waiting).toHaveLength(1);
  });

  it("links parent and child whichever is picked first", async () => {
    const parent = tracker.add({ title: "parent" });
    for (const title of ["x", "y"]) tracker.add({ title, parent: parent.ref });
    await read();
    const [x] = await pick(["x"]);
    expect(x!.workItem.parentId).toBeUndefined();
    const [top] = await pick(["parent"]);
    const [y] = await pick(["y"]);
    expect(y!.workItem.parentId).toBe(top!.workItem.id);
    expect((await stores.workItems.get(x!.workItem.id))!.parentId).toBe(top!.workItem.id);
  });

  it("refuses the whole call for an item it cannot add", async () => {
    tracker.add({ title: "fine" });
    const lost = tracker.add({ title: "lost" });
    tracker.add({ title: "closed", state: { status: "closed" } });
    tracker.add({ title: "clash" });
    tracker.add({ title: "elsewhere" });
    await read();
    await pick(["elsewhere"], await service.ensurePlan({ key: "other" }));
    mappings = planTrackerImport(mappings, [
      { kind: "lookup", ref: lost.ref, lookup: { state: "not-visible" } },
    ]).mappings;
    const { slug } = mappings.find((m) => m.item.title === "clash")!;
    await service.registerWorkItems(plan.id, { requestId: "req_x", items: [{ slug, title: "Mine" }] }, origin);
    for (const [title, why] of [
      ["lost", /no longer/],
      ["closed", /closed/],
      ["clash", /other work/],
      ["elsewhere", /another plan/],
    ] as const)
      await expect(pick(["fine", title])).rejects.toMatchObject({ message: expect.stringMatching(why) });
    expect((await service.snapshot(plan.id)).items.map((item) => item.title)).toEqual(["Mine"]);
  });

  it("does nothing while the flag is off", async () => {
    await expect(
      addTrackerItems({ plan: service, stores }, { plan, mappings: [], picked: [], origin, features: { env: {} } }),
    ).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
  });
});
