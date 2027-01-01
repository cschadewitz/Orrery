/**
 * Live presence (#2254): `createPeerRuntime` gives its service a presence source derived from what
 * this daemon owns, the run's lease and the session its step holds, never from history or an
 * agent's say-so. `listening` inside a blocking `inbox_wait`, `busy` while a turn the step sent
 * runs, `idle` while the step holds its session between turns, `disconnected` when no live
 * process holds the run's lease (or this one holds no session for it), `unknown` only when another
 * process drives the run or the participant is not one this daemon's steps drive.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost, type AgentSession, type OpenSessionOptions } from "@orrery/agents";
import {
  AgentSpecSchema,
  parseWorkflow,
  peerRunScopeId,
  resolveNodeCollaboration,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  type PeerCaller,
  type PeerChange,
  type PeerCollaborationConfig,
  type PeerParticipant,
} from "@orrery/core";
import { InMemoryMailboxJournal, memoryStores } from "@orrery/store";
import {
  createPeerRuntime,
  JournalPeerService,
  livePeerPresence,
  LocalWorkspaceProvider,
  Orchestrator,
  runLeaseResource,
  type PeerRuntime,
} from "../src/index.js";

beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration"));
afterEach(() => vi.unstubAllEnvs());

const config: PeerCollaborationConfig = { groups: { "build-team": { maxParticipants: 8 } } };
const collaboration = () => {
  const resolved = resolveNodeCollaboration(config, { group: "build-team", can: ["discover", "send", "receive"] });
  if (!resolved.ok) throw new Error("fixture");
  return resolved.value;
};

function session(id: string, prompt?: AgentSession["prompt"]): AgentSession {
  return {
    id,
    agentId: "local-a",
    hostId: "local",
    cwd: process.cwd(),
    acpSessionId: "acp",
    closed: new Promise<void>(() => {}),
    terminated: Promise.resolve(),
    configOptions: [],
    setConfigOption: async () => [],
    prompt: prompt ?? (async () => ({ stopReason: "end_turn" as const, durationMs: 1 })),
    onUpdate: () => () => {},
    cancel: async () => {},
    close: async () => {},
    ...({ servedLocalMcpServers: ["orrery-peers"] } as object),
  };
}

/** A promise and its resolver. */
function gate(): { promise: Promise<void>; open: () => void } {
  let open!: () => void;
  const promise = new Promise<void>((resolve) => (open = resolve));
  return { promise, open };
}

const WORKFLOW = `
id: team
name: team
start: work
nodes:
  work:
    type: agent
    agent: local-a
    prompt: "Go."
    collaboration: { group: build-team, can: [discover, send, receive], inboxTurns: 0 }
  done: { type: end }
edges: [{ from: work, to: done }]
`;

function fixture(prompt?: AgentSession["prompt"], extra: { presenceIntervalMs?: number } = {}) {
  const registry = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" }));
  registry.addAgent(AgentSpecSchema.parse({ id: "local-a", command: "unused" }));
  const workflows = new WorkflowRegistry();
  workflows.register(parseWorkflow(WORKFLOW));
  const stores = memoryStores();
  const orchestrator = new Orchestrator({
    stores,
    logger: silentLogger,
    agents: registry,
    workflows,
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    sessionFactory: async (o: OpenSessionOptions) => ({
      ...session("sess_1", prompt),
      agentId: o.agent.id,
      ...({ servedLocalMcpServers: (o.localMcpServers ?? []).map((s) => s.name) } as object),
    }),
  });
  const runtime = createPeerRuntime({
    stores,
    orchestrator,
    collaboration: () => config,
    allowMemory: true,
    ...extra,
  })!;
  return { orchestrator, runtime, stores };
}

const stepInput = (runId: string, step = "step_1") => ({
  rootRunId: runId,
  ownerPrincipalId: "owner",
  runId,
  stepRunId: step,
  delegationId: step,
  nodeId: step,
  label: step,
  collaboration: collaboration(),
});

async function presenceOf(runtime: PeerRuntime, scopeId: string, participantId: string) {
  const all = await runtime.service.participants(scopeId);
  return all.find((s) => s.participant.participantId === participantId)?.presence;
}

async function until<T>(read: () => Promise<T | undefined>): Promise<T> {
  for (let i = 0; i < 400; i++) {
    const value = await read();
    if (value !== undefined) return value;
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
  throw new Error("timed out");
}

describe("live presence in a daemon's peer runtime (#2254)", () => {
  it("reads busy while the step's turn runs, listening inside its inbox_wait, then terminal", async () => {
    const inTurn = gate();
    const endTurn = gate();
    const t = fixture(async () => {
      inTurn.open();
      await endTurn.promise;
      return { stopReason: "end_turn" as const, durationMs: 1 };
    });
    await t.runtime.start();
    const runId = await t.orchestrator.startRun({ workflowId: "team" });
    const scopeId = peerRunScopeId(runId);
    const done = t.orchestrator.run(runId);
    await inTurn.promise;
    const [snapshot] = await t.runtime.service.participants(scopeId);
    const participant = snapshot!.participant;
    expect(snapshot!.presence).toBe("busy");
    // This orchestrator holds the run's lease while it drives it.
    expect(await t.orchestrator.peerRunHolder(runId)).toBe("here");

    // A blocking wait of the current generation, made in the turn: listening until it ends.
    const caller: PeerCaller = {
      scopeId,
      participantId: participant.participantId,
      generation: participant.generation,
    };
    const abort = new AbortController();
    const waited = t.runtime.service.wait(caller, { timeoutMs: 60_000, signal: abort.signal });
    expect(
      await until(async () =>
        (await presenceOf(t.runtime, scopeId, caller.participantId)) === "listening" ? true : undefined,
      ),
    ).toBe(true);
    abort.abort();
    expect(await waited).toEqual({ outcome: "cancelled" });
    expect(await presenceOf(t.runtime, scopeId, caller.participantId)).toBe("busy");

    endTurn.open();
    expect((await done).run.status).toBe("completed");
    expect(await presenceOf(t.runtime, scopeId, caller.participantId)).toBe("terminal");
    await t.runtime.stop();
  });

  it("reads idle while the step holds its session between turns, busy only during one of its own", async () => {
    const t = fixture();
    await t.runtime.start();
    const runId = "run_HELD";
    // This process drives the run: it holds the lease.
    await t.stores.leases.acquire({ resource: runLeaseResource(runId), holder: t.orchestrator.leaseHolder });
    const turn = gate();
    const step = t.runtime.seam.forStep(stepInput(runId));
    step.servers();
    const base = session("sess_1", async () => {
      await turn.promise;
      return { stopReason: "end_turn" as const, durationMs: 1 };
    });
    await step.opened(base, "local-a");
    const view = step.tracked(base);
    expect(await presenceOf(t.runtime, step.scopeId, step.participantId)).toBe("idle");
    const prompted = view.prompt("go");
    expect(await presenceOf(t.runtime, step.scopeId, step.participantId)).toBe("busy");
    turn.open();
    await prompted;
    expect(await presenceOf(t.runtime, step.scopeId, step.participantId)).toBe("idle");
    // A turn on the session that the step did not send (the session's own, or another view's) is
    // not counted: only the step's own turns make it busy.
    const other = base.prompt("not the step's");
    expect(await presenceOf(t.runtime, step.scopeId, step.participantId)).toBe("idle");
    await other;
    // The step puts its session back: nothing here answers for the participant now.
    step.sessionReleased(base);
    expect(await presenceOf(t.runtime, step.scopeId, step.participantId)).toBe("disconnected");
    await t.runtime.stop();
  });

  it("reads disconnected with no live lease, and unknown when another process holds it", async () => {
    const t = fixture();
    await t.runtime.start();
    const runId = "run_AWAY";
    const step = t.runtime.seam.forStep(stepInput(runId));
    step.servers();
    await step.opened(session("sess_1"), "local-a");
    // No process holds the run's lease (the daemon that drove it stopped): disconnected, even
    // though a stale step object here still holds a session.
    expect(await t.orchestrator.peerRunHolder(runId)).toBe("none");
    expect(await presenceOf(t.runtime, step.scopeId, step.participantId)).toBe("disconnected");
    // Another live process holds it: that process drives the run and its sessions, so unknown.
    await t.stores.leases.acquire({ resource: runLeaseResource(runId), holder: "orc_ELSEWHERE" });
    expect(await t.orchestrator.peerRunHolder(runId)).toBe("elsewhere");
    expect(await presenceOf(t.runtime, step.scopeId, step.participantId)).toBe("unknown");
    // This process takes the run over but its step holds no session for the participant yet
    // (before its session opens, or between attempts): disconnected, never idle.
    await t.stores.leases.forceRelease(runLeaseResource(runId));
    await t.stores.leases.acquire({ resource: runLeaseResource(runId), holder: t.orchestrator.leaseHolder });
    step.detach();
    expect(await presenceOf(t.runtime, step.scopeId, step.participantId)).toBe("disconnected");
    await t.runtime.stop();
  });

  it("reads a lapsed lease as no live process", async () => {
    const t = fixture();
    const runId = "run_LAPSED";
    await t.stores.leases.acquire({ resource: runLeaseResource(runId), holder: "orc_GONE", ttlMs: 1 });
    await new Promise((resolve) => setTimeout(resolve, 5));
    expect(await t.orchestrator.peerRunHolder(runId)).toBe("none");
  });
});

describe("livePeerPresence (#2254)", () => {
  const base = {
    participantId: "peer_A",
    scopeId: "scope_A",
    groups: ["build-team"],
    binding: { kind: "step", runId: "run_A", delegationId: "step_A", nodeId: "work" },
    label: "work",
    ownerPrincipalId: "owner",
    generation: 2,
    attempt: { stepRunId: "step_A" },
    can: ["discover", "send", "receive"],
    deliveryMode: "tools",
    steer: false,
    inboxTurns: 1,
    state: "registered",
  } as unknown as PeerParticipant;

  it("asks the lease first, then what the step holds, and never calls a wait outside a turn listening", async () => {
    const asked: string[] = [];
    const source = (holder: "here" | "elsewhere" | "none", held: "busy" | "idle" | undefined) =>
      livePeerPresence({
        holder: async (runId) => (asked.push(runId), holder),
        held: () => held,
      });
    expect(await source("here", "busy")(base, { waiting: true })).toBe("listening");
    expect(await source("here", "busy")(base, { waiting: false })).toBe("busy");
    expect(await source("here", "idle")(base, { waiting: true })).toBe("idle");
    expect(await source("here", undefined)(base, { waiting: true })).toBe("disconnected");
    expect(await source("none", "busy")(base, { waiting: true })).toBe("disconnected");
    expect(await source("elsewhere", "busy")(base, { waiting: true })).toBe("unknown");
    expect(asked.every((runId) => runId === "run_A")).toBe(true);
  });

  it("answers unknown for a participant no step of this daemon drives, and terminal once closed", async () => {
    const source = livePeerPresence({
      holder: async () => {
        throw new Error("not asked");
      },
      held: () => "busy",
    });
    const principal = {
      ...base,
      binding: { kind: "principal", principalId: "owner", threadId: "t" },
    } as PeerParticipant;
    expect(await source(principal, { waiting: false })).toBe("unknown");
    const bridged = {
      ...base,
      bridged: { workspaceId: "ws_remote", remoteParticipantId: "peer_R" },
    } as PeerParticipant;
    expect(await source(bridged, { waiting: false })).toBe("unknown");
    expect(await source({ ...base, state: "closed" }, { waiting: false })).toBe("terminal");
  });
});

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

describe("presence-only changes reach a reader with nothing written (#2254, Cal on PR 2359)", () => {
  it("tells idle → busy → listening → busy, and each reads so, with no message traffic", async () => {
    const turn = gate();
    const t = fixture(undefined, { presenceIntervalMs: 10 });
    await t.runtime.start();
    const runId = "run_LIVE";
    await t.stores.leases.acquire({ resource: runLeaseResource(runId), holder: t.orchestrator.leaseHolder });
    const step = t.runtime.seam.forStep(stepInput(runId));
    step.servers();
    const base = session("sess_1", async () => {
      await turn.promise;
      return { stopReason: "end_turn" as const, durationMs: 1 };
    });
    await step.opened(base, "local-a");
    const view = step.tracked(base);
    await sleep(30);

    const told: PeerChange[] = [];
    const written: PeerChange[] = [];
    const offPresence = t.runtime.service.onPresenceChange((change) => told.push(change));
    const offJournal = t.runtime.service.onChange((change) => written.push(change));
    const reads = async (word: string) => {
      const before = told.length;
      return until(async () =>
        told.length > before && (await presenceOf(t.runtime, step.scopeId, step.participantId)) === word
          ? word
          : undefined,
      );
    };
    expect(await presenceOf(t.runtime, step.scopeId, step.participantId)).toBe("idle");

    // busy: the step's turn began.
    let next = reads("busy");
    const prompted = view.prompt("go");
    expect(await next).toBe("busy");
    await sleep(15);

    // listening: a blocking inbox_wait of the current generation began inside the turn.
    const [snapshot] = await t.runtime.service.participants(step.scopeId);
    const caller: PeerCaller = {
      scopeId: step.scopeId,
      participantId: step.participantId,
      generation: snapshot!.participant.generation,
    };
    const abort = new AbortController();
    next = reads("listening");
    const waited = t.runtime.service.wait(caller, { timeoutMs: 60_000, signal: abort.signal });
    expect(await next).toBe("listening");
    await sleep(15);

    // busy again: the wait ended, the turn goes on.
    next = reads("busy");
    abort.abort();
    expect(await waited).toEqual({ outcome: "cancelled" });
    expect(await next).toBe("busy");

    // Nothing was written: every change told was presence alone, at the scope's last sequence.
    expect(written).toEqual([]);
    expect(new Set(told.map((c) => c.seq)).size).toBe(1);
    expect(told.every((c) => c.scopeId === step.scopeId)).toBe(true);

    await sleep(15);
    next = reads("idle");
    turn.open();
    await prompted;
    expect(await next).toBe("idle");
    offPresence();
    offJournal();
    await t.runtime.stop();
  });

  it("coalesces a burst per scope: once at once, once at its end, and a write stands in for the one due", async () => {
    const now = Date.parse("2026-12-10T00:00:00.000Z");
    const clock = { now: () => now, isoNow: () => new Date(now).toISOString() };
    const service = new JournalPeerService({
      journal: new InMemoryMailboxJournal(clock),
      clock: () => clock.now(),
      presence: () => "busy",
      presenceIntervalMs: 200,
    });
    const scopeId = peerRunScopeId("run_ROOT");
    const register = (name: string) =>
      service.register({
        scope: { kind: "run", scopeId, rootRunId: "run_ROOT" },
        binding: { kind: "step", runId: "run_ROOT", delegationId: `step_${name}`, nodeId: name },
        groups: ["build-team"],
        label: name,
        ownerPrincipalId: "owner",
        attempt: { stepRunId: `step_${name}` },
        can: ["discover", "send", "receive"],
        deliveryMode: "tools",
        steer: false,
        inboxTurns: 1,
      });
    // Nobody listens: nothing is kept for a scope.
    service.presenceChanged(scopeId);
    await register("api");
    const told: PeerChange[] = [];
    const written: PeerChange[] = [];
    service.onPresenceChange((change) => told.push(change));
    service.onChange((change) => written.push(change));

    // A busy agent: a hundred changes at once are told once now and once when the interval ends.
    for (let i = 0; i < 100; i++) service.presenceChanged(scopeId);
    await sleep(20);
    expect(told).toHaveLength(1);
    await sleep(300);
    expect(told).toHaveLength(2);
    await sleep(300);
    expect(told).toHaveLength(2);
    // The sequence told is the scope's last: registering wrote seq 1 (the scope opened at 0).
    expect(told.map((c) => c.seq)).toEqual([1, 1]);

    // Inside an interval, a journal write's own change makes the one due unnecessary.
    service.presenceChanged(scopeId);
    await sleep(20);
    expect(told).toHaveLength(3);
    service.presenceChanged(scopeId);
    await register("web");
    expect(written).toHaveLength(1);
    await sleep(300);
    expect(told).toHaveLength(3);
  });
});
