/**
 * #2007: the dashboard's invalidations, over scripted sources and a clock the test moves.
 *
 * What the hub itself decides: which collections a change names, that the watcher's own
 * authorization check and credential are read again before every frame, that a frame holds names
 * and ids only, how a burst is coalesced, what is bounded, that a change a caller may not see
 * changes nothing about its watch, and that nothing is sent because time passed.
 */
import { describe, expect, it } from "vitest";
import type { OrreryEvent } from "@orrery/core";
import {
  AGENT_CHANGED,
  INPUT_ANSWERED,
  INPUT_INVALIDATED,
  INPUT_OPENED,
  RUN_CHANGED,
  STEP_CHANGED,
  DashboardInvalidatedParamsSchema,
  parseDashboardInvalidated,
  type DashboardInvalidatedParams,
  type LiveDecisionTarget,
} from "@orrery/protocol";
import { PRESETS, type Permission, type Principal, type ResourceScope } from "../src/auth/index.js";
import {
  DASHBOARD_ANNOUNCED_COLLECTIONS,
  DASHBOARD_INVALIDATION_SOURCES,
  DASHBOARD_WATCH_LIMITS,
  DashboardInvalidations,
  type DashboardWatch,
  type WatchClock,
} from "../src/dashboard/invalidations.js";
import { ChangeCoalescer } from "../src/read-projections.js";

const CANARY = "SYNTHETIC-CANARY-INVALIDATION-k2Vd7Rm4Xq9Tz1Ls";

/** A clock that moves only when the test says so. */
class Clock implements WatchClock {
  private t = 0;
  private next = 0;
  readonly timers = new Map<number, { at: number; run: () => void }>();
  now = (): number => this.t;
  setTimeout = (run: () => void, ms: number): unknown => {
    const id = ++this.next;
    this.timers.set(id, { at: this.t + Math.max(0, ms), run });
    return id;
  };
  clearTimeout = (timer: unknown): void => void this.timers.delete(timer as number);
  /** Move `ms` forward, running each timer at its own time and letting what it started settle. */
  async advance(ms: number): Promise<void> {
    const until = this.t + ms;
    for (;;) {
      const due = [...this.timers].filter(([, timer]) => timer.at <= until).sort((a, b) => a[1].at - b[1].at)[0];
      if (!due) break;
      this.timers.delete(due[0]);
      this.t = Math.max(this.t, due[1].at);
      due[1].run();
      await settle();
    }
    this.t = until;
    await settle();
  }
}

/** One turn of the event loop. */
const turn = () => new Promise<void>((resolve) => setImmediate(resolve));
/**
 * Let everything the hub is waiting on resolve: its checks are asynchronous and it makes several
 * in a row. No timer of the hub's runs here, since those are the test clock's.
 */
async function settle(): Promise<void> {
  for (let index = 0; index < 50; index += 1) await turn();
}

function who(id: string, permissions: readonly Permission[], scope: ResourceScope = PRESETS.owner.scope): Principal {
  return { id, kind: "credential", credentialId: `cred-${id}`, permissions: new Set(permissions), scope };
}

let seq = 0;
const event = (type: string, runId: string, payload: Record<string, unknown> = {}): OrreryEvent =>
  ({ type, runId, seq: ++seq, at: "2026-12-01T00:00:00.000Z", payload }) as unknown as OrreryEvent;
const runStarted = (runId: string) => event("run.started", runId);
const stepStarted = (runId: string) => event("step.started", runId, { stepRunId: `${runId}-step` });

function setup(limits: Partial<typeof DASHBOARD_WATCH_LIMITS> = {}) {
  const clock = new Clock();
  const listeners = {
    events: new Set<(event: OrreryEvent) => void>(),
    agents: new Set<(change: unknown) => void>(),
    live: new Set<(target: LiveDecisionTarget) => void>(),
  };
  const attach =
    <T>(set: Set<(value: T) => void>) =>
    (listener: (value: T) => void) => {
      set.add(listener);
      return () => void set.delete(listener);
    };
  /** Every check the hub made, in order. */
  const checks: { principal: string; method: string; params: Record<string, unknown> }[] = [];
  /** The runs each principal's own reads show. Absent: every run. */
  const visible = new Map<string, Set<string>>();
  let failing = false;
  const hub = new DashboardInvalidations({
    source: { subscribe: attach(listeners.events) },
    agents: { onChange: attach(listeners.agents) },
    liveInputs: { onInvalidated: attach(listeners.live) },
    authorizer: {
      // The guard's own rule (`Authorizer.allowsNotification`), over the scripted visibility.
      allowsNotification: async (principal, method, params) => {
        checks.push({ principal: principal.id, method, params });
        await turn();
        if (failing) throw new Error(CANARY);
        if (method === AGENT_CHANGED) return principal.permissions.has("agents.read");
        if (!principal.permissions.has("runs.read")) return false;
        return visible.get(principal.id)?.has(String(params.runId)) ?? true;
      },
    },
    clock,
    limits,
  });
  /** Settle until the hub has put everything it took to every watcher, however much that was. */
  const quiesce = async () => {
    for (;;) {
      const asked = checks.length;
      await settle();
      if (checks.length === asked) return;
    }
  };
  const emit = async (...events: OrreryEvent[]) => {
    for (const one of events) for (const listener of [...listeners.events]) listener(one);
    await quiesce();
  };
  /**
   * One watcher: what it was sent, and a credential the test can change or take away.
   * `collections` is what its transport can reread; absent, every collection.
   */
  const watcher = (initial: Principal, collections?: readonly DashboardInvalidatedParams["collection"][]) => {
    const state = { principal: initial as Principal | undefined, reads: 0, congested: false };
    const frames: DashboardInvalidatedParams[] = [];
    /** The daemon's clock at each frame, beside `frames`. */
    const sentAt: number[] = [];
    const ended: string[] = [];
    const opened = hub.watch(
      {
        credentialId: initial.credentialId!,
        ...(collections ? { collections } : {}),
        current: () => {
          state.reads += 1;
          return state.principal;
        },
        send: (params) => {
          frames.push(params);
          sentAt.push(clock.now());
        },
        congested: () => state.congested,
        ended: (reason) => void ended.push(reason),
      },
      initial,
    );
    return { state, frames, sentAt, ended, opened, watch: (opened as { watch?: DashboardWatch }).watch! };
  };
  return {
    clock,
    hub,
    listeners,
    checks,
    visible,
    emit,
    watcher,
    failAuthorization: () => void (failing = true),
    agentChanged: async () => {
      for (const listener of [...listeners.agents]) listener({ agent: { id: "builder", note: CANARY }, at: "now" });
      await quiesce();
    },
    liveLapsed: async (runId: string) => {
      for (const listener of [...listeners.live])
        listener({ runId, requestId: `${runId}-ask`, note: CANARY } as unknown as LiveDecisionTarget);
      await quiesce();
    },
  };
}

const of = (frames: DashboardInvalidatedParams[], collection: string, runId?: string) =>
  frames.filter((frame) => frame.collection === collection && (runId === undefined || frame.runId === runId));

describe("what a change names", () => {
  it("names the collections each source notification makes stale, and nothing else", () => {
    expect(DASHBOARD_INVALIDATION_SOURCES).toEqual({
      [RUN_CHANGED]: ["overview", "runs", "attention"],
      [STEP_CHANGED]: ["overview", "runs", "agents"],
      [INPUT_OPENED]: ["overview", "attention"],
      [INPUT_ANSWERED]: ["overview", "attention"],
      [INPUT_INVALIDATED]: ["overview", "attention"],
      [AGENT_CHANGED]: ["overview", "agents"],
    });
    expect([...DASHBOARD_ANNOUNCED_COLLECTIONS]).toEqual(["overview", "runs", "attention", "agents", "session"]);
  });

  it("sends one invalidation of each collection for a run's status change, to a caller that can see the run", async () => {
    const h = setup();
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    const changed = runStarted("run-a");
    await h.emit(changed);
    expect(owner.frames).toEqual([
      { collection: "runs", runId: "run-a", seq: changed.seq, reason: "changed" },
      { collection: "attention", runId: "run-a", seq: changed.seq, reason: "changed" },
      { collection: "overview", reason: "changed" },
    ]);
    // Nothing more follows on its own.
    await h.clock.advance(60_000);
    expect(owner.frames).toHaveLength(3);
  });

  it("sends none to a caller whose scope hides the run, and none to one without runs.read", async () => {
    const h = setup();
    const alice = h.watcher(who("alice", ["runs.read"], { workflows: "*", runs: "owned" }));
    const bob = h.watcher(who("bob", ["runs.read"], { workflows: "*", runs: "owned" }));
    const config = h.watcher(who("config", ["config.read"]));
    h.visible.set("alice", new Set(["run-a"]));
    h.visible.set("bob", new Set(["run-b"]));
    await h.emit(runStarted("run-a"), stepStarted("run-a"));
    await h.clock.advance(5000);
    expect(of(alice.frames, "runs", "run-a").length).toBeGreaterThan(0);
    expect(of(alice.frames, "overview").length).toBeGreaterThan(0);
    // Not the run, and not the overview or the agents a hidden run moved either.
    expect(bob.frames).toEqual([]);
    expect(config.frames).toEqual([]);
    // Each watcher was put to the check as itself, for the run and nothing else.
    for (const principal of ["alice", "bob", "config"])
      expect(h.checks.filter((check) => check.principal === principal).length).toBeGreaterThan(0);
    for (const check of h.checks) expect(check.params).toEqual({ runId: "run-a" });
  });

  it("names a step's run and the agents, an ask's attention, and an agent's health without a run", async () => {
    const h = setup();
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    const runsOnly = h.watcher(who("runs-only", ["runs.read"]));
    await h.emit(stepStarted("run-a"));
    expect(owner.frames.map((frame) => frame.collection).sort()).toEqual(["agents", "overview", "runs"]);
    // The steps in progress on an agent are the run reader's own read too.
    expect(runsOnly.frames.map((frame) => frame.collection).sort()).toEqual(["agents", "overview", "runs"]);

    await h.clock.advance(5000);
    owner.frames.length = runsOnly.frames.length = 0;
    const asked = event("human.requested", "run-a", {
      stepRunId: "run-a-step",
      requestId: "ask-1",
      kind: "gate",
      question: CANARY,
      options: [{ id: CANARY, label: CANARY }],
    });
    await h.emit(asked);
    expect(owner.frames).toEqual([
      { collection: "attention", runId: "run-a", seq: asked.seq, reason: "changed" },
      { collection: "overview", reason: "changed" },
    ]);

    await h.clock.advance(5000);
    owner.frames.length = runsOnly.frames.length = 0;
    await h.agentChanged();
    expect(owner.frames).toEqual([
      { collection: "overview", reason: "changed" },
      { collection: "agents", reason: "changed" },
    ]);
    // An agent's health is `agents.read`'s: a run reader is told nothing of it.
    expect(runsOnly.frames).toEqual([]);

    await h.clock.advance(5000);
    owner.frames.length = 0;
    await h.liveLapsed("run-a");
    expect(owner.frames).toEqual([
      { collection: "attention", runId: "run-a", reason: "changed" },
      { collection: "overview", reason: "changed" },
    ]);
  });

  it("is silent for agent output and for events no folded notification is made of", async () => {
    const h = setup();
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    await h.emit(
      event("agent.update", "run-a", { stepRunId: "s", sessionId: "x", update: { text: CANARY } }),
      event("artifact.recorded", "run-a", { stepRunId: "s", artifact: { id: CANARY } }),
      event("step.inputs", "run-a", { stepRunId: "s", artifactIds: [] }),
    );
    await h.clock.advance(5000);
    expect(owner.frames).toEqual([]);
    expect(h.checks).toEqual([]);
  });

  it("withholds a change whose check fails, and says nothing of the failure", async () => {
    const h = setup();
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    h.failAuthorization();
    await h.emit(runStarted("run-a"));
    await h.clock.advance(5000);
    expect(owner.frames).toEqual([]);
    expect(owner.watch.closed).toBe(false);
  });
});

describe("a frame holds names and ids only", () => {
  it("carries nothing of the event behind it: no type, status, text, count or time", async () => {
    const h = setup();
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    await h.emit(
      event("run.failed", "run-a", { error: { code: "AGENT_FAILED", message: CANARY, details: { path: CANARY } } }),
      event("step.failed", "run-a", { stepRunId: CANARY, willRetry: false, error: { code: "X", message: CANARY } }),
      event("human.requested", "run-a", { stepRunId: "s", requestId: CANARY, kind: "gate", question: CANARY }),
      event("human.answered", "run-a", { stepRunId: "s", requestId: "ask", answer: { choice: CANARY } }),
    );
    await h.agentChanged();
    await h.liveLapsed("run-a");
    await h.clock.advance(5000);
    expect(owner.frames.length).toBeGreaterThan(4);
    for (const frame of owner.frames) {
      expect(Object.keys(frame).every((key) => ["collection", "runId", "seq", "reason"].includes(key))).toBe(true);
      // Exactly what the contract's own decoder keeps of it.
      expect(parseDashboardInvalidated(frame)).toEqual({ ok: true, value: frame });
      expect(DashboardInvalidatedParamsSchema.parse(frame)).toEqual(frame);
      expect(frame.reason).toBe("changed");
    }
    const sent = JSON.stringify(owner.frames);
    expect(sent).not.toContain(CANARY);
    for (const word of ["failed", "AGENT_FAILED", "gate", "2026", "builder", "ask"]) expect(sent).not.toContain(word);
  });
});

describe("coalescing", () => {
  it("sends at most two invalidations of a run for a burst of 100 changes inside a second", async () => {
    const h = setup();
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    const burst = Array.from({ length: 100 }, (_, index) =>
      index % 2 ? stepStarted("run-a") : event("run.resumed", "run-a"),
    );
    // Spread over 990 ms of the daemon's clock.
    for (const one of burst) {
      await h.emit(one);
      await h.clock.advance(10);
    }
    await h.clock.advance(10_000);
    for (const collection of ["runs", "attention"] as const) {
      const frames = of(owner.frames, collection, "run-a");
      expect(frames.length, collection).toBeGreaterThanOrEqual(1);
      expect(frames.length, collection).toBeLessThanOrEqual(2);
    }
    for (const collection of ["overview", "agents"] as const) {
      expect(of(owner.frames, collection).length, collection).toBeGreaterThanOrEqual(1);
      expect(of(owner.frames, collection).length, collection).toBeLessThanOrEqual(2);
    }
    // The last frame of the run says where the run got to.
    expect(of(owner.frames, "runs", "run-a").at(-1)!.seq).toBe(burst.at(-1)!.seq);
    // And the check ran for what was held and sent, not once a change: two releases of two
    // notifications, each checked when it was first held and again before its frame.
    expect(h.checks.length).toBeLessThanOrEqual(8);
  });

  it("sends the same two when the 100 changes arrive in one turn of the loop", async () => {
    const h = setup();
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    const burst = Array.from({ length: 100 }, () => runStarted("run-a"));
    await h.emit(...burst);
    expect(of(owner.frames, "runs", "run-a")).toEqual([
      { collection: "runs", runId: "run-a", seq: burst[0]!.seq, reason: "changed" },
    ]);
    await h.clock.advance(999);
    expect(of(owner.frames, "runs", "run-a")).toHaveLength(1);
    await h.clock.advance(1);
    expect(of(owner.frames, "runs", "run-a")).toEqual([
      { collection: "runs", runId: "run-a", seq: burst[0]!.seq, reason: "changed" },
      { collection: "runs", runId: "run-a", seq: burst.at(-1)!.seq, reason: "changed" },
    ]);
    await h.clock.advance(60_000);
    expect(of(owner.frames, "runs", "run-a")).toHaveLength(2);
    expect(of(owner.frames, "overview")).toHaveLength(2);
  });

  it("holds a whole collection to one a second however many runs name it", async () => {
    const h = setup();
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    for (let index = 0; index < 20; index += 1) {
      await h.emit(runStarted(`run-${index}`));
      await h.clock.advance(40);
    }
    // 20 runs in 800 ms: each run is named at once, the overview once and then once more.
    expect(of(owner.frames, "runs")).toHaveLength(20);
    expect(of(owner.frames, "overview")).toHaveLength(1);
    await h.clock.advance(10_000);
    expect(of(owner.frames, "overview")).toHaveLength(2);
  });

  it("does not delay one run for another", async () => {
    const h = setup();
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    await h.emit(runStarted("run-a"));
    await h.clock.advance(100);
    await h.emit(runStarted("run-b"));
    expect(of(owner.frames, "runs").map((frame) => frame.runId)).toEqual(["run-a", "run-b"]);
  });
});

describe("the caller is read again before every frame", () => {
  it("sends nothing more once the credential is gone, held frames included", async () => {
    const h = setup();
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    await h.emit(runStarted("run-a"));
    const before = owner.frames.length;
    expect(before).toBeGreaterThan(0);
    // A second change is held for the interval; the credential is revoked while it waits.
    await h.emit(runStarted("run-a"));
    owner.state.principal = undefined;
    await h.clock.advance(10_000);
    expect(owner.frames).toHaveLength(before);
    expect(owner.watch.closed).toBe(true);
    // It ended without a frame: the transport closes a revoked credential's connection itself.
    expect(owner.ended).toEqual([]);
    expect(h.hub.size).toBe(0);
    await h.emit(runStarted("run-b"));
    expect(owner.frames).toHaveLength(before);
  });

  it("reads the credential for each frame it sends", async () => {
    const h = setup();
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    await h.emit(runStarted("run-a"));
    expect(owner.frames).toHaveLength(3);
    // Before the check and after it, and again for the overview.
    expect(owner.state.reads).toBeGreaterThanOrEqual(3);
  });

  it("withholds a frame when the credential lapses while its check is waiting", async () => {
    const h = setup();
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    for (const listener of [...h.listeners.events]) listener(runStarted("run-a"));
    // The check is in flight.
    owner.state.principal = undefined;
    await settle();
    await h.clock.advance(5000);
    expect(owner.frames).toEqual([]);
    expect(owner.watch.closed).toBe(true);
  });

  const grantChanges: [how: string, permissions: Permission[], scope: ResourceScope][] = [
    ["narrowed", ["runs.read"], PRESETS.owner.scope],
    ["widened", [...PRESETS.owner.permissions, "host.telemetry.read"], PRESETS.owner.scope],
    ["re-scoped", [...PRESETS.owner.permissions], { workflows: ["only"], runs: "owned" }],
  ];
  it.each(grantChanges)(
    "ends the watch with one session invalidation when the grant is %s",
    async (_how, permissions, scope) => {
      const h = setup();
      const before = who(
        "owner",
        [...PRESETS.owner.permissions].filter((p) => p !== "host.telemetry.read"),
      );
      const owner = h.watcher(before);
      await h.emit(runStarted("run-a"));
      owner.frames.length = 0;
      owner.state.principal = who("owner", permissions, scope);
      await h.clock.advance(5000);
      await h.emit(runStarted("run-b"));
      // Nothing of run-b, under either grant: the one frame says the watch is over.
      expect(owner.frames).toEqual([{ collection: "session", reason: "grant-changed" }]);
      expect(owner.ended).toEqual(["grant-changed"]);
      expect(owner.watch.closed).toBe(true);
      await h.emit(runStarted("run-c"));
      await h.clock.advance(5000);
      expect(owner.frames).toHaveLength(1);
    },
  );

  it("ends a held frame's watch too: a narrowed grant never sees what was held under the wider one", async () => {
    const h = setup();
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    await h.emit(runStarted("run-a"), runStarted("run-a"));
    owner.frames.length = 0;
    owner.state.principal = who("owner", ["config.read"]);
    await h.clock.advance(5000);
    expect(owner.frames).toEqual([{ collection: "session", reason: "grant-changed" }]);
  });

  it("ends an idle watch when its transport asks, with no change to send", async () => {
    const h = setup();
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    expect(owner.watch.check()).toBe(true);
    expect(owner.frames).toEqual([]);
    owner.state.principal = who("owner", ["runs.read"]);
    expect(owner.watch.check()).toBe(false);
    expect(owner.frames).toEqual([{ collection: "session", reason: "grant-changed" }]);
    expect(owner.ended).toEqual(["grant-changed"]);
    expect(owner.watch.check()).toBe(false);

    const gone = h.watcher(who("viewer", ["runs.read"]));
    gone.state.principal = undefined;
    expect(gone.watch.check()).toBe(false);
    expect(gone.frames).toEqual([]);
    expect(gone.watch.closed).toBe(true);
  });

  it("ends the watch when another principal answers for the credential", async () => {
    const h = setup();
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    owner.state.principal = { ...who("owner", PRESETS.owner.permissions), id: "someone-else" };
    await h.emit(runStarted("run-a"));
    expect(owner.frames).toEqual([{ collection: "session", reason: "grant-changed" }]);
  });
});

describe("what is bounded", () => {
  it("ends a watch that would hold changes for more runs than it may, and says so", async () => {
    const h = setup({ maxPendingRuns: 8 });
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    await h.emit(...Array.from({ length: 9 }, (_, index) => runStarted(`run-${index}`)));
    await h.clock.advance(5000);
    expect(owner.frames.at(-1)).toEqual({ collection: "session", reason: "overflow" });
    expect(owner.frames.filter((frame) => frame.collection === "session")).toHaveLength(1);
    expect(owner.ended).toEqual(["overflow"]);
    expect(owner.watch.closed).toBe(true);
    expect(h.hub.size).toBe(0);
  });

  it("reads the caller before the overflow frame, as before any other", async () => {
    const h = setup({ maxPendingRuns: 2 });
    const gone = h.watcher(who("gone", PRESETS.owner.permissions));
    const narrowed = h.watcher(who("narrowed", PRESETS.owner.permissions));
    await h.emit(runStarted("run-0"), runStarted("run-1"));
    gone.frames.length = 0;
    narrowed.frames.length = 0;
    gone.state.principal = undefined;
    narrowed.state.principal = who("narrowed", ["runs.read"]);
    await h.emit(runStarted("run-2"));
    // Neither is told that it overflowed: one is no longer a caller, the other's grants moved.
    expect(gone.frames).toEqual([]);
    expect(gone.ended).toEqual([]);
    expect(narrowed.frames).toEqual([{ collection: "session", reason: "grant-changed" }]);
    expect(narrowed.ended).toEqual(["grant-changed"]);
  });

  it("holds as many runs as its limit across an interval, and frees them when it passes", async () => {
    const h = setup({ maxPendingRuns: 8 });
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    for (let round = 0; round < 5; round += 1) {
      await h.emit(...Array.from({ length: 8 }, (_, index) => runStarted(`run-${round}-${index}`)));
      await h.clock.advance(1000);
    }
    expect(owner.watch.closed).toBe(false);
    expect(of(owner.frames, "runs")).toHaveLength(40);
  });

  it("ends the watch of a connection that has stopped reading, with one last frame", async () => {
    const h = setup();
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    await h.emit(runStarted("run-a"));
    owner.frames.length = 0;
    owner.state.congested = true;
    await h.clock.advance(5000);
    await h.emit(runStarted("run-b"), runStarted("run-c"));
    await h.clock.advance(5000);
    expect(owner.frames).toEqual([{ collection: "session", reason: "overflow" }]);
    expect(owner.ended).toEqual(["overflow"]);
    expect(h.hub.size).toBe(0);
  });

  it("refuses a watcher past the daemon's limit or the credential's, and takes one when another closes", async () => {
    const h = setup({ maxWatchers: 3, maxPerCredential: 2 });
    const first = h.watcher(who("alice", ["runs.read"]));
    const second = h.watcher(who("alice", ["runs.read"]));
    expect(first.opened.ok && second.opened.ok).toBe(true);
    expect(h.watcher(who("alice", ["runs.read"])).opened).toEqual({ ok: false, limit: "credential" });
    expect(h.watcher(who("bob", ["runs.read"])).opened.ok).toBe(true);
    expect(h.watcher(who("carol", ["runs.read"])).opened).toEqual({ ok: false, limit: "daemon" });
    expect(h.hub.size).toBe(3);
    first.watch.close();
    first.watch.close();
    expect(h.hub.size).toBe(2);
    expect(h.watcher(who("carol", ["runs.read"])).opened.ok).toBe(true);
  });

  it("ships the limits the design names", () => {
    expect(DASHBOARD_WATCH_LIMITS).toEqual({
      maxWatchers: 128,
      maxPerCredential: 16,
      maxPendingRuns: 256,
      maxIntakeRuns: 4096,
      intervalMs: 1000,
    });
    expect(setup().hub.describe()).toEqual({
      collections: ["overview", "runs", "attention", "agents", "session"],
      intervalMs: 1000,
    });
  });
});

/**
 * A synthetic daemon with two tenants. `alice` reads her own runs (`alice-*`); every other run,
 * the agent registry and every lapsed ask are outside what her reads show. What happens out there
 * must not change one frame of her watch, when it is sent, or whether the watch goes on.
 */
describe("a change the caller may not see changes nothing about its watch", () => {
  const restricted = () => who("alice", ["runs.read"], { workflows: "*", runs: "owned" });
  /** Alice's own work over three seconds: two runs, a burst, a held frame, a quiet stretch. */
  const own: [at: number, change: () => OrreryEvent][] = [
    [0, () => runStarted("alice-1")],
    [40, () => stepStarted("alice-1")],
    [300, () => runStarted("alice-2")],
    [320, () => event("run.resumed", "alice-1")],
    [1500, () => stepStarted("alice-2")],
    [2600, () => runStarted("alice-1")],
  ];
  /**
   * Play Alice's work, with `between` run before each of her changes and after the last. The
   * event positions are the same in every play, so two plays can be compared frame for frame.
   */
  async function play(h: ReturnType<typeof setup>, between: (step: number) => Promise<void>) {
    h.visible.set("alice", new Set(["alice-1", "alice-2"]));
    const alice = h.watcher(restricted());
    let at = 0;
    for (const [index, [when, change]] of own.entries()) {
      await between(index);
      await h.clock.advance(when - at);
      at = when;
      seq = 1000 + index;
      await h.emit(change());
    }
    await between(own.length);
    await h.clock.advance(10_000);
    return alice;
  }
  const trace = (watcher: ReturnType<ReturnType<typeof setup>["watcher"]>) => ({
    frames: watcher.frames.map((frame, index) => [watcher.sentAt[index], frame]),
    ended: watcher.ended,
    closed: watcher.watch.closed,
    credentialReads: watcher.state.reads,
  });

  it("sends the same frames at the same times, and reads the caller as often, whatever else the daemon does", async () => {
    const quiet = setup();
    const alone = await play(quiet, async () => {});

    // The same daemon, busy: before each of Alice's changes, and after the last, other runs change
    // at once, twice as many as the daemon's intake holds and 32 times what one watcher may; the
    // agent registry moves; and asks lapse on runs she cannot see.
    const busy = setup();
    const withOthers = await play(busy, async (step) => {
      const hidden = Array.from({ length: 2 * DASHBOARD_WATCH_LIMITS.maxIntakeRuns }, (_, index) =>
        index % 2 ? runStarted(`other-${step}-${index}`) : stepStarted(`other-${step}-${index}`),
      );
      await busy.emit(...hidden);
      await busy.agentChanged();
      await busy.liveLapsed(`other-${step}-0`);
    });
    // The intake did fill, each time.
    expect(busy.hub.unheard).toBeGreaterThanOrEqual(own.length * DASHBOARD_WATCH_LIMITS.maxIntakeRuns);

    expect(trace(alone).frames.length).toBeGreaterThan(6);
    expect(trace(withOthers)).toEqual(trace(alone));
    expect(withOthers.watch.closed).toBe(false);
    expect(withOthers.ended).toEqual([]);
    // No frame names anything of the other tenant's, and none says the watch was under pressure.
    const sent = JSON.stringify(withOthers.frames);
    expect(sent).not.toContain("other-");
    expect(sent).not.toContain("session");
    expect(sent).not.toContain("overflow");
    expect(of(withOthers.frames, "agents").length).toBe(of(alone.frames, "agents").length);
    // The busy daemon did put the hidden changes it held to her check: that is all they cost her.
    expect(busy.checks.filter((check) => check.principal === "alice").length).toBeGreaterThan(
      own.length * DASHBOARD_WATCH_LIMITS.maxIntakeRuns,
    );
    // And it left no timer behind for work she was never sent.
    expect(busy.clock.timers.size).toBe(0);
  });

  it("leaves a watch that may see none of it untouched: no frame, no end, no read of its caller, no timer", async () => {
    const h = setup({ maxPendingRuns: 8 });
    h.visible.set("alice", new Set());
    const alice = h.watcher(restricted());
    const config = h.watcher(who("config", ["config.read"]));
    for (let round = 0; round < 3; round += 1) {
      await h.emit(...Array.from({ length: 100 }, (_, index) => runStarted(`other-${round}-${index}`)));
      await h.agentChanged();
      await h.liveLapsed(`other-${round}-0`);
      expect(h.clock.timers.size).toBe(0);
      await h.clock.advance(400);
    }
    await h.clock.advance(60_000);
    for (const watcher of [alice, config]) {
      expect(watcher.frames).toEqual([]);
      expect(watcher.ended).toEqual([]);
      expect(watcher.watch.closed).toBe(false);
      expect(watcher.state.reads).toBe(0);
    }
    expect(h.hub.size).toBe(2);
    // Each was asked, as itself, and that is all.
    expect(h.checks.some((check) => check.principal === "alice")).toBe(true);
    expect(h.checks.some((check) => check.principal === "config")).toBe(true);
  });

  it("does not let hidden changes take room: a full interval of the caller's own runs still fits after them", async () => {
    const h = setup({ maxPendingRuns: 8 });
    const mine = Array.from({ length: 8 }, (_, index) => `alice-${index}`);
    h.visible.set("alice", new Set(mine));
    const alice = h.watcher(restricted());
    await h.emit(...Array.from({ length: 200 }, (_, index) => runStarted(`other-${index}`)));
    await h.emit(...mine.map((runId) => runStarted(runId)));
    await h.emit(...Array.from({ length: 200 }, (_, index) => stepStarted(`other-${index}`)));
    await h.clock.advance(5000);
    expect(alice.watch.closed).toBe(false);
    expect(alice.ended).toEqual([]);
    expect(of(alice.frames, "runs").map((frame) => frame.runId)).toEqual(mine);
    expect(of(alice.frames, "session")).toEqual([]);
  });

  it("still bounds what the caller may see: one more of its own runs than it may hold ends its watch, and only its", async () => {
    const h = setup({ maxPendingRuns: 8 });
    const mine = Array.from({ length: 9 }, (_, index) => `alice-${index}`);
    h.visible.set("alice", new Set(mine));
    h.visible.set("bob", new Set(["bob-1"]));
    const alice = h.watcher(restricted());
    const bob = h.watcher(who("bob", ["runs.read"], { workflows: "*", runs: "owned" }));
    await h.emit(...Array.from({ length: 200 }, (_, index) => runStarted(`other-${index}`)));
    expect(alice.watch.closed).toBe(false);
    await h.emit(...mine.map((runId) => runStarted(runId)));
    await h.clock.advance(5000);
    // Eight of her runs were held and announced; the ninth had no room.
    expect(of(alice.frames, "runs").map((frame) => frame.runId)).toEqual(mine.slice(0, 8));
    expect(alice.frames.at(-1)).toEqual({ collection: "session", reason: "overflow" });
    expect(of(alice.frames, "session")).toHaveLength(1);
    expect(alice.ended).toEqual(["overflow"]);
    expect(alice.watch.closed).toBe(true);
    // Her overflow is hers alone: the tenant beside her saw nothing of it.
    expect(bob.frames).toEqual([]);
    expect(bob.ended).toEqual([]);
    expect(bob.watch.closed).toBe(false);
    await h.emit(runStarted("bob-1"));
    expect(of(bob.frames, "runs", "bob-1")).toHaveLength(1);
  });

  it("is held to the grants it was opened with: a hidden change is no reason to read a caller whose grants have moved", async () => {
    const h = setup();
    const config = h.watcher(who("config", ["config.read"]));
    // Widened since: the next thing that reads the caller ends the watch. A run it could not
    // hear of when it opened is not that thing.
    config.state.principal = who("config", ["config.read", "runs.read"]);
    await h.emit(runStarted("run-a"));
    await h.clock.advance(5000);
    expect(config.frames).toEqual([]);
    expect(config.state.reads).toBe(0);
    expect(config.watch.closed).toBe(false);
    // The transport's own revalidation is.
    expect(config.watch.check()).toBe(false);
    expect(config.frames).toEqual([{ collection: "session", reason: "grant-changed" }]);
  });

  it("puts a run the daemon's intake has no room for to nobody, whoever may see it: no frame, no overflow, no watch ended", async () => {
    const h = setup({ maxIntakeRuns: 4 });
    h.visible.set("alice", new Set(["alice-1"]));
    const alice = h.watcher(restricted());
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    // Ten runs in one turn: the first is being checked, four wait, and five find no room. The
    // last of the five is one Alice may see, and it is passed over like the rest.
    const runs = [...Array.from({ length: 9 }, (_, index) => `other-${index}`), "alice-1"];
    await h.emit(...runs.map((runId) => runStarted(runId)));
    await h.clock.advance(5000);
    expect(h.hub.unheard).toBe(5);
    expect(of(owner.frames, "runs").map((frame) => frame.runId)).toEqual(runs.slice(0, 5));
    for (const watcher of [alice, owner]) {
      expect(of(watcher.frames, "session")).toEqual([]);
      expect(watcher.ended).toEqual([]);
      expect(watcher.watch.closed).toBe(false);
    }
    expect(alice.frames).toEqual([]);
    expect(alice.state.reads).toBe(0);
    // The agent registry is one entry and is never the one without room.
    for (const listener of [...h.listeners.events]) for (const runId of runs) listener(stepStarted(runId));
    await h.agentChanged();
    await h.clock.advance(5000);
    expect(of(owner.frames, "agents").length).toBeGreaterThan(0);
    // And what comes after the intake has emptied is announced as ever.
    await h.emit(runStarted("alice-1"));
    expect(of(alice.frames, "runs", "alice-1")).toHaveLength(1);
    expect(of(owner.frames, "runs", "alice-1")).toHaveLength(1);
  });
});

describe("a transport that reaches only some reads", () => {
  it("is sent the collections it can reread and no other, with a run named only where a collection it reads takes one", async () => {
    const h = setup();
    const owner = who("owner", PRESETS.owner.permissions);
    const overview = h.watcher(owner, ["overview", "session"]);
    const lists = h.watcher(owner, ["overview", "runs"]);
    const all = h.watcher(owner);
    await h.emit(runStarted("run-a"), stepStarted("run-a"));
    await h.agentChanged();
    await h.liveLapsed("run-b");
    await h.clock.advance(5000);
    expect(new Set(all.frames.map((frame) => frame.collection))).toEqual(
      new Set(["overview", "runs", "attention", "agents"]),
    );
    expect(new Set(lists.frames.map((frame) => frame.collection))).toEqual(new Set(["overview", "runs"]));
    expect(of(lists.frames, "runs").every((frame) => frame.runId === "run-a")).toBe(true);
    expect(overview.frames).toEqual([
      { collection: "overview", reason: "changed" },
      { collection: "overview", reason: "changed" },
    ]);
    // Coalesced like any whole collection: the same overview frames the unfiltered watcher got.
    expect(overview.frames).toEqual(of(all.frames, "overview"));
  });

  it("holds nothing by run for a caller that rereads no collection by run, so no number of runs ends its watch", async () => {
    const h = setup({ maxPendingRuns: 8 });
    const owner = who("owner", PRESETS.owner.permissions);
    const overview = h.watcher(owner, ["overview", "session"]);
    const all = h.watcher(owner);
    for (let round = 0; round < 3; round += 1) {
      await h.emit(...Array.from({ length: 100 }, (_, index) => runStarted(`run-${round}-${index}`)));
      await h.clock.advance(1000);
    }
    expect(all.ended).toEqual(["overflow"]);
    expect(overview.ended).toEqual([]);
    expect(overview.watch.closed).toBe(false);
    expect(of(overview.frames, "session")).toEqual([]);
    expect(overview.frames.every((frame) => frame.collection === "overview" && frame.runId === undefined)).toBe(true);
    // At most two a second, however many runs: the first change at once, the rest together.
    expect(overview.frames.length).toBeLessThanOrEqual(6);
    expect(overview.frames.length).toBeGreaterThanOrEqual(3);
    // And it asks no more than it has to: once a collection is due, more changes are not checked.
    expect(h.checks.filter((check) => check.principal === "owner").length).toBeLessThan(100);
  });

  it("does not check, hold or send a change that names nothing it can reread", async () => {
    const h = setup();
    const none = h.watcher(who("owner", PRESETS.owner.permissions), ["session"]);
    const fleet = h.watcher(who("other", PRESETS.owner.permissions), ["fleet"]);
    await h.emit(runStarted("run-a"), stepStarted("run-a"));
    await h.agentChanged();
    await h.liveLapsed("run-a");
    await h.clock.advance(5000);
    for (const watcher of [none, fleet]) {
      expect(watcher.frames).toEqual([]);
      expect(watcher.state.reads).toBe(0);
      expect(watcher.watch.closed).toBe(false);
    }
    expect(h.checks).toEqual([]);
    expect(h.clock.timers.size).toBe(0);
    // Its own ending is still sent, whatever it can reread.
    none.state.principal = who("owner", ["runs.read"]);
    expect(none.watch.check()).toBe(false);
    expect(none.frames).toEqual([{ collection: "session", reason: "grant-changed" }]);
  });

  it("still makes the caller's own check: a run its reads hide moves no collection for it", async () => {
    const h = setup();
    h.visible.set("alice", new Set(["alice-1"]));
    const alice = h.watcher(who("alice", ["runs.read"], { workflows: "*", runs: "owned" }), ["overview", "session"]);
    await h.emit(...Array.from({ length: 300 }, (_, index) => runStarted(`other-${index}`)));
    await h.agentChanged();
    await h.clock.advance(5000);
    expect(alice.frames).toEqual([]);
    expect(alice.state.reads).toBe(0);
    await h.emit(runStarted("alice-1"));
    expect(alice.frames).toEqual([{ collection: "overview", reason: "changed" }]);
    // The caller was read before that frame.
    expect(alice.state.reads).toBeGreaterThan(0);
  });
});

describe("nothing ticks", () => {
  it("listens to a source only while someone watches", async () => {
    const h = setup();
    expect([h.listeners.events.size, h.listeners.agents.size, h.listeners.live.size]).toEqual([0, 0, 0]);
    const one = h.watcher(who("owner", PRESETS.owner.permissions));
    const two = h.watcher(who("viewer", ["runs.read"]));
    expect([h.listeners.events.size, h.listeners.agents.size, h.listeners.live.size]).toEqual([1, 1, 1]);
    one.watch.close();
    expect(h.listeners.events.size).toBe(1);
    two.watch.close();
    expect([h.listeners.events.size, h.listeners.agents.size, h.listeners.live.size]).toEqual([0, 0, 0]);
  });

  it("sets no timer and sends nothing while nothing changes", async () => {
    const h = setup();
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    expect(h.clock.timers.size).toBe(0);
    await h.clock.advance(3_600_000);
    expect(owner.frames).toEqual([]);
    expect(owner.state.reads).toBe(0);
    expect(h.checks).toEqual([]);
    expect(h.clock.timers.size).toBe(0);
  });

  it("leaves no timer behind once a burst has been sent", async () => {
    const h = setup();
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    await h.emit(runStarted("run-a"), runStarted("run-a"), stepStarted("run-b"));
    expect(h.clock.timers.size).toBe(1);
    await h.clock.advance(1000);
    const sent = owner.frames.length;
    expect(h.clock.timers.size).toBe(0);
    await h.clock.advance(3_600_000);
    expect(owner.frames).toHaveLength(sent);
  });

  it("drops what it held, and its timer, when the watch closes or the daemon does", async () => {
    const h = setup();
    const owner = h.watcher(who("owner", PRESETS.owner.permissions));
    await h.emit(runStarted("run-a"), runStarted("run-a"));
    const sent = owner.frames.length;
    owner.watch.close();
    expect(h.clock.timers.size).toBe(0);
    await h.clock.advance(5000);
    expect(owner.frames).toHaveLength(sent);

    const other = h.watcher(who("owner", PRESETS.owner.permissions));
    await h.emit(runStarted("run-a"), runStarted("run-a"));
    h.hub.close();
    expect(other.watch.closed).toBe(true);
    expect(other.ended).toEqual([]);
    expect(h.clock.timers.size).toBe(0);
    expect(h.listeners.events.size).toBe(0);
    expect(h.watcher(who("owner", PRESETS.owner.permissions)).opened).toEqual({ ok: false, limit: "daemon" });
  });
});

describe("the coalescer the read families share", () => {
  const merged = () => new ChangeCoalescer<number>(1000, 3, (held, next) => Math.max(held, next));

  it("releases a key's first change at once and the rest of the interval together", () => {
    const held = merged();
    expect(held.offer("a", 1, 0)).toBe(true);
    expect(held.take(0)).toEqual([["a", 1]]);
    for (let at = 1; at < 1000; at += 100) expect(held.offer("a", at, at)).toBe(true);
    expect(held.take(999)).toEqual([]);
    expect(held.nextDue()).toBe(1000);
    expect(held.take(1000)).toEqual([["a", 901]]);
    expect(held.nextDue()).toBeUndefined();
  });

  it("is due at once again after a quiet interval", () => {
    const held = merged();
    held.offer("a", 1, 0);
    held.take(0);
    held.offer("a", 2, 5000);
    expect(held.take(5000)).toEqual([["a", 2]]);
  });

  it("refuses a new key when it is full, keeps merging the ones it holds, and frees a key after its interval", () => {
    const held = merged();
    for (const key of ["a", "b", "c"]) expect(held.offer(key, 1, 0)).toBe(true);
    expect(held.offer("d", 1, 0)).toBe(false);
    expect(held.offer("a", 7, 0)).toBe(true);
    expect(held.size).toBe(3);
    expect(held.take(0)).toEqual([
      ["a", 7],
      ["b", 1],
      ["c", 1],
    ]);
    // Released keys are still remembered for their interval: they count.
    expect(held.offer("d", 1, 500)).toBe(false);
    expect(held.offer("a", 8, 500)).toBe(true);
    expect(held.offer("d", 1, 1000)).toBe(true);
    held.clear();
    expect([held.size, held.nextDue()]).toEqual([0, undefined]);
  });
});
