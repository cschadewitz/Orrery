/**
 * Peer collaboration wired end to end in the engine (integration of workstreams A and B; #373,
 * #376, #1854, #1855): the seam serves workstream B's one `orrery-peers` server by default, enrolled
 * at the generation its session's open registered; the step's checkpoint view settles that
 * server's receipts at turn end; the shim reaches the same handlers; a node that opted in to
 * steering gets `liveSteer` and a live delivery an operator's guidance goes through.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  AgentRegistry,
  LocalHost,
  PEER_TOOL_REFUSALS,
  type AgentSession,
  type OpenSessionOptions,
  type PromptOptions,
  type SessionUpdateEvent,
  type SteerOptions,
} from "@orrery/agents";
import {
  AgentSpecSchema,
  derivedPeerIdempotencyKey,
  parseWorkflow,
  peerRunScopeId,
  resolveNodeCollaboration,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  type PeerCaller,
  type PeerCollaborationConfig,
} from "@orrery/core";
import { InMemoryMailboxJournal, memoryStores } from "@orrery/store";
import { JournalPeerService, LocalWorkspaceProvider, Orchestrator, PeerStepSeam } from "../src/index.js";

beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration"));
afterEach(() => vi.unstubAllEnvs());

const config: PeerCollaborationConfig = { groups: { "build-team": { maxParticipants: 8 } } };
const resolved = (steer = false) => {
  const r = resolveNodeCollaboration(config, {
    group: "build-team",
    can: ["discover", "send", "receive"],
    ...(steer ? { steer: true } : {}),
  });
  if (!r.ok) throw new Error("fixture");
  return r.value;
};

function session(id: string, served: readonly string[] = [], extra: Partial<AgentSession> = {}): AgentSession {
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
    ...extra,
  };
}

const text = (result: { content: { text: string }[] }) => result.content.map((c) => c.text).join("");
const signal = () => new AbortController().signal;

describe("the seam's default orrery-peers server (workstream B's peerSessionTools)", () => {
  const input = {
    rootRunId: "run_ROOT",
    ownerPrincipalId: "owner",
    runId: "run_ROOT",
    stepRunId: "step_1",
    delegationId: "step_1",
    nodeId: "work",
    label: "work",
    collaboration: resolved(),
  };

  async function fixture() {
    const service = new JournalPeerService({ journal: new InMemoryMailboxJournal() });
    const seam = new PeerStepSeam({ service, collaboration: () => config });
    const scope = { kind: "run" as const, scopeId: peerRunScopeId("run_ROOT"), rootRunId: "run_ROOT" };
    const other = await service.register({
      scope,
      binding: { kind: "step", runId: "run_ROOT", delegationId: "step_tx", nodeId: "tx" },
      groups: ["build-team"],
      label: "tx",
      ownerPrincipalId: "owner",
      attempt: { stepRunId: "step_tx" },
      can: ["discover", "send", "receive"],
      deliveryMode: "tools",
      steer: false,
      inboxTurns: 1,
    });
    const tx: PeerCaller = { scopeId: scope.scopeId, participantId: other.participantId, generation: 1 };
    return { service, seam, tx };
  }

  it("answers only once the open enrolled it, at that open's generation", async () => {
    const { seam, tx } = await fixture();
    const participant = seam.forStep(input);
    const [server] = participant.servers();
    expect(server!.name).toBe("orrery-peers");
    // Before the session opened: no participant to speak for.
    const early = await server!.call("peers_list", {}, signal(), { turnId: "t1" });
    expect(early.isError).toBe(true);
    expect(text(early)).toBe(PEER_TOOL_REFUSALS.notParticipant);
    await participant.opened(session("sess_1", ["orrery-peers"]), "local-a");
    const listed = await server!.call("peers_list", {}, signal(), { turnId: "t1" });
    expect(listed.isError).toBeFalsy();
    expect(JSON.parse(text(listed)).peers.map((p: { id: string }) => p.id)).toEqual([tx.participantId]);

    // A replaced session takes the next generation; the first session's server is now stale.
    const again = seam.forStep({ ...input, stepRunId: "step_1b" });
    const [second] = again.servers();
    await again.opened(session("sess_2", ["orrery-peers"]), "local-a");
    const stale = await server!.call("peers_list", {}, signal(), { turnId: "t2" });
    expect(stale.isError).toBe(true);
    const fresh = await second!.call("peers_list", {}, signal(), { turnId: "t2" });
    expect(fresh.isError).toBeFalsy();
  });

  it("settles what inbox_read handed out at the step's turn end, and lends the shim the same handlers", async () => {
    const { service, seam, tx } = await fixture();
    const participant = seam.forStep(input);
    const [server] = participant.servers();
    await participant.opened(session("sess_1", ["orrery-peers"]), "local-a");
    const sent = await service.send(tx, {
      to: [participant.participantId],
      body: "q",
      idempotencyKey: derivedPeerIdempotencyKey(tx.participantId, 1, "x"),
    });
    const read = await server!.call("inbox_read", {}, signal(), { turnId: "t1" });
    expect(JSON.parse(text(read)).messages).toHaveLength(1);
    const state = async () =>
      (await service.message(peerRunScopeId("run_ROOT"), sent.messageId))?.deliveries[participant.participantId]?.state;
    expect(await state()).toBe("claimed");
    // The shim's route reaches these same handlers, only for the open participant at its generation.
    const binding = { participantId: participant.participantId, generation: 1, stepRunId: "step_1" };
    expect(seam.handlersOf(binding)).toBe((server as unknown as { handlers: unknown }).handlers);
    expect(seam.handlersOf({ ...binding, generation: 2 })).toBeUndefined();
    // The turn ended without an acknowledgment: back to pending, as possibly delivered.
    await participant.delivery().settleReceipts!();
    expect(await state()).toBe("pending");
    await participant.close("step-completed");
    expect(seam.handlersOf(binding)).toBeUndefined();
  });

  it("refuses a session that cannot carry the tools for a node that may send (peerSessionRefusal)", async () => {
    const { seam } = await fixture();
    const participant = seam.forStep(input);
    participant.servers();
    await expect(participant.opened(session("sess_1", []), "plain-acp")).rejects.toMatchObject({
      code: "PEER_UNSUPPORTED",
    });
  });
});

describe("the orchestrator with the default server and steering", () => {
  function fixture(steer: boolean) {
    const registry = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" }));
    registry.addAgent(AgentSpecSchema.parse({ id: "local-a", command: "unused", sessionMode: "per-run" }));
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
    collaboration: { group: build-team, can: [discover, send, receive]${steer ? ", steer: true" : ""} }
  done: { type: end }
edges: [{ from: work, to: done }]
`),
    );
    const opened: OpenSessionOptions[] = [];
    const steered: { text: string; options: SteerOptions | undefined }[] = [];
    const during: Record<string, unknown> = {};
    const orchestrator: Orchestrator = new Orchestrator({
      stores: memoryStores(),
      logger: silentLogger,
      agents: registry,
      workflows,
      templates: new TemplateRegistry(),
      workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
      sessionFactory: async (o: OpenSessionOptions) => {
        opened.push(o);
        const served = (o.localMcpServers ?? []).map((server) => server.name);
        const listeners = new Set<(e: SessionUpdateEvent) => void>();
        const server = o.localMcpServers?.find((x) => x.name === "orrery-peers");
        return session("sess_1", served, {
          agentId: o.agent.id,
          onUpdate: (listener) => {
            listeners.add(listener);
            return () => listeners.delete(listener);
          },
          steer: async (text, options) => {
            steered.push({ text, options });
            return { outcome: "steered" as const };
          },
          prompt: async () => {
            // The turn is under way: live delivery opens on the session's first update.
            for (const listener of listeners)
              listener({
                sessionId: "sess_1",
                raw: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "working" } },
                summary: { kind: "agent_message", text: "working" },
                at: Date.now(),
              } as unknown as SessionUpdateEvent);
            during.listed = server ? await server.call("peers_list", {}, signal(), { turnId: "turn" }) : undefined;
            const runId = during.runId as string;
            const step = Object.values((await orchestrator.getState(runId)).steps)[0];
            during.steer = await orchestrator
              .peerOperatorSteer({
                runId,
                stepRunId: step!.id,
                principalId: "op",
                text: "look at the tests first",
              })
              .catch((error: { code?: string }) => ({ error: error.code }));
            return { stopReason: "end_turn" as const, durationMs: 1 };
          },
        });
      },
    });
    const service = new JournalPeerService({ journal: new InMemoryMailboxJournal() });
    orchestrator.peers = new PeerStepSeam({ service, collaboration: () => config });
    const audit: unknown[] = [];
    orchestrator.peerLiveAudit = (entry) => audit.push(entry);
    return { orchestrator, opened, steered, during, audit, service };
  }

  it("serves the step's own orrery-peers, asks for liveSteer, and steers an operator's guidance into the turn", async () => {
    const t = fixture(true);
    const runId = await t.orchestrator.startRun({ workflowId: "team" });
    t.during.runId = runId;
    const state = await t.orchestrator.run(runId);
    expect(state.run.error).toBeUndefined();
    expect(state.run.status).toBe("completed");
    expect(t.opened[0]).toMatchObject({ liveSteer: true });
    expect(t.opened[0]!.localMcpServers?.map((s) => s.name)).toEqual(["orrery-peers"]);
    // The step's own server answered as its registered participant during the turn.
    expect((t.during.listed as { isError?: boolean }).isError).toBeFalsy();
    expect(t.during.steer).toEqual({ outcome: "steered", messageIds: [] });
    expect(t.steered).toEqual([{ text: "look at the tests first", options: { from: "person" } }]);
    expect(t.audit).toEqual([
      expect.objectContaining({ source: "operator", principalId: "op", outcome: "steered", bytes: 23 }),
    ]);
  });

  it("gives a node that did not opt in no live delivery and no liveSteer", async () => {
    const t = fixture(false);
    const runId = await t.orchestrator.startRun({ workflowId: "team" });
    t.during.runId = runId;
    await t.orchestrator.run(runId);
    expect(t.opened[0]!.liveSteer).toBeUndefined();
    expect(t.during.steer).toMatchObject({ outcome: "refused", code: "NOT_SUPPORTED" });
    expect(t.steered).toEqual([]);
  });

  it("answers RUN_STATE for a step it does not drive, and fails an artifact reference closed", async () => {
    const t = fixture(true);
    await expect(
      t.orchestrator.peerOperatorSteer({ runId: "run_X", stepRunId: "step_X", principalId: "op", text: "hi" }),
    ).rejects.toMatchObject({ code: "RUN_STATE" });
    expect(
      await t.orchestrator.peerArtifactVisible({ artifactId: "art_1" }, { binding: { kind: "step", runId: "run_X" } }),
    ).toBe(false);
  });

  it("does nothing with the flag off", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const t = fixture(true);
    const runId = await t.orchestrator.startRun({ workflowId: "team" });
    t.during.runId = runId;
    await t.orchestrator.run(runId);
    expect(t.opened[0]!.localMcpServers ?? []).toEqual([]);
    expect(t.opened[0]!.liveSteer).toBeUndefined();
    expect(t.during.steer).toEqual({ error: "RUN_STATE" });
  });
});

describe("a delegated step in a collaboration group (#376)", () => {
  function fixture(group: string) {
    const registry = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" }));
    registry.addAgent(
      AgentSpecSchema.parse({
        id: "to-remote",
        type: "orrery-daemon",
        command: "",
        workflow: "remote-task",
        profile: "box",
      }),
    );
    const workflows = new WorkflowRegistry();
    workflows.register(
      parseWorkflow(`
id: team
name: team
start: work
nodes:
  work:
    type: agent
    agent: to-remote
    prompt: "Go."
    collaboration: { group: ${group}, can: [discover, send, receive] }
  done: { type: end }
edges: [{ from: work, to: done }]
`),
    );
    const opened: OpenSessionOptions[] = [];
    const turns: (PromptOptions | undefined)[] = [];
    const orchestrator = new Orchestrator({
      stores: memoryStores(),
      logger: silentLogger,
      agents: registry,
      workflows,
      templates: new TemplateRegistry(),
      workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
      sessionFactory: async (o: OpenSessionOptions) => {
        opened.push(o);
        return session("sess_1", [], {
          agentId: o.agent.id,
          prompt: async (_input, options) => {
            turns.push(options);
            return { stopReason: "end_turn" as const, durationMs: 1 };
          },
        });
      },
    });
    const service = new JournalPeerService({ journal: new InMemoryMailboxJournal() });
    const two: PeerCollaborationConfig = {
      groups: { "build-team": { maxParticipants: 8 }, review: { maxParticipants: 8 } },
    };
    orchestrator.peers = new PeerStepSeam({ service, collaboration: () => two });
    return { orchestrator, opened, turns, service };
  }

  it("registers no participant here and hands its session the group to bridge", async () => {
    const t = fixture("build-team");
    const state = await t.orchestrator.startAndRun({ workflowId: "team" });
    expect(state.run.error).toBeUndefined();
    expect(state.run.status).toBe("completed");
    // No orrery-peers server: the remote daemon's own step is the participant.
    expect(t.opened[0]!.localMcpServers ?? []).toEqual([]);
    expect(t.turns[0]?.turn?.collaboration).toEqual({
      scope: { scopeId: peerRunScopeId(state.run.id), rootRunId: state.run.id },
      group: "build-team",
      ownerPrincipalId: expect.any(String),
      limits: { maxBatchMessages: expect.any(Number), maxBatchBytes: expect.any(Number) },
    });
    expect(await t.service.participants(peerRunScopeId(state.run.id))).toEqual([]);
  });

  it("fails a delegated step that names more than one group: one bridge carries one group", async () => {
    const t = fixture("[build-team, review]");
    const state = await t.orchestrator.startAndRun({ workflowId: "team" });
    expect(state.run.status).toBe("failed");
    expect(JSON.stringify(state)).toContain("PEER_UNSUPPORTED");
    expect(t.turns).toEqual([]);
  });
});
