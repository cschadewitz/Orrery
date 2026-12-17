// The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): replay is deterministic, the
// live stream equals the replay of the same log, queues are bounded without losing a durable
// event, and plan, memory and daemon records reach consumers. What the bus carries is raw and in
// process only: never an envelope, and refused at the delivery boundary.
import { describe, expect, expectTypeOf, it } from "vitest";
import {
  checkDeliverableHookEnvelope,
  type HookDeliveryEnvelope,
  type HookEnvelope,
  type LifecycleEvent,
  type OrreryEvent,
  type OrreryEventInput,
} from "@orrery/core";
import {
  LifecycleBus,
  replayLifecycle,
  type LifecycleConsumer,
  type LifecycleDelivery,
  type LifecycleProblem,
  type RawLifecycleEvent,
} from "@orrery/engine";
import { InMemoryEventStore, InMemoryMemoryJournal, InMemoryPlanJournal } from "@orrery/store";
import { created, fullRunLog, memoryEntry, RUN, runLog, STEP } from "./lifecycle-fixtures.js";

const input = ({ id: _id, seq: _seq, at: _at, ...rest }: OrreryEvent): OrreryEventInput => rest;

function collector(name = "test", names?: LifecycleConsumer["names"]) {
  const got: LifecycleDelivery[] = [];
  const consumer: LifecycleConsumer = {
    name,
    ...(names ? { names } : {}),
    deliver: (delivery) => void got.push(delivery),
  };
  return { got, consumer };
}

/** A consumer that takes nothing until `release()`. */
function blocked() {
  const got: LifecycleDelivery[] = [];
  let release!: () => void;
  const gate = new Promise<void>((resolve) => (release = resolve));
  const consumer: LifecycleConsumer = {
    name: "slow",
    async deliver(delivery) {
      await gate;
      got.push(delivery);
    },
  };
  return { got, consumer, release: () => release() };
}

async function appendAll(store: InMemoryEventStore, records: readonly OrreryEvent[]): Promise<void> {
  for (const record of records) await store.append(input(record));
}

describe("replay", () => {
  it("yields identical sequences however often a run's log is replayed", async () => {
    const store = new InMemoryEventStore();
    await appendAll(store, fullRunLog());
    const first = await replayLifecycle({ events: store }, { source: "run", key: RUN });
    const second = await replayLifecycle({ events: store }, { source: "run", key: RUN });
    expect(first).toHaveLength(15);
    expect(second).toEqual(first);
    expect(JSON.stringify(second)).toBe(JSON.stringify(first));
    // Through the bus, too.
    const bus = new LifecycleBus({ events: store });
    expect(await bus.replay({ source: "run", key: RUN })).toEqual(first);
    expect(await bus.replay({ source: "run", key: RUN })).toEqual(first);
  });

  it("resumes after a cursor with neither a gap nor a repeat", async () => {
    const store = new InMemoryEventStore();
    await appendAll(store, fullRunLog());
    const all = await replayLifecycle({ events: store }, { source: "run", key: RUN });
    for (let i = 0; i < all.length; i++)
      expect(await replayLifecycle({ events: store }, { source: "run", key: RUN }, all[i]!.cursor)).toEqual(
        all.slice(i + 1),
      );
    await expect(
      replayLifecycle({ events: store }, { source: "run", key: RUN }, { ...all[0]!.cursor, key: "run_other" }),
    ).rejects.toThrow(/cannot resume/);
  });

  it("numbers events by record and place within it", async () => {
    const store = new InMemoryEventStore();
    await appendAll(store, fullRunLog());
    const cursors = (await replayLifecycle({ events: store }, { source: "run", key: RUN })).map((d) => d.cursor);
    expect(cursors[0]).toEqual({ source: "run", key: RUN, seq: 1, index: 0 });
    for (const cursor of cursors) expect(Object.isFrozen(cursor)).toBe(true);
  });
});

describe("the live bus", () => {
  it("delivers after durability exactly what a replay of the same log yields", async () => {
    const store = new InMemoryEventStore();
    const bus = new LifecycleBus({ events: store }).start();
    const { got, consumer } = collector();
    bus.subscribe(consumer);
    await appendAll(store, fullRunLog());
    await bus.settled();
    expect(got).toEqual(await bus.replay({ source: "run", key: RUN }));
    // What consumers share cannot be changed by one of them.
    expect(Object.isFrozen(got[0]!.event)).toBe(true);
    expect(Object.isFrozen(got[0]!.event.payload)).toBe(true);
  });

  it("folds what a run wrote before the bus listened and delivers from there", async () => {
    const store = new InMemoryEventStore();
    const log = fullRunLog();
    await appendAll(store, log.slice(0, 10));
    const bus = new LifecycleBus({ events: store }).start();
    const { got, consumer } = collector();
    bus.subscribe(consumer);
    await appendAll(store, log.slice(10));
    await bus.settled();
    const all = await bus.replay({ source: "run", key: RUN });
    expect(got).toEqual(all.filter((delivery) => delivery.cursor.seq >= 10));
    // The answer knows its request's kind, which only the earlier, folded record holds.
    expect(got.map((delivery) => delivery.event.name)).toContain("input.answered");
  });

  it("keeps at most `runFolds` runs folded and folds an evicted run again from its log", async () => {
    const store = new InMemoryEventStore();
    const bus = new LifecycleBus({ events: store, limits: { runFolds: 1 } }).start();
    const { got, consumer } = collector();
    bus.subscribe(consumer);
    const a = fullRunLog("run_a");
    const b = fullRunLog("run_b");
    for (let i = 0; i < a.length; i++) {
      await store.append(input(a[i]!));
      await store.append(input(b[i]!));
      await bus.settled();
    }
    const of = (runId: string) => got.filter((delivery) => delivery.cursor.key === runId);
    expect(of("run_a")).toEqual(await bus.replay({ source: "run", key: "run_a" }));
    expect(of("run_b")).toEqual(await bus.replay({ source: "run", key: "run_b" }));
  });

  it("filters by name", async () => {
    const store = new InMemoryEventStore();
    const bus = new LifecycleBus({ events: store }).start();
    const { got, consumer } = collector("finishes", ["run.finished"]);
    bus.subscribe(consumer);
    await appendAll(store, fullRunLog());
    await bus.settled();
    expect(got.map((delivery) => delivery.event.name)).toEqual(["run.finished"]);
  });

  it("reports an event its schema refuses and goes on", async () => {
    const store = new InMemoryEventStore();
    const problems: LifecycleProblem[] = [];
    const bus = new LifecycleBus({ events: store, problem: (problem) => void problems.push(problem) }).start();
    const { got, consumer } = collector();
    bus.subscribe(consumer);
    await appendAll(
      store,
      runLog([
        created,
        // A wait on nothing: the payload needs a non-empty `on`.
        { type: "step.waiting", payload: { stepRunId: STEP, on: "" } },
        { type: "run.started", payload: {} },
      ]),
    );
    await bus.settled();
    expect(got.map((delivery) => delivery.event.name)).toEqual(["run.started"]);
    expect(problems).toEqual([
      expect.objectContaining({
        message: expect.stringMatching(/step\.waiting .* is not a valid lifecycle event/),
        cursor: { source: "run", key: RUN, seq: 1, index: 0 },
      }),
    ]);
  });

  it("stops delivering on close", async () => {
    const store = new InMemoryEventStore();
    const bus = new LifecycleBus({ events: store }).start();
    const { got, consumer } = collector();
    bus.subscribe(consumer);
    bus.close();
    await appendAll(store, fullRunLog());
    await bus.settled();
    expect(got).toEqual([]);
    expect(() => bus.subscribe(consumer)).toThrow(/closed/);
  });
});

describe("bounded queues", () => {
  it("holds at most `capacity` deliveries and reads the rest back from the log, in order, once each", async () => {
    const store = new InMemoryEventStore();
    const bus = new LifecycleBus({ events: store }).start();
    const slow = blocked();
    const subscription = bus.subscribe(slow.consumer, { capacity: 2 });
    const fast: LifecycleDelivery[] = [];
    let fastDone!: () => void;
    const fastHasAll = new Promise<void>((resolve) => (fastDone = resolve));
    bus.subscribe({
      name: "fast",
      deliver: (delivery) => {
        if (fast.push(delivery) === 15) fastDone();
      },
    });
    let most = 0;
    const queue = () => (Reflect.get(subscription, "queue") as unknown[]).length;
    for (const record of fullRunLog()) {
      await store.append(input(record));
      most = Math.max(most, queue());
    }
    expect(most).toBeLessThanOrEqual(2);
    // The fast consumer has everything while the slow one still holds its first.
    await fastHasAll;
    expect(slow.got).toEqual([]);
    slow.release();
    await bus.settled();
    expect(slow.got).toEqual(await bus.replay({ source: "run", key: RUN }));
  });

  it("goes on catching up with what is appended while it reads back", async () => {
    const store = new InMemoryEventStore();
    const bus = new LifecycleBus({ events: store }).start();
    const log = fullRunLog();
    let release!: () => void;
    let gate: Promise<void> | undefined = new Promise<void>((resolve) => (release = resolve));
    const got: LifecycleDelivery[] = [];
    let appendedLate = false;
    bus.subscribe(
      {
        name: "slow",
        async deliver(delivery) {
          if (gate) await gate;
          got.push(delivery);
          // While the subscription reads the log back, more of the run is appended.
          if (!appendedLate && got.length === 3) {
            appendedLate = true;
            for (const record of log.slice(8)) await store.append(input(record));
          }
        },
      },
      { capacity: 1 },
    );
    for (const record of log.slice(0, 8)) await store.append(input(record));
    gate = undefined;
    release();
    await bus.settled();
    expect(got).toEqual(await bus.replay({ source: "run", key: RUN }));
  });

  it("records a daemon record that does not fit as lost: it has no log to read back", async () => {
    const bus = new LifecycleBus({ events: new InMemoryEventStore() }).start();
    const slow = blocked();
    const lost: unknown[] = [];
    const subscription = bus.subscribe(
      { ...slow.consumer, lost: (cursor, name) => void lost.push({ cursor, name }) },
      { capacity: 1 },
    );
    bus.publishDaemon({ type: "daemon.started", at: "2026-12-10T21:00:00.000Z" });
    bus.publishDaemon({
      type: "config.applied",
      at: "2026-12-10T21:00:01.000Z",
      generationId: "gen_1",
      revision: "r1",
    });
    bus.publishDaemon({ type: "daemon.stopping", at: "2026-12-10T21:00:02.000Z" });
    // The first is being delivered, the second is queued, the third has no room.
    expect(lost).toEqual([{ cursor: { source: "daemon", key: "daemon", seq: 2, index: 0 }, name: "daemon.stopping" }]);
    expect(subscription.lostCount).toBe(1);
    slow.release();
    await bus.settled();
    expect(slow.got.map((delivery) => delivery.event.name)).toEqual(["daemon.started", "config.applied"]);
  });

  it("takes a bounded number of subscriptions", () => {
    const bus = new LifecycleBus({ events: new InMemoryEventStore(), limits: { subscriptions: 1 } });
    bus.subscribe(collector().consumer);
    expect(() => bus.subscribe(collector().consumer)).toThrow(/at most 1 subscriptions/);
  });
});

describe("journals", () => {
  it("delivers plan.changed for each plan journal append, and replays it", async () => {
    const plans = new InMemoryPlanJournal();
    const bus = new LifecycleBus({ events: new InMemoryEventStore(), plans }).start();
    const { got, consumer } = collector();
    bus.subscribe(consumer);
    await plans.append({
      planId: "plan_1",
      type: "request.linked",
      origin: { kind: "system" },
      payload: { requestId: "req_1" },
    });
    await plans.append({
      planId: "plan_1",
      type: "dependency.resolved",
      origin: { kind: "system" },
      payload: { dependencyId: "dep_1", status: "satisfied" },
    });
    await bus.settled();
    expect(got.map((delivery) => [delivery.cursor.seq, delivery.event.payload])).toEqual([
      [0, { planId: "plan_1", change: "request.linked", itemIds: ["req_1"] }],
      [1, { planId: "plan_1", change: "dependency.resolved", itemIds: ["dep_1"] }],
    ]);
    expect(await bus.replay({ source: "plan", key: "plan_1" })).toEqual(got);
  });

  it("reads memory journals when memory says they changed, from where it stood when attached", async () => {
    const journal = new InMemoryMemoryJournal();
    const listeners = new Set<() => void>();
    const changed = () => listeners.forEach((listener) => listener());
    const origin = { kind: "person" as const, actor: "owner" };
    await journal.append("ws", { type: "memory.added", origin, payload: { entry: memoryEntry("mem_1", "proposed") } });
    const bus = new LifecycleBus({ events: new InMemoryEventStore() }).start();
    const { got, consumer } = collector();
    bus.subscribe(consumer);
    await bus.attachMemory({
      journal,
      onChange: (listener) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    });
    await journal.append("ws", { type: "memory.activated", origin, payload: { entryId: "mem_1" } });
    await journal.append("other", { type: "memory.added", origin, payload: { entry: memoryEntry("mem_9", "active") } });
    changed();
    changed();
    await bus.settled();
    const byJournal = [...got].sort((a, b) => a.cursor.key.localeCompare(b.cursor.key));
    expect(byJournal.map((delivery) => [delivery.cursor.key, delivery.cursor.seq, delivery.event.payload])).toEqual([
      ["other", 0, { noteId: "mem_9", change: "added", owner: "shared", place: "project" }],
      ["ws", 1, { noteId: "mem_1", change: "activated", owner: "shared", place: "project" }],
    ]);
    expect((await bus.replay({ source: "memory", key: "ws" })).slice(1)).toEqual(
      got.filter((d) => d.cursor.key === "ws"),
    );
    await expect(bus.attachMemory({ journal, onChange: () => () => {} })).rejects.toThrow(/already/);
  });
});

describe("the raw bus event and the envelope", () => {
  it("are distinct types: a bus event is never an envelope, and a candidate is not a bus event", () => {
    expectTypeOf<LifecycleDelivery["event"]>().toEqualTypeOf<RawLifecycleEvent>();
    expectTypeOf<RawLifecycleEvent>().not.toExtend<HookEnvelope>();
    expectTypeOf<RawLifecycleEvent>().not.toExtend<HookDeliveryEnvelope>();
    // Only `checkLifecycleEvent` (and `gateEvent`) make one: a plain object is not raw by accident.
    expectTypeOf<LifecycleEvent>().not.toExtend<RawLifecycleEvent>();
  });

  it("refuses every delivery the bus makes at the delivery boundary: only an envelope leaves Orrery", async () => {
    const store = new InMemoryEventStore();
    await appendAll(store, fullRunLog());
    const deliveries = await replayLifecycle({ events: store }, { source: "run", key: RUN });
    expect(deliveries.length).toBeGreaterThan(0);
    for (const delivery of deliveries) {
      expect(checkDeliverableHookEnvelope(delivery.event).ok).toBe(false);
      expect(checkDeliverableHookEnvelope(delivery).ok).toBe(false);
      expect(Object.isFrozen(delivery.event)).toBe(true);
    }
  });
});
