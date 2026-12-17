// #1947: a remote's change, as the delegating session factory tells it, is the daemon's
// `remote.changed` record on the lifecycle bus: the remote's id, state and fixed reason code, and the
// parent run of a refused step. Published by bootstrap only once there is a bus (the flag on).
import { describe, expect, it } from "vitest";
import { InMemoryEventStore } from "@orrery/store";
import { LifecycleBus, type LifecycleDelivery } from "@orrery/engine";
import { remoteChangedRecord } from "../src/hook-daemon-records.js";

describe("remote.changed records (#1947)", () => {
  it("maps each change to one remote.changed event with only its id, state, code and run", async () => {
    const bus = new LifecycleBus({ events: new InMemoryEventStore() });
    const got: LifecycleDelivery[] = [];
    bus.subscribe({ name: "test", deliver: (delivery) => void got.push(delivery) });
    const at = "2026-12-12T10:00:00.000Z";
    bus.publishDaemon(remoteChangedRecord({ remoteId: "box", state: "reachable" }, at));
    bus.publishDaemon(remoteChangedRecord({ remoteId: "box", state: "unreachable", reasonCode: "ssh-failed" }, at));
    bus.publishDaemon(
      remoteChangedRecord({ remoteId: "box", state: "refused", reasonCode: "auth", runId: "run_parent" }, at),
    );
    // A run is named only for a refused step.
    bus.publishDaemon(remoteChangedRecord({ remoteId: "box", state: "reachable", runId: "run_other" }, at));
    await bus.settled();
    expect(got.map((d) => [d.event.name, (d.event as { runId?: string }).runId ?? null, d.event.payload])).toEqual([
      ["remote.changed", null, { remoteId: "box", state: "reachable" }],
      ["remote.changed", null, { remoteId: "box", state: "unreachable", reasonCode: "ssh-failed" }],
      ["remote.changed", "run_parent", { remoteId: "box", state: "refused", reasonCode: "auth" }],
      ["remote.changed", null, { remoteId: "box", state: "reachable" }],
    ]);
  });
});
