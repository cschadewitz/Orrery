/** Putting chosen tracker items in a plan (#349): once, whatever stopped or came first. */
import { beforeEach, describe, expect, it } from "vitest";
import { FakeClock, planTrackerImport, type Plan, type TrackerMapping, type WorkItem } from "@orrery/core";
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
  it("adds one again without a second work item, and completes one a crash left without its dependencies", async () => {
    const a = tracker.add({ title: "a" });
    const b = tracker.add({ title: "b" });
    tracker.add({ title: "c", dependencies: [a.ref, b.ref] });
    await read();
    await pick(["a"]);
    const add = service.registerWorkItems.bind(service);
    service.registerWorkItems = async (id, input, by) => {
      await add(id, { ...input, items: input.items.map((item) => ({ ...item, dependsOn: [] })) }, by);
      throw new Error("stopped");
    };
    await expect(pick(["c"])).rejects.toThrow("stopped");
    service.registerWorkItems = add;

    const [again] = await pick(["c"]);
    expect(again).toMatchObject({ added: false, waitsOutside: [mappings[1]!.slug] });
    const complete = await waits(again!.workItem);
    expect(complete.map((target) => target.kind).sort()).toEqual(["external", "work-item"]);
    await pick(["c", "c"]);
    expect(await waits(again!.workItem)).toEqual(complete);
    expect(await stores.workItems.list()).toHaveLength(2);
    expect(await stores.requests.list()).toHaveLength(2);
    expect(await stores.requests.get(again!.workItem.requestId)).toMatchObject({
      source: { kind: "issue", url: mappings[2]!.item.url },
    });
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
