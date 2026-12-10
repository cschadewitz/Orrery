/**
 * The orchestrator's peer seam (#373): an agent step whose node selects `collaboration` is one
 * participant for the step visit, registered once its session opened, the same participant at the
 * next generation for a replaced session, and let go when the step ends. Inert with the flag off.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  AgentRegistry,
  LocalHost,
  type AgentSession,
  type LocalMcpServer,
  type OpenSessionOptions,
} from "@orrery/agents";
import {
  AgentSpecSchema,
  parseWorkflow,
  peerRunScopeId,
  resolveNodeCollaboration,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  type PeerCollaborationConfig,
} from "@orrery/core";
import { InMemoryMailboxJournal, memoryStores } from "@orrery/store";
import {
  createPeerRuntime,
  JournalPeerService,
  LocalWorkspaceProvider,
  Orchestrator,
  PeerStepSeam,
  type PeerStepSeat,
} from "../src/index.js";

beforeEach(() => vi.stubEnv("ORRERY_INCUBATING", "peer-collaboration"));
afterEach(() => vi.unstubAllEnvs());

const config: PeerCollaborationConfig = { groups: { "build-team": { maxParticipants: 8 } } };
const collaboration = () => {
  const resolved = resolveNodeCollaboration(config, { group: "build-team", can: ["discover", "send", "receive"] });
  if (!resolved.ok) throw new Error("fixture");
  return resolved.value;
};

function session(id: string, served: readonly string[] = []): AgentSession {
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
    prompt: async () => ({ stopReason: "end_turn" as const, durationMs: 1 }),
    onUpdate: () => () => {},
    cancel: async () => {},
    close: async () => {},
    ...({ servedLocalMcpServers: served } as object),
  };
}

function seam() {
  const service = new JournalPeerService({ journal: new InMemoryMailboxJournal() });
  const seats: (() => PeerStepSeat | undefined)[] = [];
  const peers = new PeerStepSeam({
    service,
    collaboration: () => config,
    servers: ({ seat }) => {
      seats.push(seat);
      return [{ name: "orrery-peers", tools: [], call: async () => ({ content: [] }) } as unknown as LocalMcpServer];
    },
  });
  return { service, peers, seats };
}

describe("PeerStepSeam", () => {
  const input = {
    rootRunId: "run_ROOT",
    ownerPrincipalId: "owner",
    runId: "run_ROOT",
    stepRunId: "step_1",
    delegationId: "step_1",
    nodeId: "work",
    label: "work",
    collaboration: collaboration(),
  };

  it("answers no seat before the session opened, then the registered participant", async () => {
    const { peers, seats } = seam();
    const participant = peers.forStep(input);
    expect(participant.servers()).toHaveLength(1);
    expect(seats[0]!()).toBeUndefined();
    await participant.opened(session("sess_1", ["orrery-peers"]), "local-a");
    expect(seats[0]!()).toMatchObject({
      participantId: participant.participantId,
      generation: 1,
      can: input.collaboration.can,
    });
    expect(participant.delivery().caller()).toEqual({
      scopeId: peerRunScopeId("run_ROOT"),
      participantId: participant.participantId,
      generation: 1,
    });
  });

  it("keeps a retried or replaced session's identity at the next generation", async () => {
    const { peers, service } = seam();
    const first = peers.forStep(input);
    await first.opened(session("sess_1", ["orrery-peers"]), "local-a");
    // A replaced session of the same attempt, then the next attempt: same address, next generations.
    await first.opened(session("sess_2", ["orrery-peers"]), "local-a");
    expect(first.caller()?.generation).toBe(2);
    const retry = peers.forStep({ ...input, stepRunId: "step_2" });
    expect(retry.participantId).toBe(first.participantId);
    await retry.opened(session("sess_3", ["orrery-peers"]), "local-a");
    expect(retry.caller()?.generation).toBe(3);
    expect(await service.discover(first.caller()!).catch((error: { code: string }) => error.code)).toBe("PEER_STALE");
  });

  it("reads the delivery mode from what the session serves, and refuses a sender without tools", async () => {
    const { peers, service } = seam();
    const sender = peers.forStep(input);
    await expect(sender.opened(session("sess_1"), "plain-acp")).rejects.toMatchObject({ code: "PEER_UNSUPPORTED" });
    const receiveOnly = collaboration();
    const reader = peers.forStep({
      ...input,
      delegationId: "step_r",
      stepRunId: "step_r",
      nodeId: "reader",
      collaboration: { ...receiveOnly, can: ["receive"] },
    });
    const registered = await reader.opened(session("sess_r"), "plain-acp");
    expect(registered.deliveryMode).toBe("checkpoint");
    expect(await service.participants(reader.scopeId)).toHaveLength(1);
  });

  it("closes once, and never reopens", async () => {
    const { peers, service } = seam();
    const participant = peers.forStep(input);
    await participant.opened(session("sess_1", ["orrery-peers"]), "local-a");
    await participant.close("step-completed");
    await participant.close("run-ended");
    expect(participant.seat()).toBeUndefined();
    const [snapshot] = await service.participants(participant.scopeId);
    expect(snapshot!.participant).toMatchObject({ state: "closed", closeReason: "step-completed" });
    await expect(participant.opened(session("sess_2", ["orrery-peers"]), "local-a")).rejects.toMatchObject({
      code: "PEER_CLOSED",
    });
  });
});

describe("the stdio shim seam (#1855)", () => {
  const input = {
    rootRunId: "run_ROOT",
    ownerPrincipalId: "owner",
    runId: "run_ROOT",
    stepRunId: "step_1",
    delegationId: "step_1",
    nodeId: "work",
    label: "work",
    collaboration: collaboration(),
  };

  it("offers a stdio fallback for the peer server, for the generation the session will hold", async () => {
    const service = new JournalPeerService({ journal: new InMemoryMailboxJournal() });
    const asked: PeerStepSeat[] = [];
    const peers = new PeerStepSeam({
      service,
      collaboration: () => config,
      servers: () => [
        { name: "orrery-peers", tools: [], call: async () => ({ content: [] }) } as unknown as LocalMcpServer,
        { name: "other", tools: [], call: async () => ({ content: [] }) } as unknown as LocalMcpServer,
      ],
      shim: async ({ seat }) => {
        asked.push(seat);
        return { command: "node", args: ["orrery", "mcp", "--toolset", "peers"], env: { T: String(seat.generation) } };
      },
    });
    const first = peers.forStep(input);
    const [server, other] = first.servers();
    expect(other!.stdioFallback).toBeUndefined();
    expect(await server!.stdioFallback!()).toMatchObject({ env: { T: "1" } });
    expect(peers.turnOf({ participantId: first.participantId, generation: 1, stepRunId: "step_1" })).toBeUndefined();
    await first.opened(session("sess_1", ["orrery-peers"]), "plain-acp");
    expect(peers.turnOf({ participantId: first.participantId, generation: 1, stepRunId: "step_1" })).toBe(
      "peer-step:step_1",
    );
    // The next attempt's session: the shim's token is for the generation it will advance to.
    const retry = peers.forStep({ ...input, stepRunId: "step_2" });
    const [next] = retry.servers();
    expect(await next!.stdioFallback!()).toMatchObject({ env: { T: "2" } });
    expect(asked.map((seat) => [seat.participantId, seat.generation, seat.stepRunId])).toEqual([
      [first.participantId, 1, "step_1"],
      [first.participantId, 2, "step_2"],
    ]);
    await retry.opened(session("sess_2", ["orrery-peers"]), "plain-acp");
    expect(peers.turnOf({ participantId: first.participantId, generation: 1, stepRunId: "step_1" })).toBeUndefined();
    expect(peers.turnOf({ participantId: first.participantId, generation: 2, stepRunId: "step_2" })).toBe(
      "peer-step:step_2",
    );
    await retry.close("step-completed");
    expect(peers.turnOf({ participantId: first.participantId, generation: 2, stepRunId: "step_2" })).toBeUndefined();
    await expect(next!.stdioFallback!()).rejects.toMatchObject({ code: "PEER_CLOSED" });
  });
});

describe("the orchestrator's peers seam", () => {
  function fixture() {
    const registry = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" }));
    registry.addAgent(AgentSpecSchema.parse({ id: "local-a", command: "unused" }));
    const workflows = new WorkflowRegistry();
    workflows.register(
      parseWorkflow(`
id: team
name: team
start: work
nodes:
  work:
    type: agent
    agent: local-a
    prompt: "Go."
    collaboration: { group: build-team, can: [discover, send, receive] }
  done: { type: end }
edges: [{ from: work, to: done }]
`),
    );
    const opened: OpenSessionOptions[] = [];
    const seen: (PeerStepSeat | undefined)[] = [];
    const orchestrator = new Orchestrator({
      stores: memoryStores(),
      logger: silentLogger,
      agents: registry,
      workflows,
      templates: new TemplateRegistry(),
      workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
      sessionFactory: async (o: OpenSessionOptions) => {
        opened.push(o);
        const served = (o.localMcpServers ?? []).map((server) => server.name);
        const s = session("sess_1", served);
        return {
          ...s,
          agentId: o.agent.id,
          prompt: async () => {
            const server = o.localMcpServers?.find((x) => x.name === "orrery-peers") as unknown as
              { seat: () => PeerStepSeat | undefined } | undefined;
            seen.push(server?.seat());
            return { stopReason: "end_turn" as const, durationMs: 1 };
          },
        };
      },
    });
    const service = new JournalPeerService({ journal: new InMemoryMailboxJournal() });
    const peers = new PeerStepSeam({
      service,
      collaboration: () => config,
      servers: ({ seat }) => [
        { name: "orrery-peers", tools: [], seat, call: async () => ({ content: [] }) } as unknown as LocalMcpServer,
      ],
    });
    return { orchestrator, opened, seen, service, peers };
  }

  it("registers the step's participant at its session, serves its seat, and closes it when the step completes", async () => {
    const t = fixture();
    t.orchestrator.peers = t.peers;
    const runId = await t.orchestrator.startRun({ workflowId: "team" });
    const state = await t.orchestrator.run(runId);
    expect(state.run.status).toBe("completed");
    expect(t.opened[0]!.localMcpServers?.map((server) => server.name)).toContain("orrery-peers");
    expect(t.seen[0]).toMatchObject({ runId, generation: 1, can: ["discover", "send", "receive"] });
    const [snapshot] = await t.service.participants(peerRunScopeId(runId));
    expect(snapshot!.participant).toMatchObject({
      state: "closed",
      closeReason: "step-completed",
      deliveryMode: "tools",
      groups: ["build-team"],
      binding: { kind: "step", runId, nodeId: "work" },
    });
  });

  it("does nothing with the flag off", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "");
    const t = fixture();
    t.orchestrator.peers = t.peers;
    const runId = await t.orchestrator.startRun({ workflowId: "team" });
    await t.orchestrator.run(runId);
    expect(t.opened[0]!.localMcpServers ?? []).toEqual([]);
    expect(await t.service.participants(peerRunScopeId(runId))).toEqual([]);
  });
});

describe("createPeerRuntime", () => {
  const orchestrator = () =>
    new Orchestrator({
      stores: memoryStores(),
      logger: silentLogger,
      agents: new AgentRegistry(),
      workflows: new WorkflowRegistry(),
      templates: new TemplateRegistry(),
      workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    });

  it("is nothing with the flag off, and refuses a store that cannot keep a mailbox durably", () => {
    const orc = orchestrator();
    vi.stubEnv("ORRERY_INCUBATING", "");
    expect(createPeerRuntime({ stores: orc.stores, orchestrator: orc, collaboration: () => config })).toBeUndefined();
    vi.stubEnv("ORRERY_INCUBATING", "peer-collaboration");
    expect(() => createPeerRuntime({ stores: orc.stores, orchestrator: orc, collaboration: () => config })).toThrow(
      expect.objectContaining({ code: "PEER_UNAVAILABLE" }),
    );
  });

  it("gives the orchestrator its seam once recovered, and takes it back at stop", async () => {
    const orc = orchestrator();
    const runtime = createPeerRuntime({
      stores: orc.stores,
      orchestrator: orc,
      collaboration: () => config,
      allowMemory: true,
    })!;
    expect(orc.peers).toBeUndefined();
    expect(await runtime.start()).toEqual({ scopes: 0, swept: 0, closed: 0 });
    expect(orc.peers).toBe(runtime.seam);
    expect(await orc.peerRunStatus("run_NOPE")).toBe("missing");
    orc.peerWriteFence("run_NOPE");
    await runtime.stop();
    expect(orc.peers).toBeUndefined();
  });
});
