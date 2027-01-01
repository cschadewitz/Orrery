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
/** The titles a schedule offers, by whoever makes one: another process, reading the same store. */
const ready = async () => {
  const by = new PlanService({ stores });
  const { items } = await by.snapshot(plan.id);
  return (await by.schedule(plan.id)).ready.map((r) => items.find((item) => item.id === r.workItemId)!.title).sort();
};

/** Do `work` again and again, stopped at its first write, then its second, until it is done. */
async function stopEverywhere(work: () => Promise<unknown>, check: () => Promise<void>) {
  const collections = (
    [stores.requests, stores.workItems, stores.plan.plans, stores.plan.dependencies] as {
      put(doc: unknown): Promise<void>;
      putMany(docs: readonly unknown[]): Promise<void>;
    }[]
  ).map((store) => ({ store, put: store.put.bind(store), putMany: store.putMany.bind(store) }));
  let stops = 0;
  for (let at = 1, done = false; !done; at++) {
    let writes = 0;
    const write = async (real: () => Promise<void>) => {
      await check();
      if (++writes === at) throw new Error("stopped");
      await real();
    };
    for (const { store, put, putMany } of collections) {
      store.put = (doc) => write(() => put(doc));
      store.putMany = (docs) => write(() => putMany(docs));
    }
    done = await work().then(
      () => true,
      (error: Error) => {
        expect(error.message).toBe("stopped");
        return false;
      },
    );
    for (const { store, put, putMany } of collections) Object.assign(store, { put, putMany });
    // Opened again before anyone retries.
    await check();
    if (!done) stops++;
  }
  expect(stops).toBeGreaterThanOrEqual(4);
}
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
    await stopEverywhere(
      () => pick(["c", "a"]),
      async () => expect(await ready()).not.toContain("c"),
    );
    await pick(["b"]);
    expect(await ready()).toEqual(["a", "b"]);
    for (const item of (await service.snapshot(plan.id)).items)
      if (item.title !== "c") await service.updateWorkItem(item.id, { status: "done" }, origin);
    expect(await ready()).toEqual(["c"]);
  });

  it("offers a parent only with its children linked, and links nothing to one that was not added", async () => {
    const parent = tracker.add({ title: "parent" });
    tracker.add({ title: "x", parent: parent.ref });
    await read();
    await pick(["x"]);
    const other = await service.ensurePlan({ key: "other" });
    let unadded = 0;
    await stopEverywhere(
      () => pick(["parent"]),
      async () => {
        const { items, plan: now } = await new PlanService({ stores }).snapshot(plan.id);
        const x = items.find((item) => item.title === "x")!;
        const added = items.find((item) => item.title === "parent");
        if (!added) {
          // Nothing of it is here, so it can still be picked into another plan.
          expect(x.parentId).toBeUndefined();
          expect(now.requestIds).toEqual([x.requestId]);
          unadded++;
        } else if (x.parentId !== added.id) expect(await ready()).not.toContain("parent");
      },
    );
    expect(unadded).toBeGreaterThan(1);
    const { items, plan: now } = await service.snapshot(plan.id);
    const added = items.find((item) => item.title === "parent")!;
    expect(items.find((item) => item.title === "x")!.parentId).toBe(added.id);
    expect(now.requestIds).toContain(added.requestId);
    await expect(pick(["parent"], other)).rejects.toMatchObject({ message: expect.stringMatching(/another plan/) });
  });

  it("links the children a parent was picked with, whatever a sync says before the pick is completed", async () => {
    const parent = tracker.add({ title: "parent" });
    const x = tracker.add({ title: "x", parent: parent.ref });
    await read();
    const [child] = await pick(["x"]);
    const put = stores.plan.plans.put.bind(stores.plan.plans);
    // The first write after the parent is there.
    stores.plan.plans.put = async () => {
      throw new Error("stopped");
    };
    await expect(pick(["parent"])).rejects.toThrow("stopped");
    stores.plan.plans.put = put;
    expect(await ready()).toEqual(["x"]);

    mappings = mappings.map((mapping) => {
      if (mapping.item.title !== "x") return mapping;
      const { parent: _removed, ...item } = mapping.item;
      return { ...mapping, item };
    });
    expect(mappings.find((mapping) => mapping.item.title === "x")).toMatchObject({ item: { ref: x.ref } });
    expect(await ready()).toEqual(["x"]);
    const [done] = await pick(["parent"]);
    expect(done).toMatchObject({ added: false, waitsOutside: [] });
    expect((await stores.workItems.get(child!.workItem.id))!.parentId).toBe(done!.workItem.id);
  });

  it("leaves nothing in the first plan when a stopped pick goes to another", async () => {
    const a = tracker.add({ title: "a" });
    const parent = tracker.add({ title: "parent", dependencies: [a.ref] });
    tracker.add({ title: "x", parent: parent.ref });
    await read();
    await pick(["x"]);
    const put = stores.workItems.put.bind(stores.workItems);
    stores.workItems.put = async () => {
      throw new Error("stopped");
    };
    await expect(pick(["parent"])).rejects.toThrow("stopped");
    stores.workItems.put = put;
    const other = await service.ensurePlan({ key: "other" });
    const [moved] = await pick(["parent"], other);
    const first = await service.snapshot(plan.id);
    expect(first.dependencies).toEqual([]);
    expect(first.plan.requestIds).not.toContain(moved!.workItem.requestId);
    expect(first.items.map((item) => item.parentId)).toEqual([undefined]);
    expect((await service.planForRun({ requestId: moved!.workItem.requestId }))!.id).toBe(other.id);
  });

  it("does not take other work of the same name for the item it waits for", async () => {
    const b = tracker.add({ title: "b" });
    tracker.add({ title: "a", dependencies: [b.ref] });
    await read();
    const [a] = await pick(["a"]);
    const { slug } = mappings[0]!;
    const { items } = await service.registerWorkItems(
      plan.id,
      { requestId: "req_x", items: [{ slug, title: "Mine" }] },
      origin,
    );
    await service.updateWorkItem(items[0]!.id, { status: "done" }, origin);
    await service.reconcile(plan.id, origin);
    expect(await ready()).toEqual([]);
    expect(await pick(["a"])).toMatchObject([{ added: false, waitsOutside: [slug] }]);

    // The name is checked again where the item is written, whatever was true before.
    await expect(service.addWorkItem(plan.id, { ...a!.workItem, id: "wi_new", slug }, [], origin)).rejects.toThrow(
      /other work/,
    );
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
    expect(outside).toMatch(/^tracker\//);

    mappings = all;
    const [other] = await pick(["other"]);
    await service.updateWorkItem(other!.workItem.id, { status: "done" }, origin);
    // Imported, but not picked: still outside, and still waited for.
    expect(await pick(["a"])).toMatchObject([{ added: false, waitsOutside: [outside] }]);
    expect(await ready()).toEqual([]);

    const [picked] = await pick(["b"]);
    expect(await waits(a!.workItem)).toEqual([{ kind: "work-item", workItemId: picked!.workItem.id }]);
    expect(await ready()).toEqual(["b"]);
    await service.updateWorkItem(picked!.workItem.id, { status: "done" }, origin);
    expect(await ready()).toEqual(["a"]);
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
