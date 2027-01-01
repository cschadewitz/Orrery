/**
 * The orchestrator's peer seam (#373): an agent step whose node selects `collaboration` is one
 * participant for the step visit, registered once its session opened, the same participant at the
 * next generation for a replaced session, and let go when the step ends. Inert with the flag off.
 */
import { chmod, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  AgentRegistry,
  LocalHost,
  openClaudeSdkSession,
  type AgentSession,
  type LocalMcpServer,
  type OpenSessionOptions,
} from "@orrery/agents";
import {
  AgentSpecSchema,
  OrreryError,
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
  type PeerShimLaunch,
  type PeerStepParticipant,
  type PeerStepSeat,
} from "../src/index.js";

beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration"));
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

  it("lets a node that may send and not receive join on a session that serves the tools, and only there", async () => {
    const { peers, service } = seam();
    const sendOnly = (step: string) =>
      peers.forStep({
        ...input,
        delegationId: step,
        stepRunId: step,
        collaboration: { ...collaboration(), can: ["send"], inboxTurns: 0 },
      });
    const reader = peers.forStep({ ...input, delegationId: "step_r", stepRunId: "step_r" });
    const { participantId: to } = await reader.opened(session("sess_r", ["orrery-peers"]), "local-a");
    const reporter = sendOnly("step_s");
    const registered = await reporter.opened(session("sess_s", ["orrery-peers"]), "local-a");
    expect(registered).toMatchObject({ deliveryMode: "none", can: ["send"] });
    await expect(
      service.send(reporter.caller()!, { to: [to], body: "done", idempotencyKey: "send-only-1" }),
    ).resolves.toMatchObject({ replayed: false });
    await expect(sendOnly("step_x").opened(session("sess_x"), "plain-acp")).rejects.toMatchObject({
      code: "PEER_UNSUPPORTED",
      details: { needs: ["send"] },
    });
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

  /** A shim whose launches record what happened to their tokens. */
  function recordingShim() {
    const launches: { seat: PeerStepSeat; bound: number[]; released: boolean }[] = [];
    const shim = async ({ seat }: { readonly seat: PeerStepSeat }): Promise<PeerShimLaunch> => {
      const launch = { seat, bound: [] as number[], released: false };
      launches.push(launch);
      return {
        command: "node",
        args: ["orrery", "mcp", "--toolset", "peers"],
        env: { T: String(launches.length) },
        bind: (generation) => (launch.bound.push(generation), !launch.released),
        release: () => void (launch.released = true),
      };
    };
    return { shim, launches };
  }

  /** A session whose live turn the test drives, as the ACP session reports it. */
  function turning(id: string) {
    let turn: string | undefined;
    const s = { ...session(id, ["orrery-peers"]), activeTurnId: () => turn };
    return { session: s, begin: (t: string) => (turn = t), end: () => (turn = undefined) };
  }

  const servers = () => [
    { name: "orrery-peers", tools: [], call: async () => ({ content: [] }) } as unknown as LocalMcpServer,
    { name: "other", tools: [], call: async () => ({ content: [] }) } as unknown as LocalMcpServer,
  ];

  it("binds the shim's token to the generation the open reserved, not one predicted before it", async () => {
    const service = new JournalPeerService({ journal: new InMemoryMailboxJournal() });
    const { shim, launches } = recordingShim();
    const peers = new PeerStepSeam({ service, collaboration: () => config, servers, shim });
    const first = peers.forStep(input);
    const [server, other] = first.servers();
    expect(other!.stdioFallback).toBeUndefined();
    expect(await server!.stdioFallback!()).toMatchObject({ env: { T: "1" } });
    // Launched before the session opens: no generation yet.
    expect(launches[0]!.seat).toMatchObject({ participantId: first.participantId, generation: 0 });
    await first.opened(session("sess_1", ["orrery-peers"]), "plain-acp");
    expect(launches[0]!.bound).toEqual([1]);

    // The next attempt's launch. Another session advances the participant meanwhile (generation 2),
    // so this open reserves generation 3: the token is bound to 3, which a prediction would miss.
    first.detach();
    const retry = peers.forStep({ ...input, stepRunId: "step_2" });
    const [next] = retry.servers();
    await next!.stdioFallback!();
    expect(launches[1]!.seat.generation).toBe(0);
    await service.advanceGeneration({
      scopeId: first.scopeId,
      participantId: first.participantId,
      attempt: { stepRunId: "step_other" },
      deliveryMode: "tools",
    });
    const opened = await retry.opened(session("sess_2", ["orrery-peers"]), "plain-acp");
    expect(opened.generation).toBe(3);
    expect(launches[1]!.bound).toEqual([3]);
    expect(launches[1]!.released).toBe(false);
    await retry.close("step-completed");
    await expect(next!.stdioFallback!()).rejects.toMatchObject({ code: "PEER_CLOSED" });
  });

  it("revokes the launch's token when the open fails, or the step lets go before it opens", async () => {
    const service = new JournalPeerService({ journal: new InMemoryMailboxJournal() });
    const { shim, launches } = recordingShim();
    const refusing = new PeerStepSeam({
      service,
      collaboration: () => config,
      servers,
      shim,
      refusal: () => new OrreryError("PEER_UNAVAILABLE", "refused"),
    });
    const refused = refusing.forStep(input);
    await refused.servers()[0]!.stdioFallback!();
    await expect(refused.opened(session("sess_1", ["orrery-peers"]), "plain-acp")).rejects.toMatchObject({
      code: "PEER_UNAVAILABLE",
    });
    expect(launches[0]).toMatchObject({ bound: [], released: true });

    const peers = new PeerStepSeam({ service, collaboration: () => config, servers, shim });
    const cancelled = peers.forStep({ ...input, stepRunId: "step_2", delegationId: "step_2" });
    await cancelled.servers()[0]!.stdioFallback!();
    cancelled.detach();
    expect(launches[1]).toMatchObject({ bound: [], released: true });
  });

  it("answers a shim call's turn from the session's own live turn, and never the next turn", async () => {
    const service = new JournalPeerService({ journal: new InMemoryMailboxJournal() });
    const { shim } = recordingShim();
    const peers = new PeerStepSeam({ service, collaboration: () => config, servers, shim });
    const step = peers.forStep(input);
    await step.servers()[0]!.stdioFallback!();
    const s = turning("sess_1");
    const seat = { participantId: step.participantId, generation: 1, stepRunId: "step_1" };
    expect(peers.turnOf(seat)).toBeUndefined();
    await step.opened(s.session, "plain-acp");
    // Open, but no turn running: a call is outside a turn.
    expect(peers.turnOf(seat)).toBeUndefined();
    s.begin("turn-a");
    const captured = peers.turnOf(seat);
    expect(captured).toBe("turn-a");
    // A call that arrived in turn-a is still running when turn-a ends and turn-b starts: the turn
    // it was captured with is not the live one, so its answer is withheld rather than given to turn-b.
    s.end();
    expect(peers.turnOf(seat)).toBeUndefined();
    s.begin("turn-b");
    expect(peers.turnOf(seat)).toBe("turn-b");
    expect(peers.turnOf(seat)).not.toBe(captured);
    // Another generation or step never gets this step's turn.
    expect(peers.turnOf({ ...seat, generation: 2 })).toBeUndefined();
    expect(peers.turnOf({ ...seat, stepRunId: "step_9" })).toBeUndefined();
    // The step puts its session back (to a pool): that session's later turns are not this step's.
    step.sessionReleased(s.session);
    expect(peers.turnOf(seat)).toBeUndefined();
  });

  it("finds no turn once the step detaches or closes, even while the session still runs one", async () => {
    const service = new JournalPeerService({ journal: new InMemoryMailboxJournal() });
    const peers = new PeerStepSeam({ service, collaboration: () => config, servers });
    const seat = (step: PeerStepParticipant, generation: number) => ({
      participantId: step.participantId,
      generation,
      stepRunId: step.input.stepRunId,
    });
    const a = peers.forStep(input);
    const sa = turning("sess_1");
    await a.opened(sa.session, "plain-acp");
    sa.begin("turn-1");
    expect(peers.turnOf(seat(a, 1))).toBe("turn-1");
    a.detach();
    expect(peers.turnOf(seat(a, 1))).toBeUndefined();
    const b = peers.forStep({ ...input, stepRunId: "step_2" });
    const sb = turning("sess_2");
    await b.opened(sb.session, "plain-acp");
    sb.begin("turn-2");
    expect(peers.turnOf(seat(b, 2))).toBe("turn-2");
    await b.close("step-completed");
    expect(peers.turnOf(seat(b, 2))).toBeUndefined();
  });

  it("revokes a bound shim's token with the session it was issued for, while the participant stays registered", async () => {
    const service = new JournalPeerService({ journal: new InMemoryMailboxJournal() });
    const { shim, launches } = recordingShim();
    const peers = new PeerStepSeam({ service, collaboration: () => config, servers, shim });

    // The step puts its session back (to a pool, or closed it): the token ends there, although the
    // participant is still open at that generation.
    const step = peers.forStep(input);
    await step.servers()[0]!.stdioFallback!();
    const first = turning("sess_1");
    await step.opened(first.session, "plain-acp");
    expect(launches[0]).toMatchObject({ bound: [1], released: false });
    step.sessionReleased(turning("sess_other").session);
    expect(launches[0]!.released).toBe(false);
    step.sessionReleased(first.session);
    expect(launches[0]!.released).toBe(true);
    expect(step.seat()?.generation).toBe(1);

    // A replaced session in the same step: the earlier session's shim is let go at the new open.
    await step.servers()[0]!.stdioFallback!();
    await step.opened(turning("sess_2").session, "plain-acp");
    await step.servers()[0]!.stdioFallback!();
    await step.opened(turning("sess_3").session, "plain-acp");
    expect(launches.slice(1).map((l) => [l.bound, l.released])).toEqual([
      [[2], true],
      [[3], false],
    ]);

    // A retry follows, or the run paused at a gate: the step detaches and the participant stays
    // registered for the next drive, but the token of the session it held ends now.
    step.detach();
    expect(launches[2]!.released).toBe(true);
    const [snapshot] = await service.participants(step.scopeId);
    expect(snapshot!.participant.state).not.toBe("closed");

    // And a close lets the bound one go too.
    const next = peers.forStep({ ...input, stepRunId: "step_2" });
    await next.servers()[0]!.stdioFallback!();
    await next.opened(turning("sess_4").session, "plain-acp");
    expect(launches[3]).toMatchObject({ bound: [4], released: false });
    await next.close("step-completed");
    expect(launches[3]!.released).toBe(true);
  });
});

describe("the orchestrator's peers seam", () => {
  function fixture(
    can = "[discover, send, receive]",
    route: { open?: (o: OpenSessionOptions) => Promise<AgentSession>; realTools?: boolean } = {},
  ) {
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
    collaboration: { group: build-team, can: ${can} }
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
        if (route.open) return route.open(o);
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
      ...(route.realTools
        ? {}
        : {
            servers: ({ seat }: { seat: () => PeerStepSeat | undefined }) => [
              {
                name: "orrery-peers",
                tools: [],
                seat,
                call: async () => ({ content: [] }),
              } as unknown as LocalMcpServer,
            ],
          }),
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

  it("runs a step that may send and not receive to its end: nothing is claimed for its prompts", async () => {
    const t = fixture("[send]");
    t.orchestrator.peers = t.peers;
    const runId = await t.orchestrator.startRun({ workflowId: "team" });
    const state = await t.orchestrator.run(runId);
    expect(state.run.status, JSON.stringify(state.run.error)).toBe("completed");
    expect(t.seen[0]).toMatchObject({ can: ["send"] });
    const [snapshot] = await t.service.participants(peerRunScopeId(runId));
    expect(snapshot!.participant).toMatchObject({ deliveryMode: "none", closeReason: "step-completed" });
  });

  /** A real Claude Agent SDK session, its tools in Orrery's own process, over a stand-in for the `claude` program. */
  describe.skipIf(process.platform === "win32")("on the Claude Agent SDK route, whose tools are in process", () => {
    const STAND_IN = fileURLToPath(new URL("../../agents/test/fixtures/claude-sdk-stand-in.mjs", import.meta.url));
    let dir: string;
    beforeEach(async () => {
      dir = await realpath(await mkdtemp(join(tmpdir(), "orrery-peers-sdk-")));
      await writeFile(join(dir, "claude"), `#!/bin/sh\nexec "${process.execPath}" "${STAND_IN}" "$@"\n`);
      await chmod(join(dir, "claude"), 0o755);
    });
    afterEach(() => rm(dir, { recursive: true, force: true }));
    const log = () => readFile(join(dir, "claude.log"), "utf8").catch(() => "");
    const open = (offered: boolean) => (o: OpenSessionOptions) =>
      openClaudeSdkSession({
        agent: { id: o.agent.id, cancelGraceMs: 2_000 },
        hostId: "local",
        cwd: dir,
        host: new LocalHost({ id: "local", type: "local" }),
        preflight: {
          executable: join(dir, "claude"),
          env: { PATH: process.env.PATH ?? "", STAND_IN_LOG: join(dir, "claude.log"), STAND_IN_MCP_EARLY: "orrery" },
        },
        ...(offered ? { peerTools: o.localMcpServers?.find((server) => server.name === "orrery-peers") } : {}),
        startupTimeoutMs: 10_000,
        exitGraceMs: 1_000,
        logger: silentLogger,
      });

    it("runs a step that may send and not receive, offered `peer_send` and no inbox tool", async () => {
      const t = fixture("[send]", { open: open(true), realTools: true });
      t.orchestrator.peers = t.peers;
      const { run } = await t.orchestrator.startAndRun({ workflowId: "team" });
      expect(run.status, JSON.stringify(run.error)).toBe("completed");
      const [snapshot] = await t.service.participants(peerRunScopeId(run.id));
      expect(snapshot!.participant).toMatchObject({ deliveryMode: "none", closeReason: "step-completed" });
      expect(await log()).toContain('"name":"peer_send"');
      expect(await log()).not.toContain('"name":"inbox_read"');
    });

    it("refuses it before any prompt when that session got no peer tools", async () => {
      const t = fixture("[send]", { open: open(false), realTools: true });
      t.orchestrator.peers = t.peers;
      const { run } = await t.orchestrator.startAndRun({ workflowId: "team" });
      expect(run.status).toBe("failed");
      expect(JSON.stringify(run.error)).toContain("work");
      expect(await t.service.participants(peerRunScopeId(run.id))).toEqual([]);
      expect(await log()).not.toContain('"type":"user"');
    });
  });

  it("does nothing with the flag off", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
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
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    expect(createPeerRuntime({ stores: orc.stores, orchestrator: orc, collaboration: () => config })).toBeUndefined();
    vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration");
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
