// #1937: `orrery serve` publishes the daemon's own lifecycle records on the bus with the `hooks`
// flag on (daemon.started, config.applied per activated generation, daemon.stopping), and nothing
// without a bus, which is what the flag being off means.
import { describe, expect, it } from "vitest";
import { InMemoryEventStore } from "@orrery/store";
import { LifecycleBus, type LifecycleDelivery } from "@orrery/engine";
import { publishDaemonLifecycle } from "../src/hook-daemon-records.js";

function generations() {
  const listeners = new Set<() => void>();
  const state = { current: { snapshot: { id: "gen_1", savedRevision: "rev-1" } } };
  return {
    state,
    generations: {
      get current() {
        return state.current;
      },
      onChange(listener: () => void) {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    },
    activate(id: string, savedRevision: string) {
      state.current = { snapshot: { id, savedRevision } };
      for (const listener of listeners) listener();
    },
  };
}

describe("the daemon's own lifecycle records (#1937)", () => {
  it("publishes daemon.started, config.applied for each new generation, and daemon.stopping", async () => {
    const bus = new LifecycleBus({ events: new InMemoryEventStore() });
    const got: LifecycleDelivery[] = [];
    bus.subscribe({ name: "test", deliver: (delivery) => void got.push(delivery) });
    const gens = generations();
    const at = "2026-12-10T21:00:00.000Z";
    const records = publishDaemonLifecycle({ lifecycle: bus, generations: gens.generations }, () => at);
    gens.activate("gen_1", "rev-1"); // the same generation: nothing
    gens.activate("gen_2", "rev-2");
    records!.stopping();
    records!.stopping();
    gens.activate("gen_3", "rev-3"); // after stopping: nothing
    await bus.settled();
    expect(got.map((d) => [d.cursor.source, d.event.name, d.event.payload])).toEqual([
      ["daemon", "daemon.started", {}],
      ["daemon", "config.applied", { generationId: "gen_2", revision: "rev-2" }],
      ["daemon", "daemon.stopping", {}],
    ]);
  });

  it("publishes nothing without a bus (the flag off)", () => {
    const gens = generations();
    expect(publishDaemonLifecycle({ generations: gens.generations })).toBeUndefined();
  });
});
