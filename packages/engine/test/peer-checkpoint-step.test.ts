/**
 * Checkpoint delivery inside an agent step (#376): `runAgentTurn` appends the framed block to the
 * main prompt, gives messages that arrived during the turn one inbox turn (with the step's turn
 * context, and with fork points, so the step still forks "at end"), and records
 * `agent.peer.delivered` for what was confirmed. The step's `peers` is set the way the
 * orchestrator's seam will set it; here a wrapping executor does it. A participant revoked during
 * its turn (its owner lost `peers.use`, #1856) gets no inbox turn, and its step still completes.
 */
import { describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost, type AgentSession, type PromptOptions } from "@orrery/agents";
import {
  AgentSpecSchema,
  derivedPeerIdempotencyKey,
  OrreryError,
  parseWorkflow,
  peerRunScopeId,
  resolvePeerLimits,
  TemplateRegistry,
  WorkflowRegistry,
  type PeerCaller,
} from "@orrery/core";
import { InMemoryMailboxJournal, memoryStores } from "@orrery/store";
import { FakePeerService } from "@orrery/testing";
import {
  builtinExecutors,
  JournalPeerService,
  LocalWorkspaceProvider,
  Orchestrator,
  type SessionFactory,
} from "../src/index.js";
import { claimCheckpoint, type StepPeerDelivery } from "../src/peers/checkpoint.js";

const workflow = `
id: peers
name: peers
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: fake, prompt: "do the work" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
`;

async function setup(service: FakePeerService | JournalPeerService = new FakePeerService()) {
  const scope = { kind: "run" as const, scopeId: peerRunScopeId("run_ROOT"), rootRunId: "run_ROOT" };
  // The sender reads with tools (a checkpoint-only participant cannot send); the recipient does not.
  const join = async (name: string, deliveryMode: "checkpoint" | "tools" = "checkpoint"): Promise<PeerCaller> => {
    const p = await service.register({
      scope,
      binding: { kind: "step", runId: "run_ROOT", delegationId: `step_${name}`, nodeId: name },
      groups: ["g"],
      label: name,
      ownerPrincipalId: "owner",
      attempt: { stepRunId: `step_${name}` },
      can: ["discover", "send", "receive"],
      deliveryMode,
      steer: false,
      inboxTurns: 1,
    });
    return { scopeId: scope.scopeId, participantId: p.participantId, generation: p.generation };
  };
  const rx = await join("rx");
  const tx = await join("tx", "tools");
  let n = 0;
  const send = (body: string) =>
    service.send(tx, {
      to: [rx.participantId],
      body,
      idempotencyKey: derivedPeerIdempotencyKey(tx.participantId, 1, `c${++n}`),
    });
  const delivery: StepPeerDelivery = { service, caller: () => rx, inboxTurns: 1, limits: resolvePeerLimits() };
  const states = async () =>
    (await service.messages(scope.scopeId, { participantId: rx.participantId })).items.map(
      (m) => m.deliveries[rx.participantId]!.state,
    );
  return { send, delivery, states, rx };
}

/** A journal-backed service whose owner's live grant the test can take away, as revoking it does. */
function revocable() {
  const grant = { held: true };
  const service = new JournalPeerService({
    journal: new InMemoryMailboxJournal(),
    authorize: async () => {
      if (!grant.held) throw new OrreryError("PEER_FORBIDDEN", "the run's owner may not use peer collaboration now");
    },
  });
  return { service, grant };
}

function orchestrate(factory: SessionFactory, delivery: StepPeerDelivery) {
  const builtin = builtinExecutors();
  const agentExecutor = builtin.get("agent")!;
  const stores = memoryStores();
  const orchestrator = new Orchestrator({
    stores,
    agents: new AgentRegistry()
      .addHost(new LocalHost({ id: "local", type: "local" }))
      .addAgent(AgentSpecSchema.parse({ id: "fake", command: "x", hostId: "local" })),
    workflows: new WorkflowRegistry().register(parseWorkflow(workflow)),
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider("/tmp"),
    sessionFactory: factory,
    executors: builtin.register({
      type: "agent",
      execute: (ctx) => agentExecutor.execute({ ...ctx, peers: delivery }),
    }),
  });
  return { orchestrator, stores };
}

/**
 * A forkable session that records each prompt, and runs `during` inside the first turn. Its time
 * limit ends turn number `overLimit`.
 */
function fakeSessions(during: () => Promise<unknown>, overLimit = 0) {
  const prompts: { input: string; options: PromptOptions }[] = [];
  const factory: SessionFactory = async (o) => {
    const session: AgentSession & { forkPoint?: string } = {
      id: "sess_1",
      agentId: o.agent.id,
      hostId: o.host.id,
      cwd: o.cwd,
      acpSessionId: "acp",
      configOptions: [],
      setConfigOption: async () => [],
      closed: new Promise(() => {}),
      forkPoint: "fp-0",
      async prompt(input, options = {}) {
        prompts.push({ input: typeof input === "string" ? input : JSON.stringify(input), options });
        if (prompts.length === 1) await during();
        session.forkPoint = `fp-${prompts.length}`;
        const ended = { durationMs: 1, forkPoint: session.forkPoint };
        if (prompts.length === overLimit) return { ...ended, stopReason: "cancelled", timedOut: true };
        return { ...ended, stopReason: "end_turn" };
      },
      onUpdate: () => () => {},
      cancel: async () => {},
      close: async () => {},
    };
    return session;
  };
  return { factory, prompts };
}

describe("checkpoint delivery in an agent step", () => {
  it("carries the block on the prompt, then one inbox turn, and records both deliveries", async () => {
    const { send, delivery, states } = await setup();
    await send("before the step");
    const sessions = fakeSessions(() => send("during the turn"));
    const builtin = builtinExecutors();
    const agentExecutor = builtin.get("agent")!;
    const stores = memoryStores();
    const orchestrator = new Orchestrator({
      stores,
      agents: new AgentRegistry()
        .addHost(new LocalHost({ id: "local", type: "local" }))
        .addAgent(AgentSpecSchema.parse({ id: "fake", command: "x", hostId: "local" })),
      workflows: new WorkflowRegistry().register(parseWorkflow(workflow)),
      templates: new TemplateRegistry(),
      workspaceProvider: new LocalWorkspaceProvider("/tmp"),
      sessionFactory: sessions.factory,
      executors: builtin.register({
        type: "agent",
        execute: (ctx) => agentExecutor.execute({ ...ctx, peers: delivery }),
      }),
    });
    const state = await orchestrator.startAndRun({ workflowId: "peers" });
    expect(state.run.status, JSON.stringify(state.run.error)).toBe("completed");

    const [main, inbox] = sessions.prompts;
    expect(sessions.prompts).toHaveLength(2);
    expect(main!.input).toMatch(/^do the work[\s\S]*\| before the step/);
    expect(main!.input).not.toContain("during the turn");
    expect(inbox!.input).toContain("| during the turn");
    // The inbox turn carries the step's turn context, as the main turn does.
    expect(inbox!.options.turn).toEqual(main!.options.turn);
    expect(await states()).toEqual(["received", "received"]);

    const events = await stores.events.read(state.run.id);
    const delivered = events.filter((e) => e.type === "agent.peer.delivered").map((e) => e.payload);
    expect(delivered).toEqual([
      expect.objectContaining({ mode: "prompt", redeliveries: 0 }),
      expect.objectContaining({ mode: "inbox-turn", redeliveries: 0 }),
    ]);
    // Both turns say where they started and ended, so a fork "at end" finds the inbox turn's end.
    const started = events.filter((e) => e.type === "agent.turn.started").map((e) => e.payload);
    const completed = events.filter((e) => e.type === "agent.turn.completed").map((e) => e.payload);
    expect(started.map((p) => (p as { forkPoint?: unknown }).forkPoint)).toEqual(["fp-0", "fp-1"]);
    expect(completed.map((p) => (p as { forkPoint?: unknown }).forkPoint)).toEqual(["fp-1", "fp-2"]);
  });

  it.each([
    ["the step's own turn, which gets no inbox turn after it", 1],
    ["an inbox turn", 2],
  ])("fails the step when its time limit ends %s (#2671)", async (_which, overLimit) => {
    const { send, delivery } = await setup();
    const sessions = fakeSessions(() => send("during the turn"), overLimit);
    const { orchestrator } = orchestrate(sessions.factory, delivery);
    const state = await orchestrator.startAndRun({ workflowId: "peers" });
    expect(sessions.prompts).toHaveLength(overLimit);
    expect(state.run.status).toBe("failed");
    expect(state.run.error?.code).toBe("STEP_TIMEOUT");
  });

  it("gives a participant revoked during its turn no inbox turn, and completes the step (#1856)", async () => {
    const { service, grant } = revocable();
    const { send, delivery, states } = await setup(service);
    // A message arrives during the turn, and then the owner loses peers.use.
    const sessions = fakeSessions(async () => {
      await send("arrived before the grant went");
      grant.held = false;
    });
    const { orchestrator } = orchestrate(sessions.factory, delivery);
    const state = await orchestrator.startAndRun({ workflowId: "peers" });
    expect(state.run.status, JSON.stringify(state.run.error)).toBe("completed");
    // Only the step's own prompt: the message waiting at the turn's end is never handed over.
    expect(sessions.prompts).toHaveLength(1);
    expect(sessions.prompts[0]!.input).not.toContain("arrived before the grant went");
    expect(await states()).toEqual(["undeliverable"]);
    const rx = (await service.participants(peerRunScopeId("run_ROOT"))).find((p) => p.participant.label === "rx")!;
    expect(rx.participant).toMatchObject({ state: "closed", closeReason: "revoked" });
  });

  it("gives no inbox turn past the run's turn limit (#2443), and keeps the message waiting", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "one-off-workflows");
    vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
    try {
      const { send, delivery, states } = await setup();
      const sessions = fakeSessions(() => send("during the turn"));
      const { orchestrator } = orchestrate(sessions.factory, delivery);
      const state = await orchestrator.startAndRun({ workflowId: "peers", turnLimit: { max: 1 } });
      expect(state.run.status, JSON.stringify(state.run.error)).toBe("completed");
      expect(sessions.prompts).toHaveLength(1);
      expect(await states()).toEqual(["pending"]);
    } finally {
      vi.unstubAllEnvs();
    }
  });

  it("still refuses a checkpoint claim for a participant closed for any other reason", async () => {
    const service = new FakePeerService();
    const { delivery, rx } = await setup(service);
    await service.close({ scopeId: rx.scopeId, participantId: rx.participantId, reason: "step-failed" });
    await expect(claimCheckpoint(delivery)).rejects.toMatchObject({ code: "PEER_CLOSED" });
    // Revoked: nothing to carry, and no refusal.
    const revoked = revocable();
    const live = await setup(revoked.service);
    revoked.grant.held = false;
    await expect(claimCheckpoint(live.delivery)).resolves.toBeUndefined();
    await expect(claimCheckpoint(live.delivery)).resolves.toBeUndefined();
  });
});
