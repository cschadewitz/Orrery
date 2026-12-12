/**
 * A watched machine's waiting coordinator (#1901; incubating flag `coordinator`): the fleet reads
 * `coordinator.threads.list` of a watched machine only when its `hello.methods` lists it, counts the
 * open threads with actions waiting, says when that is a first page only, leaves the coordinator out
 * (unknown, never "nothing") when the read fails, reads again on `coordinator.changed`, and never
 * asks the focused machine, whose coordinator the panel reads. Nothing it asks writes.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  COORDINATOR_THREADS_LIST_METHOD,
  PROTOCOL_VERSION,
  type CoordinatorThreadsListParams,
  type CoordinatorThreadsListResult,
  type CoordinatorThreadSummaryView,
  type DaemonNotification,
  type HelloResult,
} from "@orrery/protocol";
import type { RetryCount, SubscriptionState } from "../src/client/subscription.js";
import {
  Fleet,
  coordinatorWaiting,
  type FleetClient,
  type FleetDeps,
  type FleetSnapshot,
  type FleetTarget,
} from "../src/main/fleet.js";

const START = Date.UTC(2026, 11, 12, 12, 0, 0);
const AT = new Date(START).toISOString();
const DELAY = 300;
const ID = {
  workspaceId: "11111111-1111-4111-8111-111111111111",
  instanceId: "22222222-2222-4222-8222-222222222222",
};

const thread = (
  id: string,
  pendingActions: number,
  status: "open" | "closed" = "open",
): CoordinatorThreadSummaryView => ({
  id,
  owner: "casey",
  status,
  openedAt: AT,
  updatedAt: AT,
  messageCount: 1,
  pendingActions,
  lastSeq: 1,
});

const listed = (threads: CoordinatorThreadSummaryView[], nextCursor?: string): CoordinatorThreadsListResult => ({
  threads,
  total: threads.length,
  asOf: AT,
  ...(nextCursor ? { nextCursor } : {}),
});

/** One fake daemon, with a coordinator a test can fill, fail or leave out. */
class FakeDaemon {
  threads: CoordinatorThreadsListResult = listed([]);
  fail = false;
  asked: Partial<CoordinatorThreadsListParams>[] = [];
  reads = 0;
  stream:
    | { onNotification: (n: DaemonNotification) => void; onState: (s: SubscriptionState, r: RetryCount) => void }
    | undefined;
  onHello: ((hello: HelloResult) => void) | undefined;

  client(withCoordinator = true): FleetClient {
    return {
      runsList: async () => {
        this.reads += 1;
        return { runs: [], total: 0, asOf: AT };
      },
      inputsList: async () => ({ inputs: [], waiting: 0, asOf: AT }),
      ...(withCoordinator
        ? {
            coordinatorThreadsList: async (params: Partial<CoordinatorThreadsListParams>) => {
              this.asked.push(params);
              if (this.fail) throw new Error("connection lost");
              return this.threads;
            },
          }
        : {}),
      subscribe: (options) => {
        this.stream = { onNotification: options.onNotification, onState: options.onState };
        return { close: () => {} };
      },
    };
  }

  live(methods?: string[]): void {
    this.onHello?.({
      identity: ID,
      protocol: PROTOCOL_VERSION,
      orreryVersion: "0.9.0",
      capabilities: ["runs.read", "runs.subscribe"],
      ...(methods ? { methods } : {}),
    });
    this.stream!.onState("live", { consecutive: 0, atCap: 0 });
  }
}

const profile = (id: string): FleetTarget => ({
  kind: "profile",
  id,
  name: id,
  destination: `${id}.example`,
  revision: 0,
});

function setup(withCoordinator = true) {
  const daemons = new Map<string, FakeDaemon>();
  const snapshots: FleetSnapshot[] = [];
  const focused = new FakeDaemon();
  const deps: FleetDeps = {
    open: async (target, hooks) => {
      const key = target.kind === "profile" ? target.id : "bundled";
      const daemon = daemons.get(key) ?? new FakeDaemon();
      daemons.set(key, daemon);
      daemon.onHello = hooks.onHello;
      return { client: daemon.client(withCoordinator), release: async () => {} };
    },
    focusedReader: () => ({ reader: focused.client(), epoch: 1 }),
    onChange: (snapshot) => snapshots.push(snapshot),
    onAlerts: () => {},
    now: () => Date.now(),
    quietMs: 5_000,
    refreshDelayMs: DELAY,
    reopenBackoffMs: [1_000],
  };
  const fleet = new Fleet(deps);
  return {
    fleet,
    daemons,
    focused,
    machine: (key: string) => snapshots[snapshots.length - 1]!.machines.find((m) => m.key === key),
  };
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(START);
});
afterEach(() => {
  vi.useRealTimers();
});

describe("coordinatorWaiting (#1901)", () => {
  it("counts open threads with actions waiting, and says when the page was not all of them", () => {
    expect(
      coordinatorWaiting(listed([thread("a", 2), thread("b", 0), thread("c", 1), thread("d", 4, "closed")])),
    ).toEqual({
      threads: 2,
      actions: 3,
      partial: false,
    });
    expect(coordinatorWaiting(listed([], "2026-12-12T12:00:00.000Z~thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB"))).toEqual({
      threads: 0,
      actions: 0,
      partial: true,
    });
  });
});

describe("a watched machine's coordinator (#1901)", () => {
  it("reads it where hello lists the method, open threads only, and shows what waits", async () => {
    const t = setup();
    t.fleet.setTargets([profile("alpha")]);
    await vi.advanceTimersByTimeAsync(0);
    const alpha = t.daemons.get("alpha")!;
    alpha.threads = listed([thread("a", 2)]);
    alpha.live([COORDINATOR_THREADS_LIST_METHOD]);
    await vi.advanceTimersByTimeAsync(0);
    expect(alpha.asked).toEqual([{ status: "open", limit: 200 }]);
    expect(t.machine("profile:alpha")!.work!.coordinator).toEqual({ threads: 1, actions: 2, partial: false });
  });

  it("reads nothing of it where hello does not list the method, or the client cannot ask", async () => {
    const t = setup();
    t.fleet.setTargets([profile("alpha")]);
    await vi.advanceTimersByTimeAsync(0);
    const alpha = t.daemons.get("alpha")!;
    alpha.live();
    await vi.advanceTimersByTimeAsync(0);
    expect(alpha.asked).toEqual([]);
    expect(t.machine("profile:alpha")!.work).toBeDefined();
    expect(t.machine("profile:alpha")!.work!.coordinator).toBeUndefined();

    const u = setup(false);
    u.fleet.setTargets([profile("beta")]);
    await vi.advanceTimersByTimeAsync(0);
    u.daemons.get("beta")!.live([COORDINATOR_THREADS_LIST_METHOD]);
    await vi.advanceTimersByTimeAsync(0);
    expect(u.machine("profile:beta")!.work!.coordinator).toBeUndefined();
  });

  it("leaves it out, and keeps the machine's work, when its read fails", async () => {
    const t = setup();
    t.fleet.setTargets([profile("alpha")]);
    await vi.advanceTimersByTimeAsync(0);
    const alpha = t.daemons.get("alpha")!;
    alpha.fail = true;
    alpha.live([COORDINATOR_THREADS_LIST_METHOD]);
    await vi.advanceTimersByTimeAsync(0);
    const machine = t.machine("profile:alpha")!;
    expect(machine.work).toBeDefined();
    expect(machine.work!.coordinator).toBeUndefined();
    expect(machine.reason).toBeUndefined();
  });

  it("reads again on coordinator.changed", async () => {
    const t = setup();
    t.fleet.setTargets([profile("alpha")]);
    await vi.advanceTimersByTimeAsync(0);
    const alpha = t.daemons.get("alpha")!;
    alpha.live([COORDINATOR_THREADS_LIST_METHOD]);
    await vi.advanceTimersByTimeAsync(0);
    expect(t.machine("profile:alpha")!.work!.coordinator!.actions).toBe(0);
    alpha.threads = listed([thread("a", 1)]);
    alpha.stream!.onNotification({
      method: "coordinator.changed",
      params: { subscriptionId: "s", threadId: "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB", seq: 2, at: AT },
    } as unknown as DaemonNotification);
    await vi.advanceTimersByTimeAsync(DELAY);
    expect(t.machine("profile:alpha")!.work!.coordinator).toEqual({ threads: 1, actions: 1, partial: false });
  });

  it("never asks the focused machine", async () => {
    const t = setup();
    t.fleet.setFocused({
      key: "bundled",
      name: "This computer",
      detail: "Bundled daemon",
      epoch: 1,
      state: "live",
      authority: 1,
      since: AT,
    });
    await vi.advanceTimersByTimeAsync(DELAY);
    expect(t.focused.reads).toBeGreaterThan(0);
    expect(t.focused.asked).toEqual([]);
    expect(t.machine("bundled")!.work!.coordinator).toBeUndefined();
  });
});
