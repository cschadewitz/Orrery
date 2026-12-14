/**
 * Checkpoint delivery inside an agent step (#376): `runAgentTurn` appends the framed block to the
 * main prompt, gives messages that arrived during the turn one inbox turn (with the step's turn
 * context, and with fork points, so the step still forks "at end"), and records
 * `agent.peer.delivered` for what was confirmed. The step's `peers` is set the way the
 * orchestrator's seam will set it; here a wrapping executor does it.
 */
import { describe, expect, it } from "vitest";
import { AgentRegistry, LocalHost, type AgentSession, type PromptOptions } from "@orrery/agents";
import {
  AgentSpecSchema,
  derivedPeerIdempotencyKey,
  parseWorkflow,
  peerRunScopeId,
  resolvePeerLimits,
  TemplateRegistry,
  WorkflowRegistry,
  type PeerCaller,
} from "@orrery/core";
import { memoryStores } from "@orrery/store";
import { FakePeerService } from "@orrery/testing";
import { builtinExecutors, LocalWorkspaceProvider, Orchestrator, type SessionFactory } from "../src/index.js";
import type { StepPeerDelivery } from "../src/peers/checkpoint.js";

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

async function setup() {
  const service = new FakePeerService();
  const scope = { kind: "run" as const, scopeId: peerRunScopeId("run_ROOT"), rootRunId: "run_ROOT" };
  const join = async (name: string): Promise<PeerCaller> => {
    const p = await service.register({
      scope,
      binding: { kind: "step", runId: "run_ROOT", delegationId: `step_${name}`, nodeId: name },
      groups: ["g"],
      label: name,
      ownerPrincipalId: "owner",
      attempt: { stepRunId: `step_${name}` },
      can: ["discover", "send", "receive"],
      deliveryMode: "checkpoint",
      steer: false,
      inboxTurns: 1,
    });
    return { scopeId: scope.scopeId, participantId: p.participantId, generation: p.generation };
  };
  const rx = await join("rx");
  const tx = await join("tx");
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
  return { send, delivery, states };
}

/** A forkable session that records each prompt, and runs `during` inside the first turn. */
function fakeSessions(during: () => Promise<unknown>) {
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
        return { stopReason: "end_turn", durationMs: 1, forkPoint: session.forkPoint };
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
});
