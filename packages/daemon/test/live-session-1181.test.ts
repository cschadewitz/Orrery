/**
 * `runs.liveSession` and `runs.controlSession` (#1144's methods, #1181 at protocol 2.70 on the held Codex branch): a running step's live
 * agent session over `dispatch`, against a real interpreter. The session is a fake that offers
 * live controls and holds its turn open until the test lets it end.
 */
import { tmpdir } from "node:os";
import { describe, expect, it } from "vitest";
import {
  AgentRegistry,
  LocalHost,
  type AgentSession,
  type LiveSessionControl,
  type LiveSessionDiagnostics,
} from "@orrery/agents";
import {
  AgentSpecSchema,
  FakeClock,
  OrreryError,
  TemplateRegistry,
  WorkflowRegistry,
  parseWorkflow,
  silentLogger,
} from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, PausingHumanInput } from "@orrery/engine";
import {
  CONTROL_METHODS,
  RUNS_CONTROL_SESSION_METHOD,
  RUNS_LIVE_SESSION_METHOD,
  RunsControlSessionResultSchema,
  RunsLiveSessionResultSchema,
  eventTypeReadable,
} from "@orrery/protocol";
import { memoryStores } from "@orrery/store";
import { ConfigModel, ControlModel, ReadModel, dispatch, methodsFor, type MethodContext } from "@orrery/daemon";

const WORK = `
id: work
name: work
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: claude, prompt: "do it" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
`;

const DIAGNOSTICS: LiveSessionDiagnostics = {
  model: "default",
  effort: "default",
  permissionMode: "default",
  permissionModes: ["default", "plan"],
  turnRunning: true,
  models: [{ value: "default", name: "Default" }],
  commands: [],
  mcpServers: [],
  tasks: [],
  unavailable: [],
};

function harness(
  opts: { controls?: boolean; kinds?: LiveSessionControl["kind"][]; diagnostics?: LiveSessionDiagnostics } = {},
) {
  const clock = new FakeClock();
  const stores = memoryStores(clock);
  const applied: LiveSessionControl[] = [];
  let endTurn: () => void = () => undefined;
  let started: () => void = () => undefined;
  const turnStarted = new Promise<void>((r) => (started = r));
  const factory = async (o: { agent: { id: string }; host: { id: string }; cwd: string }): Promise<AgentSession> => ({
    id: "sess_live",
    agentId: o.agent.id,
    hostId: o.host.id,
    cwd: o.cwd,
    acpSessionId: "acp",
    configOptions: [],
    setConfigOption: async () => [],
    closed: new Promise(() => {}),
    prompt: () =>
      new Promise((resolve) => {
        endTurn = () => resolve({ stopReason: "end_turn", durationMs: 1 });
        started();
      }),
    onUpdate: () => () => undefined,
    cancel: async () => {},
    close: async () => {},
    ...(opts.controls === false
      ? {}
      : {
          liveControls: {
            kinds: opts.kinds ?? ["model", "permission-mode", "stop-task"],
            diagnostics: async () => opts.diagnostics ?? DIAGNOSTICS,
            apply: async (control: LiveSessionControl) => {
              if (control.kind === "stop-task") throw new OrreryError("AGENT_PROTOCOL", "no such task");
              applied.push(control);
              return { record: `applied ${control.kind}` };
            },
          },
        }),
  });
  const orchestrator = new Orchestrator({
    stores,
    agents: new AgentRegistry(clock)
      .addHost(new LocalHost({ id: "local", type: "local" }))
      .addAgent(AgentSpecSchema.parse({ id: "claude", command: "x", hostId: "local" })),
    workflows: new WorkflowRegistry().register(parseWorkflow(WORK)),
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(tmpdir()),
    humanInput: new PausingHumanInput(),
    sessionFactory: factory,
    logger: silentLogger,
    clock,
    lease: { ttlMs: 120_000 },
  });
  const reads = new ReadModel({ orchestrator });
  const ctx: MethodContext = {
    orreryVersion: "0.9.0-test",
    capabilities: ["runs.read", "runs.subscribe", "runs.control"],
    reads,
    control: new ControlModel({ orchestrator, reads }),
    config: new ConfigModel({ configDir: tmpdir() }),
    mutationActor: { principalId: "prn_casey", credentialId: "cred_secret" },
  };
  return { orchestrator, ctx, applied, turnStarted, endTurn: () => endTurn() };
}

async function call(ctx: MethodContext, method: string, params?: unknown) {
  const res = await dispatch(JSON.stringify({ kind: "request", id: 7, method, params }), methodsFor(ctx), ctx);
  return res as { ok: boolean; result?: unknown; error?: { code: string; message: string } };
}

/** A run of `work` whose agent step is in its turn, with that step's id. */
async function running(h: ReturnType<typeof harness>) {
  const runId = await h.orchestrator.startRun({ workflowId: "work" });
  const driven = h.orchestrator.run(runId);
  await h.turnStarted;
  const state = await h.orchestrator.getState(runId);
  const step = Object.values(state.steps).find((s) => s.nodeId === "work")!;
  return { runId, stepRunId: step.id, driven };
}

describe("live session methods (#1144, #1181)", () => {
  it("are control methods, and the event is withheld from older readers", () => {
    expect(CONTROL_METHODS).toContain(RUNS_LIVE_SESSION_METHOD);
    expect(CONTROL_METHODS).toContain(RUNS_CONTROL_SESSION_METHOD);
    expect(eventTypeReadable("agent.session.controlled", { major: 2, minor: 69 })).toBe(false);
    expect(eventTypeReadable("agent.session.controlled", { major: 2, minor: 70 })).toBe(true);
  });

  it("reads a running step's session, applies a control and records it with the actor", async () => {
    const h = harness();
    const { runId, stepRunId, driven } = await running(h);

    const read = await call(h.ctx, RUNS_LIVE_SESSION_METHOD, { runId, stepRunId });
    expect(read.ok, JSON.stringify(read.error)).toBe(true);
    const { session } = RunsLiveSessionResultSchema.parse(read.result);
    expect(session).toMatchObject({ stepRunId, sessionId: "sess_live", agentId: "claude", diagnostics: DIAGNOSTICS });
    expect(session!.kinds).toEqual(["model", "permission-mode", "stop-task"]);

    const res = await call(h.ctx, RUNS_CONTROL_SESSION_METHOD, {
      runId,
      stepRunId,
      sessionId: "sess_live",
      control: { kind: "model", model: "sonnet" },
    });
    expect(res.ok, JSON.stringify(res.error)).toBe(true);
    expect(RunsControlSessionResultSchema.parse(res.result).record).toBe("applied model");
    expect(h.applied).toEqual([{ kind: "model", model: "sonnet" }]);

    const events = await h.orchestrator.events(runId);
    const controlled = events.filter((e) => e.type === "agent.session.controlled");
    expect(controlled.map((e) => e.payload)).toEqual([
      {
        stepRunId,
        sessionId: "sess_live",
        control: "model",
        record: "applied model",
        actor: { principalId: "prn_casey" },
      },
    ]);
    expect(JSON.stringify(controlled)).not.toContain("cred_secret");

    h.endTurn();
    await driven;
    // The step let its session go: nothing to read or control any more.
    const after = await call(h.ctx, RUNS_LIVE_SESSION_METHOD, { runId, stepRunId });
    expect(RunsLiveSessionResultSchema.parse(after.result).session).toBeNull();
    const late = await call(h.ctx, RUNS_CONTROL_SESSION_METHOD, {
      runId,
      stepRunId,
      sessionId: "sess_live",
      control: { kind: "permission-mode", mode: "plan" },
    });
    expect(late.ok).toBe(false);
    expect(late.error?.code).toBe("RUN_STATE");
  });

  it("refuses modes Orrery does not offer, controls the session does not take, and records no refusal", async () => {
    const h = harness();
    const { runId, stepRunId, driven } = await running(h);
    const send = (control: unknown, sessionId = "sess_live") =>
      call(h.ctx, RUNS_CONTROL_SESSION_METHOD, { runId, stepRunId, sessionId, control });

    for (const mode of ["bypassPermissions", "auto", "acceptEdits"])
      expect((await send({ kind: "permission-mode", mode })).ok).toBe(false);
    expect((await send({ kind: "mcp-reconnect", server: "tools" })).error?.code).toBe("NOT_SUPPORTED");
    expect((await send({ kind: "stop-task", taskId: "t1" })).error?.code).toBe("AGENT_PROTOCOL");
    expect((await send({ kind: "model", model: "sonnet" }, "sess_other")).error?.code).toBe("RUN_STATE");
    expect(h.applied).toEqual([]);
    expect((await h.orchestrator.events(runId)).some((e) => e.type === "agent.session.controlled")).toBe(false);
    h.endTurn();
    await driven;
  });

  it("has no live session for an agent that offers no controls", async () => {
    const h = harness({ controls: false });
    const { runId, stepRunId, driven } = await running(h);
    const read = await call(h.ctx, RUNS_LIVE_SESSION_METHOD, { runId, stepRunId });
    expect(RunsLiveSessionResultSchema.parse(read.result).session).toBeNull();
    h.endTurn();
    await driven;
  });

  it("takes a Codex session's controls and diagnostics, and no control shaped like a policy change (#1181)", async () => {
    const codex: LiveSessionDiagnostics = {
      model: "gpt-5.5",
      effort: "low",
      permissionModes: [],
      turnRunning: true,
      models: [{ value: "gpt-5.5", name: "GPT-5.5" }],
      commands: [],
      mcpServers: [{ name: "m", status: "connected", tools: 2 }],
      tasks: [],
      efforts: ["low", "high"],
      hooks: [{ event: "preToolUse", source: "sessionFlags", enabled: true }],
      settingsApply: "next-turn",
      unavailable: [],
    };
    const h = harness({ kinds: ["model", "effort"], diagnostics: codex });
    const { runId, stepRunId, driven } = await running(h);
    const read = await call(h.ctx, RUNS_LIVE_SESSION_METHOD, { runId, stepRunId });
    expect(RunsLiveSessionResultSchema.parse(read.result).session).toMatchObject({
      kinds: ["model", "effort"],
      diagnostics: codex,
    });
    const send = (control: unknown) =>
      call(h.ctx, RUNS_CONTROL_SESSION_METHOD, { runId, stepRunId, sessionId: "sess_live", control });
    expect((await send({ kind: "effort", effort: "high" })).ok).toBe(true);
    // the protocol has no such control, and takes no extra key on one it has
    for (const control of [
      { kind: "approval-policy", approvalPolicy: "never" },
      { kind: "sandbox", sandbox: "danger-full-access" },
      { kind: "reviewer", approvalsReviewer: "auto_review" },
      { kind: "model", model: "gpt-5", approvalPolicy: "never" },
      { kind: "effort", effort: "high", sandboxPolicy: { type: "dangerFullAccess" } },
      { kind: "mcp-reload" },
      { kind: "steer", text: "x".repeat(16_385) },
      { kind: "steer", text: "" },
    ]) {
      const res = await send(control);
      expect(res.ok, JSON.stringify(control)).toBe(false);
    }
    // a well-formed control this session does not take is refused before it reaches the session
    expect((await send({ kind: "steer", text: "use the other file" })).error?.code).toBe("NOT_SUPPORTED");
    expect((await send({ kind: "permission-mode", mode: "plan" })).error?.code).toBe("NOT_SUPPORTED");
    expect(h.applied).toEqual([{ kind: "effort", effort: "high" }]);
    const events = (await h.orchestrator.events(runId)).filter((e) => e.type === "agent.session.controlled");
    expect(events.map((e) => (e.payload as { control: string }).control)).toEqual(["effort"]);
    h.endTurn();
    await driven;
  });
});
