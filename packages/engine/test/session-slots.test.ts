/** Agent session slots (#873): optional caps per daemon, agent and host, taken at session open. */
import { describe, expect, it, vi } from "vitest";
import {
  AgentRegistry,
  LocalHost,
  withStartupTermination,
  type AgentSession,
  type OpenSessionOptions,
} from "@orrery/agents";
import {
  AgentSpecSchema,
  OrreryError,
  parseOrreryConfig,
  parseWorkflow,
  reduceRun,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  type OrreryEvent,
} from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, SessionSlots, type SessionSlotCaps } from "@orrery/engine";
import { memoryStores } from "@orrery/store";

// ------------------------------------------------------------------ the queue on its own

const request = (agentId: string, hostId: string, caps: SessionSlotCaps, extra: object = {}) => ({
  agentId,
  hostId,
  caps: () => caps,
  ...extra,
});
const settled = () => new Promise((r) => setTimeout(r, 0));
async function until(check: () => boolean, ms = 5_000): Promise<void> {
  const end = Date.now() + ms;
  while (!check()) {
    if (Date.now() > end) throw new Error("condition not met in time");
    await new Promise((r) => setTimeout(r, 5));
  }
}

describe("SessionSlots", () => {
  it("is unlimited when no cap is set, and still counts what is open", () => {
    const slots = new SessionSlots();
    const held = Array.from({ length: 50 }, () => slots.tryAcquire(request("a", "local", {})));
    expect(held.every(Boolean)).toBe(true);
    expect(slots.view()).toEqual({
      limits: { agents: {}, hosts: {} },
      inUse: { total: 50, agents: { a: 50 }, hosts: { local: 50 }, remotes: {} },
      queued: 0,
      teardownUnconfirmed: 0,
    });
    for (const slot of held) slot!.release();
    expect(slots.view().inUse).toEqual({ total: 0, agents: {}, hosts: {}, remotes: {} });
  });

  it("queues at a full cap, says which, and grants on release", async () => {
    const slots = new SessionSlots();
    const caps = { host: 2 };
    const first = slots.tryAcquire(request("a", "box-b", caps))!;
    slots.tryAcquire(request("a", "box-b", caps))!;
    const reasons: string[] = [];
    let granted = false;
    const third = slots.acquire(request("a", "box-b", caps, { onWait: (r: string) => void reasons.push(r) }));
    void third.then(() => (granted = true));
    await settled();
    expect(granted).toBe(false);
    expect(reasons).toEqual(["waiting for an agent slot: 2 of 2 in use on host box-b"]);
    expect(slots.view().queued).toBe(1);
    first.release();
    first.release(); // idempotent: a second release must not free a second slot
    await third;
    expect(slots.view()).toMatchObject({ inUse: { total: 2 }, queued: 0 });
  });

  it("applies every cap a request is subject to, and names the one that is full", async () => {
    const slots = new SessionSlots();
    const capped = { daemon: 3, agent: 1, host: 2 };
    const free = { daemon: 3, host: 2 };
    expect(slots.tryAcquire(request("a", "h1", capped))).toBeDefined();
    // Agent `a` is at its cap of 1, though the host and the daemon have room.
    expect(slots.tryAcquire(request("a", "h1", capped))).toBeUndefined();
    expect(slots.tryAcquire(request("b", "h1", free))).toBeDefined();
    // Host h1 is now full for `b` as well.
    expect(slots.tryAcquire(request("b", "h1", free))).toBeUndefined();
    expect(slots.tryAcquire(request("b", "h2", free))).toBeDefined();
    const caps = free;
    // Three open: the daemon is full for anyone.
    const reasons: string[] = [];
    void slots.acquire(request("c", "h3", caps, { onWait: (r: string) => void reasons.push(r) }));
    await settled();
    expect(reasons).toEqual(["waiting for an agent slot: 3 of 3 in use on this daemon"]);
  });

  it("does not let a newcomer overtake a queued step for the same cap, but lets unrelated caps go", async () => {
    const slots = new SessionSlots();
    const held = slots.tryAcquire(request("a", "h1", { host: 1 }))!;
    const order: string[] = [];
    void slots.acquire(request("a", "h1", { host: 1 })).then((s) => (order.push("queued"), s.release()));
    await settled();
    // h1 is full and a step is queued for it, so a newcomer for h1 queues too...
    expect(slots.tryAcquire(request("b", "h1", { host: 1 }))).toBeUndefined();
    // ...while a step bound for another host is not held up.
    expect(slots.tryAcquire(request("b", "h2", { host: 1 }))).toBeDefined();
    held.release();
    await settled();
    expect(order).toEqual(["queued"]);
  });

  it("orders plan steps by priority and everything else by age, merged by age", async () => {
    const slots = new SessionSlots();
    const caps = { daemon: 1 };
    const held = slots.tryAcquire(request("x", "local", caps))!;
    const order: string[] = [];
    const wait = (name: string, priority?: number) =>
      void slots.acquire(request("x", "local", caps, priority === undefined ? {} : { priority })).then((s) => {
        order.push(name);
        s.release();
      });
    wait("plan-low", 1); // oldest
    wait("adhoc-1");
    wait("plan-high", 9);
    wait("adhoc-2");
    await settled();
    held.release();
    await settled();
    await settled();
    // The oldest waiter is a plan step, so the plan side goes first and its *best* step goes;
    // the plan side's oldest is still older than adhoc-1, so it goes again; then age.
    expect(order).toEqual(["plan-high", "plan-low", "adhoc-1", "adhoc-2"]);
  });

  it("releases a waiter on abort without ever holding a slot", async () => {
    const slots = new SessionSlots();
    const held = slots.tryAcquire(request("a", "local", { daemon: 1 }))!;
    const abort = new AbortController();
    const waiting = slots.acquire(request("a", "local", { daemon: 1 }, { signal: abort.signal }));
    await settled();
    expect(slots.view().queued).toBe(1);
    abort.abort();
    await expect(waiting).rejects.toMatchObject({ code: "CANCELLED" });
    expect(slots.view()).toMatchObject({ inUse: { total: 1 }, queued: 0 });
    held.release();
    expect(slots.view().inUse.total).toBe(0);
  });

  it("counts sessions per remote daemon against that remote's cap, apart from other remotes (#884)", async () => {
    const slots = new SessionSlots();
    const capped = (remoteId: string) => request("r", "local", { remote: 2 }, { remoteId });
    const held = [slots.tryAcquire(capped("box-a")), slots.tryAcquire(capped("box-a"))];
    expect(held.every(Boolean)).toBe(true);
    expect(slots.tryAcquire(capped("box-a"))).toBeUndefined();
    // Another remote, and a session to no remote, are not held up by box-a's cap.
    expect(slots.tryAcquire(capped("box-b"))).toBeDefined();
    expect(slots.tryAcquire(request("r", "local", { remote: 2 }))).toBeDefined();
    const reasons: string[] = [];
    let granted = false;
    void slots
      .acquire({ ...capped("box-a"), onWait: (r: string) => void reasons.push(r) })
      .then(() => (granted = true));
    await settled();
    expect(reasons).toEqual(["waiting for an agent slot: 2 of 2 in use on remote box-a (its limits.maxAgentSessions)"]);
    held[0]!.release();
    await settled();
    expect(granted).toBe(true);
  });

  it("re-reads caps, so a cap raised while steps wait lets them go on the next pump", async () => {
    const slots = new SessionSlots();
    let cap = 1;
    const caps = () => ({ daemon: cap });
    slots.tryAcquire({ agentId: "a", hostId: "local", caps })!;
    let granted = false;
    void slots.acquire({ agentId: "a", hostId: "local", caps }).then(() => (granted = true));
    await settled();
    expect(granted).toBe(false);
    cap = 2;
    slots.pump();
    await settled();
    expect(granted).toBe(true);
  });
});

// ------------------------------------------------------------------ through the orchestrator

interface Fake {
  orchestrator: Orchestrator;
  stores: ReturnType<typeof memoryStores>;
  bump: (agentId: string, hostId: string, d: number) => void;
  peak: { total: number; byAgent: Record<string, number>; byHost: Record<string, number> };
  opened: string[];
  /** The agent spec each session was opened with, in order. */
  specs: OpenSessionOptions["agent"][];
  /** Every open the factory was asked for, failed ones included: its profile and origin pool. */
  attempts: { profile: string | undefined; pool: string | undefined }[];
  /**
   * The member each delegated turn admitted new work on, as the delegating session does: it
   * asks `origin.checkPick` (a fresh pool pick only) right before, and admits nothing if it throws.
   */
  admitted: string[];
}

/** One single-step workflow per agent, `one-<agent>`, plus any extra workflow a test brings. */
function workflows(extra: string | string[] | undefined, agentIds: string[]): WorkflowRegistry {
  const registry = new WorkflowRegistry();
  for (const id of agentIds)
    registry.register(
      parseWorkflow(`
id: one-${id}
name: one-${id}
start: work
nodes:
  work: { type: agent, agent: ${id}, prompt: "go" }
  done: { type: end }
edges: [{ from: work, to: done }]
`),
    );
  for (const w of extra === undefined ? [] : [extra].flat()) registry.register(parseWorkflow(w));
  return registry;
}

function fake(opts: {
  agents: object[];
  hosts?: { id: string; maxSessions?: number }[];
  maxAgentSessions?: number;
  agentSlotWaitMs?: number;
  remoteSessionCap?: (remoteId: string) => number | undefined;
  /** More orchestrator options (pools: `remotePools`, `delegatedMember`). */
  options?: object;
  workflow?: string | string[];
  /** Held open until this resolves; defaults to a short timer so sessions overlap. */
  turn?: (agentId: string) => Promise<void>;
  openFails?: (n: number) => Error | boolean;
  /** Fail an open by what it was opened for (a pool member, #1237), before anything starts. */
  openFailsFor?: (agent: OpenSessionOptions["agent"]) => Error | undefined;
  /** Called at a turn's start, before its admission is checked (a pause before admission). */
  beforeAdmit?: (agent: OpenSessionOptions["agent"]) => void;
  /**
   * How the fake's agent process ends. `cleanupMs`: the process outlives the connection by
   * this long after close (the real session reports `closed` before owned-process cleanup
   * finishes). `closeFails`: close() rejects as a cleanup that did not observe the exit, and
   * the process still exits `cleanupMs` later. `crash`: the connection drops mid-turn by
   * itself and the turn fails, with the process still alive until it is closed.
   */
  process?: {
    cleanupMs?: number;
    closeFails?: boolean;
    crash?: (n: number) => boolean;
    /** The connection drops by itself as the turn ends (the turn itself succeeds). */
    dropAfterTurn?: (agentId: string) => boolean;
    /** `terminated` rejects: the exit can never be observed. */
    exitUnobservable?: boolean;
  };
}): Fake {
  const registry = new AgentRegistry();
  for (const h of opts.hosts ?? [{ id: "local" }]) registry.addHost(new LocalHost({ type: "local", ...h }));
  for (const a of opts.agents) registry.addAgent(AgentSpecSchema.parse({ command: "unused", ...a }));
  const live = { total: 0, byAgent: {} as Record<string, number>, byHost: {} as Record<string, number> };
  const peak = { total: 0, byAgent: {} as Record<string, number>, byHost: {} as Record<string, number> };
  const opened: string[] = [];
  const specs: OpenSessionOptions["agent"][] = [];
  const attempts: { profile: string | undefined; pool: string | undefined }[] = [];
  const admitted: string[] = [];
  let n = 0;
  const bump = (agentId: string, hostId: string, d: number) => {
    live.total += d;
    live.byAgent[agentId] = (live.byAgent[agentId] ?? 0) + d;
    live.byHost[hostId] = (live.byHost[hostId] ?? 0) + d;
    peak.total = Math.max(peak.total, live.total);
    peak.byAgent[agentId] = Math.max(peak.byAgent[agentId] ?? 0, live.byAgent[agentId]);
    peak.byHost[hostId] = Math.max(peak.byHost[hostId] ?? 0, live.byHost[hostId]);
  };
  const stores = memoryStores();
  const orchestrator = new Orchestrator({
    stores,
    logger: silentLogger,
    agents: registry,
    ...(opts.maxAgentSessions === undefined ? {} : { maxAgentSessions: opts.maxAgentSessions }),
    ...(opts.agentSlotWaitMs === undefined ? {} : { agentSlotWaitMs: opts.agentSlotWaitMs }),
    ...(opts.remoteSessionCap ? { remoteSessionCap: opts.remoteSessionCap } : {}),
    ...opts.options,
    workflows: workflows(
      opts.workflow,
      registry.listAgents().map((a) => a.id),
    ),
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    sessionFactory: async (o: OpenSessionOptions & { origin?: { pool?: string; checkPick?: () => void } }) => {
      n++;
      attempts.push({ profile: o.agent.profile, pool: o.origin?.pool });
      const refused = opts.openFailsFor?.(o.agent);
      if (refused) throw refused;
      const fails = opts.openFails?.(n);
      if (fails instanceof Error) throw fails;
      if (fails) throw new OrreryError("AGENT_TRANSPORT", "spawn refused");
      bump(o.agent.id, o.host.id, 1);
      opened.push(o.agent.id);
      specs.push(o.agent);
      let dropConnection!: () => void;
      const closed = new Promise<void>((r) => (dropConnection = r));
      let exit!: () => void;
      let unobservable!: (e: Error) => void;
      const terminated = new Promise<void>((r, j) => {
        exit = r;
        unobservable = j;
      });
      void terminated.then(
        () => bump(o.agent.id, o.host.id, -1),
        () => undefined,
      );
      const cleanupMs = opts.process?.cleanupMs ?? 0;
      const crashes = opts.process?.crash?.(n) ?? false;
      let stopping = false;
      const session: AgentSession = {
        id: `sess_${n}`,
        agentId: o.agent.id,
        hostId: o.host.id,
        cwd: o.cwd,
        acpSessionId: "acp",
        closed,
        terminated,
        configOptions: [],
        setConfigOption: async () => [],
        prompt: async () => {
          if (o.agent.type === "orrery-daemon") {
            opts.beforeAdmit?.(o.agent);
            o.origin?.checkPick?.();
            admitted.push(o.agent.profile!);
          }
          if (crashes) {
            dropConnection();
            throw new OrreryError("AGENT_TRANSPORT", "agent connection closed");
          }
          await (opts.turn ? opts.turn(o.agent.id) : new Promise((r) => setTimeout(r, 15)));
          if (opts.process?.dropAfterTurn?.(o.agent.id)) dropConnection();
          return { stopReason: "end_turn" as const, durationMs: 1 };
        },
        onUpdate: () => () => {},
        cancel: async () => {},
        close: async () => {
          dropConnection();
          if (!stopping) {
            stopping = true;
            if (opts.process?.exitUnobservable) unobservable(new Error("exit unobservable"));
            else setTimeout(exit, cleanupMs);
          }
          if (opts.process?.closeFails) throw new OrreryError("AGENT_TRANSPORT", "agent cleanup incomplete");
          if (cleanupMs === 0 && !opts.process?.exitUnobservable) await terminated;
        },
      };
      return session;
    },
  });
  return { orchestrator, peak, opened, specs, attempts, admitted, stores, bump };
}

const waits = (events: OrreryEvent[]) =>
  events.flatMap((e) => (e.type === "step.waiting" && e.payload.on === "agent-slot" ? [e.payload.detail] : []));

describe("Orchestrator session slots", () => {
  it("changes nothing with no limits configured", async () => {
    const { orchestrator, peak } = fake({ agents: [{ id: "a" }] });
    const runs = await Promise.all(Array.from({ length: 6 }, () => orchestrator.startAndRun({ workflowId: "one-a" })));
    expect(runs.map((r) => r.run.status)).toEqual(Array(6).fill("completed"));
    expect(peak.total).toBe(6);
    for (const r of runs) expect(waits(await orchestrator.events(r.run.id))).toEqual([]);
    expect(orchestrator.sessionSlots.view()).toEqual({
      limits: { agents: {}, hosts: {} },
      inUse: { total: 0, agents: {}, hosts: {}, remotes: {} },
      queued: 0,
      teardownUnconfirmed: 0,
    });
  });

  it("never exceeds the daemon cap, and a waiting step says why", async () => {
    const { orchestrator, peak } = fake({ agents: [{ id: "a" }], maxAgentSessions: 2 });
    const runs = await Promise.all(Array.from({ length: 6 }, () => orchestrator.startAndRun({ workflowId: "one-a" })));
    expect(runs.map((r) => r.run.status)).toEqual(Array(6).fill("completed"));
    expect(peak.total).toBe(2);
    const reasons = (await Promise.all(runs.map((r) => orchestrator.events(r.run.id)))).flatMap(waits);
    expect(reasons.length).toBeGreaterThan(0);
    expect(new Set(reasons)).toEqual(new Set(["waiting for an agent slot: 2 of 2 in use on this daemon"]));
    expect(orchestrator.sessionSlots.view()).toMatchObject({ limits: { maxAgentSessions: 2 }, inUse: { total: 0 } });
  });

  it("never opens more delegated sessions to a remote than its cap; an uncapped remote is unlimited (#884)", async () => {
    const delegating = { type: "orrery-daemon", command: "", workflow: "remote-task" };
    const caps: Record<string, number | undefined> = { "box-a": 2, "box-b": undefined };
    const { orchestrator, peak } = fake({
      agents: [
        { id: "to-a", profile: "box-a", ...delegating },
        { id: "to-b", profile: "box-b", ...delegating },
      ],
      remoteSessionCap: (id) => caps[id],
    });
    const fanOut = (workflowId: string) =>
      Promise.all(Array.from({ length: 5 }, () => orchestrator.startAndRun({ workflowId })));
    const capped = await fanOut("one-to-a");
    expect(capped.map((r) => r.run.status)).toEqual(Array(5).fill("completed"));
    expect(peak.byAgent["to-a"]).toBe(2);
    const reasons = (await Promise.all(capped.map((r) => orchestrator.events(r.run.id)))).flatMap(waits);
    expect(reasons.length).toBeGreaterThan(0);
    expect(new Set(reasons)).toEqual(
      new Set(["waiting for an agent slot: 2 of 2 in use on remote box-a (its limits.maxAgentSessions)"]),
    );
    const open = await fanOut("one-to-b");
    expect(open.map((r) => r.run.status)).toEqual(Array(5).fill("completed"));
    expect(peak.byAgent["to-b"]).toBe(5);
  });

  it("keeps a queued delegated step on the remote its run is bound to when the agent is repointed (#884)", async () => {
    const delegating = { type: "orrery-daemon", command: "", workflow: "remote-task" };
    const caps: Record<string, number | undefined> = { "box-a": 1, "box-b": undefined };
    let releaseFirst!: () => void;
    const first = new Promise<void>((r) => (releaseFirst = r));
    let turns = 0;
    const { orchestrator, peak } = fake({
      agents: [{ id: "to-a", profile: "box-a", ...delegating }],
      remoteSessionCap: (id) => caps[id],
      turn: () => (++turns === 1 ? first : Promise.resolve()),
    });
    const holding = orchestrator.startAndRun({ workflowId: "one-to-a" });
    await until(() => orchestrator.sessionSlots.view().inUse.total === 1);
    const queued = orchestrator.startAndRun({ workflowId: "one-to-a" });
    await until(() => orchestrator.sessionSlots.view().queued === 1);
    // A config apply repoints the agent at uncapped box-b: the queued step's run still goes to
    // box-a, so it is still counted against, and waits for, box-a's cap.
    orchestrator.agents.addAgent(
      AgentSpecSchema.parse({ id: "to-a", profile: "box-b", ...delegating, command: "unused" }),
    );
    orchestrator.sessionSlots.pump();
    await settled();
    expect(orchestrator.sessionSlots.view()).toMatchObject({ queued: 1, inUse: { total: 1 } });
    releaseFirst();
    expect((await holding).run.status).toBe("completed");
    expect((await queued).run.status).toBe("completed");
    expect(peak.byAgent["to-a"]).toBe(1);
  });

  it("holds mixed daemon, agent and host caps at once", async () => {
    const { orchestrator, peak } = fake({
      hosts: [{ id: "local" }, { id: "box-b", maxSessions: 2 }],
      agents: [{ id: "a", maxSessions: 1 }, { id: "b", hostId: "box-b" }, { id: "c", hostId: "box-b" }, { id: "d" }],
      maxAgentSessions: 4,
    });
    const agents = ["a", "a", "a", "b", "b", "c", "c", "d", "d", "d"];
    const runs = await Promise.all(agents.map((agent) => orchestrator.startAndRun({ workflowId: `one-${agent}` })));
    expect(runs.every((r) => r.run.status === "completed")).toBe(true);
    expect(peak.byAgent.a).toBe(1);
    expect(peak.byHost["box-b"]).toBeLessThanOrEqual(2);
    expect(peak.total).toBeLessThanOrEqual(4);
    expect(orchestrator.sessionSlots.view().limits).toEqual({
      maxAgentSessions: 4,
      agents: { a: 1 },
      hosts: { "box-b": 2 },
    });
  });

  it("cancelling a waiting step releases it without leaking a slot", async () => {
    let finish!: () => void;
    const gate = new Promise<void>((r) => (finish = r));
    const { orchestrator } = fake({ agents: [{ id: "a" }], maxAgentSessions: 1, turn: () => gate });
    const first = orchestrator.startAndRun({ workflowId: "one-a" });
    const secondId = await orchestrator.startRun({ workflowId: "one-a" });
    const second = orchestrator.run(secondId);
    await expect.poll(() => orchestrator.sessionSlots.view().queued).toBe(1);
    const state = await orchestrator.getState(secondId);
    const step = Object.values(state.steps)[0]!;
    expect(step).toMatchObject({
      status: "waiting",
      waitingOn: "agent-slot",
      waitingDetail: "waiting for an agent slot: 1 of 1 in use on this daemon",
    });
    // What `orrery plan explain` and `schedule.explain` append for a dispatched item's run.
    expect(await orchestrator.plan.agentSlotWaits(secondId)).toEqual([
      "work: waiting for an agent slot: 1 of 1 in use on this daemon",
    ]);
    await orchestrator.cancel(secondId, "not now");
    expect((await second).run.status).toBe("cancelled");
    expect(orchestrator.sessionSlots.view()).toMatchObject({ inUse: { total: 1 }, queued: 0 });
    finish();
    expect((await first).run.status).toBe("completed");
    expect(orchestrator.sessionSlots.view().inUse.total).toBe(0);
  });

  it("a failed session open returns its slot", async () => {
    const { orchestrator } = fake({ agents: [{ id: "a" }], maxAgentSessions: 1, openFails: (n) => n === 1 });
    const failed = await orchestrator.startAndRun({ workflowId: "one-a" });
    expect(failed.run.status).toBe("failed");
    expect(orchestrator.sessionSlots.view().inUse.total).toBe(0);
    // With the slot leaked this would wait forever.
    const ok = await orchestrator.startAndRun({ workflowId: "one-a" });
    expect(ok.run.status).toBe("completed");
  });

  it("a per-run session holds one slot for the run and returns it when the run ends", async () => {
    const { orchestrator, opened } = fake({
      agents: [{ id: "a", sessionMode: "per-run" }],
      maxAgentSessions: 1,
      workflow: `
id: two
name: two
start: work
nodes:
  work: { type: agent, agent: a, prompt: "go" }
  next: { type: agent, agent: a, prompt: "again" }
  done: { type: end }
edges: [{ from: work, to: next }, { from: next, to: done }]
`,
    });
    const run = await orchestrator.startAndRun({ workflowId: "two" });
    expect(run.run.status).toBe("completed");
    expect(opened).toEqual(["a"]); // the second step reused the pooled session and its slot
    expect(orchestrator.sessionSlots.view().inUse.total).toBe(0);
  });

  it.each([
    ["a close whose cleanup outlives the connection", { cleanupMs: 40 }],
    ["a close that fails before the process exits", { cleanupMs: 40, closeFails: true }],
    ["an agent whose connection drops mid-turn", { cleanupMs: 40, crash: (n: number) => n === 1 }],
  ])("holds the slot until the process is gone: %s", async (_name, process) => {
    const { orchestrator, peak, opened } = fake({ agents: [{ id: "a" }], maxAgentSessions: 1, process });
    const first = orchestrator.startAndRun({ workflowId: "one-a" });
    const second = orchestrator.startAndRun({ workflowId: "one-a" });
    await Promise.all([first, second]);
    expect(opened).toEqual(["a", "a"]);
    // `peak` counts live processes, which end only when `terminated` settles: a queued open
    // that started on `closed` alone would have overlapped the first one's cleanup.
    expect(peak.total).toBe(1);
    await expect.poll(() => orchestrator.sessionSlots.view().inUse.total).toBe(0);
  });

  it("fails a wait no release can end: one run, two per-run agents, a daemon cap of one", async () => {
    const { orchestrator, opened } = fake({
      agents: [
        { id: "a", sessionMode: "per-run" },
        { id: "b", sessionMode: "per-run" },
      ],
      maxAgentSessions: 1,
      workflow: `
id: both
name: both
start: first
nodes:
  first: { type: agent, agent: a, prompt: "go" }
  second: { type: agent, agent: b, prompt: "go" }
  done: { type: end }
edges: [{ from: first, to: second }, { from: second, to: done }]
`,
    });
    const run = await orchestrator.startAndRun({ workflowId: "both" });
    expect(run.run.status).toBe("failed");
    expect(run.run.error).toMatchObject({ code: "CONFIG_INVALID" });
    expect(run.run.error?.message).toContain("1 of 1 in use on this daemon");
    expect(run.run.error?.message).toContain("all held by per-run sessions of this same run (a)");
    expect(opened).toEqual(["a"]);
    await expect.poll(() => orchestrator.sessionSlots.view()).toMatchObject({ inUse: { total: 0 }, queued: 0 });
  });

  it("reports a child's wait on its parent's per-run slot as possibly stuck, and ends it at agentSlotWaitMs", async () => {
    const { orchestrator } = fake({
      agents: [{ id: "a", sessionMode: "per-run" }, { id: "b" }],
      maxAgentSessions: 1,
      agentSlotWaitMs: 100,
      workflow: `
id: nested
name: nested
start: first
nodes:
  first: { type: agent, agent: a, prompt: "go" }
  child: { type: subworkflow, workflow: one-b }
  done: { type: end }
edges: [{ from: first, to: child }, { from: child, to: done }]
`,
    });
    const run = await orchestrator.startAndRun({ workflowId: "nested" });
    expect(run.run.status).toBe("failed");
    const childId = Object.values(run.steps).flatMap((s) => s.childRunIds)[0]!;
    const child = await orchestrator.getState(childId);
    expect(child.run.error).toMatchObject({ code: "STEP_TIMEOUT" });
    expect(child.run.error?.message).toContain("no agent slot within 100ms (limits.agentSlotWaitMs)");
    expect(child.run.error?.message).toContain("it may never be granted: the slots are held by per-run sessions (a)");
    expect(waits(await orchestrator.events(childId))).toEqual([
      "waiting for an agent slot: 1 of 1 in use on this daemon; it may never be granted: the slots are held by " +
        "per-run sessions (a) of runs that are themselves waiting on this queue",
    ]);
    await expect.poll(() => orchestrator.sessionSlots.view()).toMatchObject({ inUse: { total: 0 }, queued: 0 });
  });

  it("bounds a cycle across unrelated runs by agentSlotWaitMs, and leaves the same runs alone when the cap fits", async () => {
    const nested = `
id: nested
name: nested
start: first
nodes:
  first: { type: agent, agent: a, prompt: "go" }
  child: { type: subworkflow, workflow: one-b }
  done: { type: end }
edges: [{ from: first, to: child }, { from: child, to: done }]
`;
    const agents = [{ id: "a", sessionMode: "per-run" }, { id: "b" }];
    // Both parents' first turns finish only once both are under way, so each parent holds its
    // per-run slot before either child asks for one. Without this, a parent that got through
    // its first step before the other opened its session could take the free slot for its own
    // child and finish, which is a valid schedule but not the cycle under test.
    const bothFirstTurns = () => {
      let started = 0;
      let release!: () => void;
      const both = new Promise<void>((r) => (release = r));
      return (agent: string) => {
        if (agent !== "a") return new Promise<void>((r) => setTimeout(r, 15));
        if (++started === 2) release();
        return both;
      };
    };
    // Each parent pins one of the two slots and its child needs one: neither can ever end.
    // A failed parent's process outlives its close by more than the wait, so a child whose wait
    // the runner's scheduling delayed cannot take the slot the other parent's failure frees.
    const stuck = fake({
      agents,
      maxAgentSessions: 2,
      agentSlotWaitMs: 100,
      workflow: nested,
      turn: bothFirstTurns(),
      process: { cleanupMs: 400 },
    });
    const runs = await Promise.all([
      stuck.orchestrator.startAndRun({ workflowId: "nested" }),
      stuck.orchestrator.startAndRun({ workflowId: "nested" }),
    ]);
    expect(runs.map((r) => r.run.status)).toEqual(["failed", "failed"]);
    for (const r of runs) {
      const childId = Object.values(r.steps).flatMap((st) => st.childRunIds)[0]!;
      expect((await stuck.orchestrator.getState(childId)).run.error).toMatchObject({ code: "STEP_TIMEOUT" });
    }
    expect(stuck.opened).toEqual(["a", "a"]);
    await expect.poll(() => stuck.orchestrator.sessionSlots.view()).toMatchObject({ inUse: { total: 0 }, queued: 0 });
    // One more slot and the same two runs drain on their own.
    const fits = fake({ agents, maxAgentSessions: 3, agentSlotWaitMs: 100, workflow: nested, turn: bothFirstTurns() });
    const ok = await Promise.all([
      fits.orchestrator.startAndRun({ workflowId: "nested" }),
      fits.orchestrator.startAndRun({ workflowId: "nested" }),
    ]);
    expect(ok.map((r) => r.run.status)).toEqual(["completed", "completed"]);
  });

  it("a failed open whose cleanup could not confirm the exit keeps its slot until the process exits", async () => {
    let exit!: () => void;
    const exited = new Promise<void>((r) => (exit = r));
    const failure = withStartupTermination(
      new OrreryError("AGENT_PROTOCOL", "handshake failed", { cleanup: { details: { cleanupIncomplete: true } } }),
      exited,
    );
    const holder: Fake = fake({
      agents: [{ id: "a" }],
      maxAgentSessions: 1,
      openFails: (n) => {
        if (n !== 1) return false;
        // The spawned process outlives the failed open by 40 ms.
        holder.bump("a", "local", 1);
        void exited.then(() => holder.bump("a", "local", -1));
        setTimeout(exit, 40);
        return failure;
      },
    });
    const first = holder.orchestrator.startAndRun({ workflowId: "one-a" });
    const second = holder.orchestrator.startAndRun({ workflowId: "one-a" });
    const [a, b] = await Promise.all([first, second]);
    expect([a.run.status, b.run.status].sort()).toEqual(["completed", "failed"]);
    expect(holder.peak.total).toBe(1);
    await expect.poll(() => holder.orchestrator.sessionSlots.view().inUse.total).toBe(0);
  });

  it("a cancel after the queue grants the slot but before the open spawns nothing", async () => {
    let finish!: () => void;
    const gate = new Promise<void>((r) => (finish = r));
    const f = fake({ agents: [{ id: "a" }], maxAgentSessions: 1, turn: () => gate });
    const holder = f.orchestrator.startAndRun({ workflowId: "one-a" });
    await expect.poll(() => f.orchestrator.sessionSlots.view().inUse.total).toBe(1);
    const secondId = await f.orchestrator.startRun({ workflowId: "one-a" });
    // The granted step's last append before the open: cancel the run right there.
    const append = f.stores.events.append.bind(f.stores.events);
    let sawSlotWait = false;
    vi.spyOn(f.stores.events, "append").mockImplementation(async (event) => {
      if (event.runId === secondId && event.type === "step.waiting") {
        if (event.payload.on === "agent-slot") sawSlotWait = true;
        else if (sawSlotWait) {
          void f.orchestrator.cancel(secondId, "changed my mind");
          await new Promise((r) => setTimeout(r, 20));
        }
      }
      return append(event);
    });
    const second = f.orchestrator.run(secondId);
    await expect.poll(() => f.orchestrator.sessionSlots.view().queued).toBe(1);
    finish();
    expect((await holder).run.status).toBe("completed");
    expect((await second).run.status).toBe("cancelled");
    expect(sawSlotWait).toBe(true);
    expect(f.opened).toEqual(["a"]);
    await expect.poll(() => f.orchestrator.sessionSlots.view().inUse.total).toBe(0);
  });

  it("does not fail a branch that a join:any parallel can still finish without", async () => {
    const { orchestrator } = fake({
      agents: [{ id: "a", sessionMode: "per-run" }, { id: "b" }],
      maxAgentSessions: 1,
      workflow: [
        `
id: noop
name: noop
start: mark
nodes:
  mark: { type: set, vars: { quick: true } }
  done: { type: end }
edges: [{ from: mark, to: done }]
`,
        `
id: race
name: race
start: first
nodes:
  first: { type: agent, agent: a, prompt: "go" }
  fan:
    type: parallel
    join: any
    branches:
      slow: { workflow: one-b }
      quick: { workflow: noop }
  done: { type: end }
edges: [{ from: first, to: fan }, { from: fan, to: done }]
`,
      ],
    });
    const run = await orchestrator.startAndRun({ workflowId: "race" });
    expect(run.run.status, JSON.stringify(run.run.error)).toBe("completed");
    const children = await Promise.all(
      Object.values(run.steps)
        .flatMap((st) => st.childRunIds)
        .map((id) => orchestrator.getState(id)),
    );
    // The branch waiting behind its parent's per-run slot was cancelled by the join, not
    // failed as impossible: its ancestor could, and did, finish another way.
    expect(children.map((c) => c.run.error?.code)).not.toContain("CONFIG_INVALID");
    expect(children.map((c) => c.run.status).sort()).toEqual(["cancelled", "completed"]);
    await expect.poll(() => orchestrator.sessionSlots.view()).toMatchObject({ inUse: { total: 0 }, queued: 0 });
  });

  it("waits for a same-run per-run slot that is already closing instead of failing", async () => {
    const { orchestrator, peak } = fake({
      agents: [
        { id: "a", sessionMode: "per-run" },
        { id: "b", sessionMode: "per-run" },
      ],
      maxAgentSessions: 1,
      // Agent a's connection drops as its turn ends; its process takes 40 ms to go.
      process: { cleanupMs: 40, dropAfterTurn: (agentId: string) => agentId === "a" },
      workflow: `
id: both
name: both
start: first
nodes:
  first: { type: agent, agent: a, prompt: "go" }
  second: { type: agent, agent: b, prompt: "go" }
  done: { type: end }
edges: [{ from: first, to: second }, { from: second, to: done }]
`,
    });
    const run = await orchestrator.startAndRun({ workflowId: "both" });
    expect(run.run.status, JSON.stringify(run.run.error)).toBe("completed");
    expect(peak.total).toBe(1);
  });

  it("keeps a slot whose process exit cannot be observed, and reports it", async () => {
    const f = fake({ agents: [{ id: "a" }], maxAgentSessions: 1, process: { exitUnobservable: true } });
    const first = await f.orchestrator.startAndRun({ workflowId: "one-a" });
    expect(first.run.status).toBe("completed");
    await expect
      .poll(() => f.orchestrator.sessionSlots.view())
      .toMatchObject({
        inUse: { total: 1 },
        teardownUnconfirmed: 1,
      });
    // The next open does not start beside a process that may still be running.
    const secondId = await f.orchestrator.startRun({ workflowId: "one-a" });
    const second = f.orchestrator.run(secondId);
    await expect.poll(() => f.orchestrator.sessionSlots.view().queued).toBe(1);
    await f.orchestrator.cancel(secondId, "operator");
    expect((await second).run.status).toBe("cancelled");
    expect(f.opened).toEqual(["a"]);
  });

  it("a same-run retry after a failed startup waits for the old process instead of failing", async () => {
    let exit!: () => void;
    const exited = new Promise<void>((r) => (exit = r));
    const failure = withStartupTermination(new OrreryError("AGENT_PROTOCOL", "handshake failed"), exited);
    const f: Fake = fake({
      agents: [{ id: "a", sessionMode: "per-run" }],
      maxAgentSessions: 1,
      workflow: `
id: retry
name: retry
start: work
nodes:
  work: { type: agent, agent: a, prompt: "go", maxAttempts: 2 }
  done: { type: end }
edges: [{ from: work, to: done }]
`,
      openFails: (n) => {
        if (n !== 1) return false;
        // The first attempt's process is shutting down and takes 40 ms to go.
        f.bump("a", "local", 1);
        void exited.then(() => f.bump("a", "local", -1));
        setTimeout(exit, 40);
        return failure;
      },
    });
    const run = await f.orchestrator.startAndRun({ workflowId: "retry" });
    expect(run.run.status, JSON.stringify(run.run.error)).toBe("completed");
    expect(f.opened).toEqual(["a"]);
    expect(f.peak.total).toBe(1);
  });

  it("keeps a failed open's slot when its process exit cannot be observed", async () => {
    const failure = withStartupTermination(
      new OrreryError("AGENT_PROTOCOL", "handshake failed"),
      Promise.reject(new Error("exit unobservable")),
    );
    const f = fake({ agents: [{ id: "a" }], maxAgentSessions: 1, openFails: (n) => (n === 1 ? failure : false) });
    expect((await f.orchestrator.startAndRun({ workflowId: "one-a" })).run.status).toBe("failed");
    await expect
      .poll(() => f.orchestrator.sessionSlots.view())
      .toMatchObject({
        inUse: { total: 1 },
        teardownUnconfirmed: 1,
      });
  });

  it("still queues when the per-run sessions in the way belong to other runs", async () => {
    let finish!: () => void;
    const gate = new Promise<void>((r) => (finish = r));
    const { orchestrator } = fake({
      agents: [{ id: "a", sessionMode: "per-run" }, { id: "b" }],
      maxAgentSessions: 1,
      turn: (agent) => (agent === "a" ? gate : Promise.resolve()),
    });
    const holder = orchestrator.startAndRun({ workflowId: "one-a" });
    await expect.poll(() => orchestrator.sessionSlots.view().inUse.total).toBe(1);
    const waiter = orchestrator.startAndRun({ workflowId: "one-b" });
    await expect.poll(() => orchestrator.sessionSlots.view().queued).toBe(1);
    finish();
    expect((await holder).run.status).toBe("completed");
    expect((await waiter).run.status).toBe("completed");
  });

  it("a crashed session returns its slot", async () => {
    const slots = new SessionSlots();
    // The orchestrator releases on `session.closed`; model that wiring directly.
    const slot = slots.tryAcquire(request("a", "local", { daemon: 1 }))!;
    let crash!: () => void;
    const closed = new Promise<void>((r) => (crash = r));
    void closed.then(() => slot.release());
    crash();
    await settled();
    expect(slots.view().inUse.total).toBe(0);
  });
});

describe("configuration", () => {
  it("leaves every cap out by default and rejects non-positive caps", () => {
    const config = parseOrreryConfig({ agents: [{ id: "a", command: "x" }] });
    expect(config.limits).toBeUndefined();
    expect(config.agents[0]!.maxSessions).toBeUndefined();
    expect(config.hosts[0]).not.toHaveProperty("maxSessions");
    expect(() => parseOrreryConfig({ limits: { maxAgentSessions: 0 } })).toThrow();
    expect(() => parseOrreryConfig({ agents: [{ id: "a", command: "x", maxSessions: -1 }] })).toThrow();
    expect(() => parseOrreryConfig({ hosts: [{ id: "h", type: "ssh", host: "h", maxSessions: 1.5 }] })).toThrow();
    expect(
      parseOrreryConfig({
        limits: { maxAgentSessions: 4 },
        hosts: [{ id: "h", type: "ssh", host: "h", maxSessions: 2 }],
        agents: [{ id: "a", command: "x", maxSessions: 1 }],
      }),
    ).toMatchObject({ limits: { maxAgentSessions: 4 }, hosts: [{ maxSessions: 2 }], agents: [{ maxSessions: 1 }] });
  });

  it("records the wait detail on the step and clears it when the step moves on", () => {
    const at = "2026-11-22T00:00:00.000Z";
    const base = { runId: "run_1", at };
    const state = reduceRun([
      { ...base, id: "e1", seq: 1, type: "run.created", payload: { workflowId: "w", workflowVersion: "1", vars: {} } },
      {
        ...base,
        id: "e2",
        seq: 2,
        type: "step.scheduled",
        payload: { stepRunId: "s1", nodeId: "n", nodeType: "agent", attempt: 1 },
      },
      {
        ...base,
        id: "e3",
        seq: 3,
        type: "step.waiting",
        payload: { stepRunId: "s1", on: "agent-slot", detail: "full" },
      },
    ] as OrreryEvent[]);
    expect(state.steps.s1).toMatchObject({ waitingOn: "agent-slot", waitingDetail: "full" });
    const moved = reduceRun([
      ...([
        {
          ...base,
          id: "e1",
          seq: 1,
          type: "run.created",
          payload: { workflowId: "w", workflowVersion: "1", vars: {} },
        },
        {
          ...base,
          id: "e2",
          seq: 2,
          type: "step.scheduled",
          payload: { stepRunId: "s1", nodeId: "n", nodeType: "agent", attempt: 1 },
        },
        {
          ...base,
          id: "e3",
          seq: 3,
          type: "step.waiting",
          payload: { stepRunId: "s1", on: "agent-slot", detail: "full" },
        },
        { ...base, id: "e4", seq: 4, type: "step.waiting", payload: { stepRunId: "s1", on: "agent-turn" } },
      ] as OrreryEvent[]),
    ]);
    expect(moved.steps.s1).toMatchObject({ waitingOn: "agent-turn" });
    expect(moved.steps.s1).not.toHaveProperty("waitingDetail");
  });
});

// ------------------------------------------------------------------ pools (#1237)

describe("pools of remote daemons (#1237)", () => {
  const pooled = (remotes: string[], caps: Record<string, number | undefined>, extra: object = {}) =>
    request("w", "local", { poolMember: (id: string) => caps[id] }, { pool: { id: "builders", remotes }, ...extra });

  it("grants on the least used member with room, the first listed on a tie, and names it", () => {
    const slots = new SessionSlots();
    const caps = { a: 2, b: 2 };
    const first = slots.tryAcquire(pooled(["a", "b"], caps))!;
    const second = slots.tryAcquire(pooled(["a", "b"], caps))!;
    const third = slots.tryAcquire(pooled(["a", "b"], caps))!;
    expect([first.remoteId, second.remoteId, third.remoteId]).toEqual(["a", "b", "a"]);
    // A member's slots count against that remote, as a session sent to it by profile would.
    expect(slots.tryAcquire(request("x", "local", { remote: 2 }, { remoteId: "a" }))).toBeUndefined();
    expect(slots.tryAcquire(pooled(["a", "b"], caps))!.remoteId).toBe("b");
    expect(slots.tryAcquire(pooled(["a", "b"], caps))).toBeUndefined();
  });

  it("waits when every member is full, saying so, and takes the first member that frees", async () => {
    const slots = new SessionSlots();
    const caps = { a: 1, b: 1 };
    const held = [slots.tryAcquire(pooled(["a", "b"], caps))!, slots.tryAcquire(pooled(["a", "b"], caps))!];
    const reasons: string[] = [];
    const waiting = slots.acquire({ ...pooled(["a", "b"], caps), onWait: (r: string) => void reasons.push(r) });
    await settled();
    expect(reasons).toEqual([
      "waiting for an agent slot in pool builders: every member is in use or has an earlier step waiting (a: 1 of 1; b: 1 of 1)",
    ]);
    held[1]!.release();
    expect((await waiting).remoteId).toBe("b");
  });

  it("does not let a later step for one member overtake a pool step waiting on it", async () => {
    const slots = new SessionSlots();
    const caps = { a: 1 };
    const held = slots.tryAcquire(pooled(["a"], caps))!;
    const order: string[] = [];
    void slots.acquire(pooled(["a"], caps)).then(() => order.push("pool"));
    await settled();
    expect(slots.tryAcquire(request("x", "local", { remote: 1 }, { remoteId: "a" }))).toBeUndefined();
    void slots.acquire(request("x", "local", { remote: 1 }, { remoteId: "a" })).then(() => order.push("profile"));
    // Another remote is not held up by the pool's wait.
    expect(slots.tryAcquire(request("x", "local", { remote: 1 }, { remoteId: "c" }))).toBeDefined();
    held.release();
    await settled();
    expect(order).toEqual(["pool"]);
  });

  it("fails a pool wait as impossible only when every member is full of this run's own per-run sessions", async () => {
    const pinnedTo = (remoteId: string, run: string) =>
      request("p", "local", { remote: 1 }, { remoteId, pinnedTo: run, runs: [run] });
    // One member, its one slot pinned by this run: no deadline, and still refused at once.
    const single = new SessionSlots();
    expect(single.tryAcquire(pinnedTo("a", "run_1"))).toBeDefined();
    await expect(single.acquire(pooled(["a"], { a: 1 }, { runs: ["run_1"] }))).rejects.toMatchObject({
      code: "CONFIG_INVALID",
      message: expect.stringMatching(/on every member of pool builders[\s\S]*per-run sessions of this same run \(p\)/),
    });
    // Both members pinned by this run: refused as well.
    const both = new SessionSlots();
    both.tryAcquire(pinnedTo("a", "run_1"));
    both.tryAcquire(pinnedTo("b", "run_1"));
    await expect(both.acquire(pooled(["a", "b"], { a: 1, b: 1 }, { runs: ["run_1"] }))).rejects.toMatchObject({
      code: "CONFIG_INVALID",
    });
    // One member pinned by this run, the other full but held by another run: that one can come
    // free, so the step waits and gets it.
    const healthy = new SessionSlots();
    healthy.tryAcquire(pinnedTo("a", "run_1"));
    const other = healthy.tryAcquire(request("q", "local", { remote: 1 }, { remoteId: "b", runs: ["run_2"] }))!;
    let granted: string | undefined;
    void healthy
      .acquire(pooled(["a", "b"], { a: 1, b: 1 }, { runs: ["run_1"] }))
      .then((slot) => (granted = slot.remoteId));
    await settled();
    expect(healthy.view().queued).toBe(1);
    other.release();
    await settled();
    expect(granted).toBe("b");
  });

  it("treats a member with no known cap as unlimited", () => {
    const slots = new SessionSlots();
    for (let i = 0; i < 5; i++) expect(slots.tryAcquire(pooled(["a"], {}))!.remoteId).toBe("a");
  });

  describe("draining a member", () => {
    const draining = (remotes: string[], caps: Record<string, number | undefined>, drain: () => string[]) =>
      request(
        "w",
        "local",
        { poolMember: (id: string) => caps[id] },
        { pool: { id: "builders", remotes, draining: drain } },
      );

    it("gives a draining member no new pool step, and counts each remote's slots in the view", () => {
      const slots = new SessionSlots();
      // a is the least used and listed first, and still never chosen.
      const granted = [1, 2, 3].map(() => slots.tryAcquire(draining(["a", "b"], {}, () => ["a"]))!.remoteId);
      expect(granted).toEqual(["b", "b", "b"]);
      // A step bound to a (a receipt-bound retry) still goes there.
      expect(slots.tryAcquire(request("w", "local", { remote: 1 }, { remoteId: "a" }))!.remoteId).toBe("a");
      expect(slots.view().inUse.remotes).toEqual({ a: 1, b: 3 });
    });

    it("re-reads draining while a step waits, and never blocks a bound step on the draining member", async () => {
      const slots = new SessionSlots();
      const caps = { a: 1, b: 1 };
      let drain: string[] = [];
      const held = [
        slots.tryAcquire(draining(["a", "b"], caps, () => drain))!,
        slots.tryAcquire(draining(["a", "b"], caps, () => drain))!,
      ];
      expect(held.map((h) => h.remoteId)).toEqual(["a", "b"]);
      let granted: string | undefined;
      void slots.acquire(draining(["a", "b"], caps, () => drain)).then((slot) => (granted = slot.remoteId));
      await settled();
      drain = ["a"];
      held[0]!.release();
      await settled();
      // a came free, but it is draining: the waiter does not take it...
      expect(granted).toBeUndefined();
      expect(slots.view().queued).toBe(1);
      // ...nor hold up a step bound to a.
      const bound = slots.tryAcquire(request("w", "local", { remote: 1 }, { remoteId: "a" }));
      expect(bound?.remoteId).toBe("a");
      held[1]!.release();
      await settled();
      expect(granted).toBe("b");
      bound!.release();
      expect(slots.view().inUse.remotes).toEqual({ b: 1 });
    });

    it("refuses a pool step at once when every member is draining, and a waiting one once the last starts", async () => {
      const slots = new SessionSlots();
      const refusal = {
        code: "DELEGATION_REFUSED",
        message: expect.stringMatching(/^every member of pool builders is draining \(a, b\)/),
        details: { reason: "pool-draining", profile: "builders" },
      };
      expect(slots.tryAcquire(draining(["a", "b"], {}, () => ["a", "b"]))).toBeUndefined();
      const reasons: string[] = [];
      await expect(
        slots.acquire({ ...draining(["a", "b"], {}, () => ["b", "a"]), onWait: (r: string) => void reasons.push(r) }),
      ).rejects.toMatchObject(refusal);
      expect(reasons).toEqual([]);
      expect(slots.view().queued).toBe(0);
      // Waiting on a full member when the other one starts draining too: refused, not left waiting.
      const caps = { a: 1, b: 1 };
      let drain = ["a"];
      const held = slots.tryAcquire(draining(["a", "b"], caps, () => drain))!;
      expect(held.remoteId).toBe("b");
      const waiting = slots.acquire(draining(["a", "b"], caps, () => drain));
      await settled();
      expect(slots.view().queued).toBe(1);
      drain = ["a", "b"];
      slots.pump();
      await expect(waiting).rejects.toMatchObject(refusal);
      expect(slots.view().queued).toBe(0);
    });
  });

  describe("through the orchestrator", () => {
    const delegating = { type: "orrery-daemon", command: "", workflow: "remote-task", pool: "builders" };
    const pools = [{ id: "builders", remotes: ["box-a", "box-b"] }];
    let saved: string | undefined;
    const flag = (on: boolean) => {
      saved = process.env.ORRERY_EXPERIMENTAL;
      if (on) process.env.ORRERY_EXPERIMENTAL = "tailnet-hosts";
      else delete process.env.ORRERY_EXPERIMENTAL;
    };
    const restore = () => {
      if (saved === undefined) delete process.env.ORRERY_EXPERIMENTAL;
      else process.env.ORRERY_EXPERIMENTAL = saved;
    };

    it("spreads a pool agent's steps over the members with room and opens each on its member", async () => {
      flag(true);
      try {
        const caps: Record<string, number | undefined> = { "box-a": 1, "box-b": 1 };
        let release!: () => void;
        const gate = new Promise<void>((r) => (release = r));
        const { orchestrator, specs, peak } = fake({
          agents: [{ id: "worker", ...delegating }],
          remoteSessionCap: (id) => caps[id],
          options: { remotePools: () => pools },
          turn: () => gate,
        });
        const runs = Promise.all([1, 2, 3].map(() => orchestrator.startAndRun({ workflowId: "one-worker" })));
        await until(() => specs.length === 2);
        expect(orchestrator.sessionSlots.view().queued).toBe(1);
        expect(specs.map((s) => [s.profile, s.pool])).toEqual([
          ["box-a", undefined],
          ["box-b", undefined],
        ]);
        release();
        expect((await runs).map((r) => r.run.status)).toEqual(["completed", "completed", "completed"]);
        expect(specs).toHaveLength(3);
        expect(peak.byAgent.worker).toBe(2);
      } finally {
        restore();
      }
    });

    it("sends a delegation an earlier attempt already sent back to that member only", async () => {
      flag(true);
      try {
        const asked: [string, string][] = [];
        const { orchestrator, specs, attempts } = fake({
          agents: [{ id: "worker", ...delegating }],
          options: {
            remotePools: () => pools,
            delegatedMember: (runId: string, delegationId: string) => {
              asked.push([runId, delegationId]);
              return "box-b";
            },
          },
        });
        const { run } = await orchestrator.startAndRun({ workflowId: "one-worker" });
        expect(run.status).toBe("completed");
        expect(specs.map((s) => s.profile)).toEqual(["box-b"]);
        // Not opened as a pool pick: the member is not asked for the workflow again, so a
        // workflow removed from its catalog after admission cannot block recovering the run.
        expect(attempts).toEqual([{ profile: "box-b", pool: undefined }]);
        expect(asked).toHaveLength(1);
        expect(asked[0]![0]).toBe(run.id);
      } finally {
        restore();
      }
    });

    it("waits for a bound retry's member as for a profile: remote, even when another member is free", async () => {
      flag(true);
      try {
        const caps: Record<string, number | undefined> = { "box-a": 1, "box-b": 1 };
        let release!: () => void;
        const gate = new Promise<void>((r) => (release = r));
        let turns = 0;
        const { orchestrator, specs } = fake({
          agents: [
            { id: "worker", ...delegating },
            { id: "to-b", type: "orrery-daemon", command: "", workflow: "remote-task", profile: "box-b" },
          ],
          remoteSessionCap: (id) => caps[id],
          options: {
            remotePools: () => pools,
            delegatedMember: () => "box-b",
          },
          turn: () => (++turns === 1 ? gate : Promise.resolve()),
        });
        const holding = orchestrator.startAndRun({ workflowId: "one-to-b" });
        await until(() => specs.length === 1);
        const retried = orchestrator.startAndRun({ workflowId: "one-worker" });
        await until(() => orchestrator.sessionSlots.view().queued === 1);
        release();
        const [first, second] = await Promise.all([holding, retried]);
        expect([first.run.status, second.run.status]).toEqual(["completed", "completed"]);
        expect(specs.map((s) => s.profile)).toEqual(["box-b", "box-b"]);
        expect(waits(await orchestrator.events(second.run.id))).toEqual([
          "waiting for an agent slot: 1 of 1 in use on remote box-b (its limits.maxAgentSessions)",
        ]);
      } finally {
        restore();
      }
    });

    const refusedBy = (member: string, reason = "tunnel") =>
      new OrreryError("DELEGATION_REFUSED", `SSH to remote ${member} was refused`, { reason, profile: member });

    it("tries the next member when one cannot take the step at open, and says which pool it came from", async () => {
      flag(true);
      try {
        const { orchestrator, attempts, specs } = fake({
          agents: [{ id: "worker", ...delegating }],
          options: { remotePools: () => pools },
          openFailsFor: (agent) => (agent.profile === "box-a" ? refusedBy("box-a", "workflow") : undefined),
        });
        const { run } = await orchestrator.startAndRun({ workflowId: "one-worker" });
        expect(run.status).toBe("completed");
        expect(attempts).toEqual([
          { profile: "box-a", pool: "builders" },
          { profile: "box-b", pool: "builders" },
        ]);
        expect(specs.map((s) => s.profile)).toEqual(["box-b"]);
        // The failed member's slot went back.
        expect(orchestrator.sessionSlots.view().inUse.total).toBe(0);
      } finally {
        restore();
      }
    });

    it("fails the step naming every member once none can take it, trying each once", async () => {
      flag(true);
      try {
        const { orchestrator, attempts } = fake({
          agents: [{ id: "worker", ...delegating }],
          options: { remotePools: () => pools },
          openFailsFor: (agent) =>
            agent.profile === "box-a"
              ? refusedBy("box-a")
              : new OrreryError("AGENT_TRANSPORT", "No answer from the remote daemon (hello).", { profile: "box-b" }),
        });
        const { run } = await orchestrator.startAndRun({ workflowId: "one-worker" });
        expect(run.status).toBe("failed");
        expect(attempts.map((a) => a.profile)).toEqual(["box-a", "box-b"]);
        expect(JSON.stringify(run)).toMatch(/No member of pool builders could take this step/);
      } finally {
        restore();
      }
    });

    it("never moves a bound retry, and does not move on for a failure that is not the member's", async () => {
      flag(true);
      try {
        const bound = fake({
          agents: [{ id: "worker", ...delegating }],
          options: { remotePools: () => pools, delegatedMember: () => "box-a" },
          openFailsFor: (agent) => (agent.profile === "box-a" ? refusedBy("box-a") : undefined),
        });
        expect((await bound.orchestrator.startAndRun({ workflowId: "one-worker" })).run.status).toBe("failed");
        expect(bound.attempts.map((a) => a.profile)).toEqual(["box-a"]);
        const other = fake({
          agents: [{ id: "worker", ...delegating }],
          options: { remotePools: () => pools },
          openFailsFor: (agent) =>
            agent.profile === "box-a"
              ? new OrreryError("AGENT_PROTOCOL", "remote refused", { profile: "box-a" })
              : undefined,
        });
        expect((await other.orchestrator.startAndRun({ workflowId: "one-worker" })).run.status).toBe("failed");
        expect(other.attempts.map((a) => a.profile)).toEqual(["box-a"]);
      } finally {
        restore();
      }
    });

    it("sends no new step to a draining member, but a bound retry still goes back to it", async () => {
      flag(true);
      try {
        const drained = [{ id: "builders", remotes: ["box-a", "box-b"], draining: ["box-a"] }];
        const fresh = fake({ agents: [{ id: "worker", ...delegating }], options: { remotePools: () => drained } });
        for (let i = 0; i < 2; i++)
          expect((await fresh.orchestrator.startAndRun({ workflowId: "one-worker" })).run.status).toBe("completed");
        expect(fresh.attempts).toEqual([
          { profile: "box-b", pool: "builders" },
          { profile: "box-b", pool: "builders" },
        ]);
        const bound = fake({
          agents: [{ id: "worker", ...delegating }],
          options: { remotePools: () => drained, delegatedMember: () => "box-a" },
        });
        expect((await bound.orchestrator.startAndRun({ workflowId: "one-worker" })).run.status).toBe("completed");
        // Bound, it is not a fresh pick: never moved off box-a, and not asked again for the workflow.
        expect(bound.attempts).toEqual([{ profile: "box-a", pool: undefined }]);
      } finally {
        restore();
      }
    });

    it("moves a waiting step off a member that starts draining, while the step running there finishes", async () => {
      flag(true);
      try {
        const caps: Record<string, number | undefined> = { "box-a": 1, "box-b": 1 };
        let current: { id: string; remotes: string[]; draining?: string[] }[] = pools;
        let release!: () => void;
        const gate = new Promise<void>((r) => (release = r));
        const { orchestrator, specs } = fake({
          agents: [{ id: "worker", ...delegating }],
          remoteSessionCap: (id) => caps[id],
          options: { remotePools: () => current },
          turn: () => gate,
        });
        const runs = Promise.all([1, 2, 3].map(() => orchestrator.startAndRun({ workflowId: "one-worker" })));
        await until(() => specs.length === 2 && orchestrator.sessionSlots.view().queued === 1);
        expect(orchestrator.sessionSlots.view().inUse.remotes).toEqual({ "box-a": 1, "box-b": 1 });
        current = [{ id: "builders", remotes: ["box-a", "box-b"], draining: ["box-a"] }];
        orchestrator.sessionSlots.pump();
        release();
        expect((await runs).map((r) => r.run.status)).toEqual(["completed", "completed", "completed"]);
        expect(specs.map((s) => s.profile)).toEqual(["box-a", "box-b", "box-b"]);
        // box-a's step finished, and the view shows it idle.
        expect(orchestrator.sessionSlots.view().inUse.remotes).toEqual({});
      } finally {
        restore();
      }
    });

    it("rechecks a fresh pick once it is open: a member that began draining meanwhile gets nothing, and the step goes on", async () => {
      flag(true);
      try {
        let current: { id: string; remotes: string[]; draining?: string[] }[] = pools;
        const { orchestrator, attempts, admitted } = fake({
          agents: [{ id: "worker", ...delegating }],
          options: { remotePools: () => current },
          // The pause between the slot grant and admission: box-a begins draining while it opens.
          openFailsFor: (agent) => {
            if (agent.profile === "box-a") current = [{ ...pools[0]!, draining: ["box-a"] }];
            return undefined;
          },
        });
        const { run } = await orchestrator.startAndRun({ workflowId: "one-worker" });
        expect(run.status).toBe("completed");
        expect(attempts).toEqual([
          { profile: "box-a", pool: "builders" },
          { profile: "box-b", pool: "builders" },
        ]);
        expect(admitted).toEqual(["box-b"]);
        await expect.poll(() => orchestrator.sessionSlots.view().inUse.total).toBe(0);
      } finally {
        restore();
      }
    });

    it("refuses the step when the pick and every other member began draining before admission", async () => {
      flag(true);
      try {
        let current: { id: string; remotes: string[]; draining?: string[] }[] = pools;
        const { orchestrator, attempts, admitted } = fake({
          agents: [{ id: "worker", ...delegating }],
          options: { remotePools: () => current },
          openFailsFor: () => {
            current = [{ ...pools[0]!, draining: ["box-a", "box-b"] }];
            return undefined;
          },
        });
        const { run } = await orchestrator.startAndRun({ workflowId: "one-worker" });
        expect(run.status).toBe("failed");
        expect(attempts.map((a) => a.profile)).toEqual(["box-a"]);
        expect(admitted).toEqual([]);
        expect(JSON.stringify(run)).toMatch(/every member of pool builders is draining/);
      } finally {
        restore();
      }
    });

    it("refuses new work on a pick that began draining after it opened, right before admission", async () => {
      flag(true);
      try {
        let current: { id: string; remotes: string[]; draining?: string[] }[] = pools;
        const { orchestrator, admitted } = fake({
          agents: [{ id: "worker", ...delegating }],
          options: { remotePools: () => current },
          beforeAdmit: () => {
            current = [{ ...pools[0]!, draining: ["box-a"] }];
          },
        });
        const { run } = await orchestrator.startAndRun({ workflowId: "one-worker" });
        expect(run.status).toBe("failed");
        expect(admitted).toEqual([]);
        expect(JSON.stringify(run)).toMatch(/Remote box-a began draining from pool builders/);
      } finally {
        restore();
      }
    });

    it("never asks a bound retry whether its member is draining: it is recovered there", async () => {
      flag(true);
      try {
        const { orchestrator, attempts, admitted } = fake({
          agents: [{ id: "worker", ...delegating }],
          options: {
            remotePools: () => [{ ...pools[0]!, draining: ["box-a"] }],
            delegatedMember: () => "box-a",
          },
        });
        expect((await orchestrator.startAndRun({ workflowId: "one-worker" })).run.status).toBe("completed");
        expect(attempts).toEqual([{ profile: "box-a", pool: undefined }]);
        expect(admitted).toEqual(["box-a"]);
      } finally {
        restore();
      }
    });

    it("refuses a pool step whose every member is draining before opening anything", async () => {
      flag(true);
      try {
        const { orchestrator, attempts } = fake({
          agents: [{ id: "worker", ...delegating }],
          options: {
            remotePools: () => [{ id: "builders", remotes: ["box-a", "box-b"], draining: ["box-b", "box-a"] }],
          },
        });
        const { run } = await orchestrator.startAndRun({ workflowId: "one-worker" });
        expect(run.status).toBe("failed");
        expect(JSON.stringify(run)).toMatch(/every member of pool builders is draining \(box-a, box-b\)/);
        expect(attempts).toEqual([]);
        expect(orchestrator.sessionSlots.view().queued).toBe(0);
      } finally {
        restore();
      }
    });

    it("does not fall back to a draining member when the open fails on the others", async () => {
      flag(true);
      try {
        const { orchestrator, attempts } = fake({
          agents: [{ id: "worker", ...delegating }],
          options: { remotePools: () => [{ id: "builders", remotes: ["box-a", "box-b"], draining: ["box-b"] }] },
          openFailsFor: (agent) => (agent.profile === "box-a" ? refusedBy("box-a") : undefined),
        });
        const { run } = await orchestrator.startAndRun({ workflowId: "one-worker" });
        expect(run.status).toBe("failed");
        expect(attempts.map((a) => a.profile)).toEqual(["box-a"]);
        expect(JSON.stringify(run)).toMatch(/Draining, so not tried: box-b/);
      } finally {
        restore();
      }
    });

    it("tells only a pool agent's open which pool it came from", async () => {
      flag(true);
      try {
        const { orchestrator, attempts } = fake({
          agents: [{ id: "to-a", type: "orrery-daemon", command: "", workflow: "remote-task", profile: "box-a" }],
        });
        expect((await orchestrator.startAndRun({ workflowId: "one-to-a" })).run.status).toBe("completed");
        expect(attempts).toEqual([{ profile: "box-a", pool: undefined }]);
      } finally {
        restore();
      }
    });

    it("refuses a pool step before opening anything while tailnet-hosts is off, and a pool that is not configured", async () => {
      flag(false);
      try {
        const off = fake({ agents: [{ id: "worker", ...delegating }], options: { remotePools: () => pools } });
        const refused = await off.orchestrator.startAndRun({ workflowId: "one-worker" });
        expect(refused.run.status).toBe("failed");
        expect(JSON.stringify(refused.run)).toMatch(/pools are not turned on here/);
        expect(off.specs).toHaveLength(0);
      } finally {
        restore();
      }
      flag(true);
      try {
        const missing = fake({ agents: [{ id: "worker", ...delegating }], options: { remotePools: () => [] } });
        const refused = await missing.orchestrator.startAndRun({ workflowId: "one-worker" });
        expect(refused.run.status).toBe("failed");
        expect(JSON.stringify(refused.run)).toMatch(/no pools\[\] entry has id builders/);
        expect(missing.specs).toHaveLength(0);
      } finally {
        restore();
      }
    });
  });
});

describe("reserved slots (#1881)", () => {
  it("are outside every cap, bounded by their own class, and held until confirmed gone", () => {
    const slots = new SessionSlots(() => ({ maxAgentSessions: 1, agents: {}, hosts: {} }));
    const caps = () => ({ daemon: 1, agent: 1, host: 1 });
    const step = slots.tryAcquire({ agentId: "a", hostId: "h", caps });
    expect(step).toBeDefined();
    const reserved = slots.reserve({ class: "coordinator", agentId: "a", hostId: "h", max: 1 });
    expect(reserved).toBeDefined();
    // The class is full; the steps' count and caps are untouched.
    expect(slots.reserve({ class: "coordinator", agentId: "a", hostId: "h", max: 1 })).toBeUndefined();
    expect(slots.view().inUse).toMatchObject({ total: 1, agents: { a: 1 }, hosts: { h: 1 } });
    expect(slots.reservedInUse()).toEqual({ coordinator: 1 });
    // The reserved slot never counted toward the step cap: freeing the step frees the cap.
    step!.release();
    expect(slots.tryAcquire({ agentId: "a", hostId: "h", caps })).toBeDefined();
    // An exit that could not be confirmed keeps it held and reported.
    reserved!.closing();
    reserved!.unconfirmed();
    expect(slots.view().teardownUnconfirmed).toBe(1);
    expect(slots.reservedInUse()).toEqual({ coordinator: 1 });
    reserved!.release();
    reserved!.release();
    expect(slots.reservedInUse()).toEqual({});
    expect(slots.reserve({ class: "coordinator", agentId: "a", hostId: "h", max: 1 })).toBeDefined();
  });
});
