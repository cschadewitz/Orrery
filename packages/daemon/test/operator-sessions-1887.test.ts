/**
 * The operator's live session methods (#1887, protocol 2.86): `operator.liveSession` and
 * `operator.controlSession` over the real authenticated daemon, guard and interpreter, and the
 * coordinator's `get_agent_session` / `message_agent` through its gateway with the scripted
 * coordinator. The step's session is a stand-in for the Codex app-server route: it takes `model`,
 * `effort` and `steer`, and answers a steer `steered` while its turn runs and `next-prompt` when
 * the route says no turn could take it, as `codex-app-server-session.ts` does (the real route's
 * answers are pinned in `packages/agents/test/codex-app-server-session-1157.test.ts`).
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { randomUUID } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  AgentRegistry,
  LocalHost,
  type AgentSession,
  type LiveSessionControl,
  type LiveSessionControlOutcome,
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
import { LocalWorkspaceProvider, Orchestrator, PausingHumanInput, SessionSlots } from "@orrery/engine";
import {
  CoordinatorActionsListResultSchema,
  CoordinatorThreadResultSchema,
  OperatorControlSessionResultSchema,
  OperatorLiveSessionResultSchema,
  PROTOCOL_VERSION,
} from "@orrery/protocol";
import { InMemoryCoordinatorJournal, memoryStores } from "@orrery/store";
import {
  scriptedCoordinatorFactory,
  type ScriptedCoordinatorRecord,
  type ScriptedCoordinatorStep,
} from "@orrery/testing";
import { ControlModel, ReadModel, startDaemon } from "@orrery/daemon";
import {
  CredentialStore,
  MemoryAuditSink,
  OwnershipStore,
  orchestratorResolver,
  type Principal,
} from "../src/auth/index.js";
import { CoordinatorGateway, type CoordinatorApprovals } from "../src/coordinator/index.js";

const WORKFLOWS = [
  `
id: work
name: work
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: worker, prompt: "do it" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
`,
  `
id: followup
name: followup
start: s
nodes:
  s: { type: start }
  work:
    type: agent
    agent: worker
    prompt: "do it"
    completion: { mode: turn-end, maxFollowUps: 1, maxAttempts: 1 }
    produces: [{ kind: report, path: report.md, required: true }]
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
`,
  `
id: gated
name: gated
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: "Ship it?", options: [yes, no] }
  e: { type: end }
edges: [{ from: s, to: gate }, { from: gate, to: e }]
`,
];

const DIAGNOSTICS: LiveSessionDiagnostics = {
  model: "gpt-5",
  effort: "medium",
  permissionModes: [],
  turnRunning: true,
  models: [{ value: "gpt-5", name: "GPT-5" }],
  commands: [],
  mcpServers: [],
  tasks: [],
  settingsApply: "next-turn",
  unavailable: [],
};

type Answer = { ok: boolean; result?: Record<string, unknown>; error?: { code: string; message?: string } };

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
  vi.stubEnv("ORRERY_INCUBATING", "");
});
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

async function setup(
  opts: { kinds?: LiveSessionControl["kind"][]; approvals?: CoordinatorApprovals; acp?: boolean } = {},
) {
  let prompts = 0;
  const clock = new FakeClock();
  const stores = memoryStores(clock);
  const applied: LiveSessionControl[] = [];
  /** What the stand-in route answers the next steer: as Codex's app-server route does. */
  let steerAnswer: LiveSessionControlOutcome = { record: "guidance sent into the running turn", delivery: "steered" };
  let endTurn: () => void = () => undefined;
  let started: () => void = () => undefined;
  let turnStarted = new Promise<void>((r) => (started = r));
  /** Called inside the stand-in route's asynchronous diagnostics read and its apply. */
  const hooks: {
    onDiagnostics?: () => void;
    onApply?: () => void;
    /** The step's nth prompt (from 1) fails with this, when it answers one (#1888). */
    promptError?: (n: number) => Error | undefined;
  } = {};
  const updates = new Set<(e: never) => void>();
  const factory = async (o: { agent: { id: string }; host: { id: string }; cwd: string }): Promise<AgentSession> => ({
    id: "sess_codex",
    agentId: o.agent.id,
    hostId: o.host.id,
    cwd: o.cwd,
    acpSessionId: "thr_1",
    configOptions: [],
    setConfigOption: async () => [],
    closed: new Promise(() => {}),
    prompt: () =>
      new Promise((resolve, reject) => {
        prompts++;
        const failed = hooks.promptError?.(prompts);
        if (failed) {
          started();
          return reject(failed);
        }
        endTurn = () => resolve({ stopReason: "end_turn", durationMs: 1 });
        // The turn is under way once the route reports it (#1888: the live delivery opens then).
        for (const listener of [...updates])
          listener({ sessionId: "sess_codex", raw: {}, summary: { kind: "agent_message_chunk" }, at: 0 } as never);
        started();
      }),
    onUpdate: (listener: (e: never) => void) => {
      updates.add(listener);
      return () => void updates.delete(listener);
    },
    cancel: async () => {},
    close: async () => {},
    // A person's words reach the step through its live delivery (#1888), which hands them to the
    // route's native steer: here only where the route lists `steer`, as Codex's does.
    ...(!opts.acp && (opts.kinds ?? ["steer"]).includes("steer")
      ? {
          steer: async (text: string) => {
            applied.push({ kind: "steer", text });
            hooks.onApply?.();
            return { outcome: steerAnswer.delivery ?? "unknown" };
          },
        }
      : {}),
    // An ACP session (#1888) has no live controls of its own.
    ...(opts.acp ? {} : { liveControls }),
  });
  const liveControls = {
    kinds: opts.kinds ?? ["model", "effort", "steer"],
    diagnostics: async () => {
      hooks.onDiagnostics?.();
      return DIAGNOSTICS;
    },
    apply: async (control: LiveSessionControl) => {
      applied.push(control);
      hooks.onApply?.();
      if (control.kind === "steer") return steerAnswer;
      return { record: `${control.kind} switched from the next turn` };
    },
  };
  const workflows = new WorkflowRegistry();
  for (const w of WORKFLOWS) workflows.register(parseWorkflow(w));
  const orchestrator = new Orchestrator({
    stores,
    agents: new AgentRegistry(clock)
      .addHost(new LocalHost({ id: "local", type: "local" }))
      .addAgent(AgentSpecSchema.parse({ id: "worker", command: "x", hostId: "local" })),
    workflows,
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(tmpdir()),
    humanInput: new PausingHumanInput(),
    sessionFactory: factory,
    logger: silentLogger,
    clock,
    lease: { ttlMs: 120_000 },
  });
  const reads = new ReadModel({ orchestrator });
  const credentials = new CredentialStore();
  const owner = await credentials.issue({ principal: "casey", preset: "owner" });
  const viewer = await credentials.issue({ principal: "watcher", preset: "viewer" });
  const client = await credentials.issue({ principal: "bot", preset: "client" });
  const audit = new MemoryAuditSink();
  const workspaceId = randomUUID();
  const identity = { workspaceId, instanceId: randomUUID() };
  const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-coordinator-1887-"));
  closers.push(() => rm(scratchRoot, { recursive: true, force: true }));
  const turns: ScriptedCoordinatorStep[][] = [[{ say: "Looking." }]];
  const records: ScriptedCoordinatorRecord[] = [];
  const coordinatorAgent = AgentSpecSchema.parse({ id: "coord", command: "scripted-coordinator" });
  const journal = new InMemoryCoordinatorJournal();
  const daemon = await startDaemon({
    orreryVersion: "test",
    capabilities: ["runs.read", "runs.control"],
    workspaceId,
    identity,
    reads,
    source: orchestrator,
    control: new ControlModel({ orchestrator, reads }),
    operatorSources: { events: stores.events, leases: stores.leases },
    coordinatorSource: {
      service: {
        journal,
        config: () => ({
          agent: coordinatorAgent.id,
          maxLiveSessions: 1,
          idleCloseMinutes: 10,
          ...(opts.approvals ? { approvals: opts.approvals } : {}),
        }),
        host: {
          sessionFactory: scriptedCoordinatorFactory({ turns, onOpen: (r) => records.push(r) }),
          agents: () =>
            new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(coordinatorAgent),
          slots: new SessionSlots(),
          scratchRoot,
        },
        updateIntervalMs: 5,
        cancelGraceMs: 200,
      },
    },
    auth: {
      mode: "token",
      credentials,
      ownership: new OwnershipStore(),
      resolver: orchestratorResolver(orchestrator),
      audit,
    },
  });
  closers.push(() => daemon.close());
  const call = async (method: string, params: unknown = {}, token = owner.token): Promise<Answer> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  const target = (await call("operator.discover")).result!.target as typeof identity;
  /** A run of `work` whose agent step is in its turn, with that step's id. */
  const running = async (workflowId = "work") => {
    turnStarted = new Promise<void>((r) => (started = r));
    const runId = await orchestrator.startRun({ workflowId });
    const driven = orchestrator.run(runId);
    closers.push(async () => {
      endTurn();
      await driven.catch(() => undefined);
    });
    await turnStarted;
    const state = await orchestrator.getState(runId);
    const step = Object.values(state.steps).find((s) => s.nodeId === "work")!;
    return { runId, stepRunId: step.id, driven };
  };
  const controlled = async (runId: string) =>
    (await orchestrator.events(runId)).filter((e) => e.type === "agent.session.controlled");
  return {
    orchestrator,
    stores,
    call,
    target,
    tokens: { owner: owner.token, viewer: viewer.token, client: client.token },
    credentials,
    ownerCredentialId: owner.credential.id,
    hooks,
    applied,
    audit,
    journal,
    turns,
    records,
    running,
    controlled,
    endTurn: () => endTurn(),
    /** End the running turn and wait for the step's next one to start. */
    nextTurn: async () => {
      turnStarted = new Promise<void>((r) => (started = r));
      endTurn();
      await turnStarted;
    },
    prompts: () => prompts,
    steer: (answer: LiveSessionControlOutcome) => (steerAnswer = answer),
  };
}

const ok = (a: Answer) => {
  expect(a.ok, JSON.stringify(a.error)).toBe(true);
  return a.result!;
};

describe("operator.liveSession and operator.controlSession (#1887)", () => {
  it("are listed only with the coordinator flag on", async () => {
    const on = await setup();
    expect(ok(await on.call("hello", { client: "t", protocol: PROTOCOL_VERSION })).methods).toEqual(
      expect.arrayContaining(["operator.liveSession", "operator.controlSession"]),
    );
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    vi.stubEnv("ORRERY_INCUBATING", "");
    const off = await setup();
    const hello = ok(await off.call("hello", { client: "t", protocol: PROTOCOL_VERSION }));
    expect(hello.methods).not.toContain("operator.liveSession");
    expect(hello.methods).not.toContain("operator.controlSession");
    expect((await off.call("operator.liveSession", { target: off.target, runId: "r", stepRunId: "s" })).ok).toBe(false);
  });

  it("reports steered and next-prompt as the route answered, and records the approver and route without the words", async () => {
    const s = await setup();
    const { runId, stepRunId } = await s.running();
    const read = OperatorLiveSessionResultSchema.parse(
      ok(await s.call("operator.liveSession", { target: s.target, runId, stepRunId })),
    );
    expect(read.session).toMatchObject({ sessionId: "sess_codex", kinds: ["model", "effort", "steer"] });
    expect(read.absent).toBeUndefined();

    const words = "use the staging database, not production";
    const steered = OperatorControlSessionResultSchema.parse(
      ok(await s.call("operator.controlSession", { target: s.target, runId, stepRunId, text: words })),
    );
    expect(steered).toMatchObject({
      control: "steer",
      applied: true,
      sessionId: "sess_codex",
      delivery: { outcome: "steered" },
      record: "guidance sent into the running turn",
    });

    s.steer({ record: "guidance held for the next prompt", delivery: "next-prompt" });
    const held = OperatorControlSessionResultSchema.parse(
      ok(await s.call("operator.controlSession", { target: s.target, runId, stepRunId, text: "second thought" })),
    );
    expect(held).toMatchObject({ applied: true, delivery: { outcome: "next-prompt" } });

    // A route that does not say where the words went is never reported as steered.
    s.steer({ record: "guidance sent" });
    const silent = OperatorControlSessionResultSchema.parse(
      ok(await s.call("operator.controlSession", { target: s.target, runId, stepRunId, text: "third" })),
    );
    expect(silent.delivery).toEqual({ outcome: "unknown" });

    expect(s.applied.map((c) => c.kind)).toEqual(["steer", "steer", "steer"]);
    const events = await s.controlled(runId);
    expect(events.map((e) => e.payload)).toEqual([
      expect.objectContaining({ control: "steer", actor: { principalId: "casey" }, route: "operator" }),
      expect.objectContaining({ control: "steer", actor: { principalId: "casey" }, route: "operator" }),
      expect.objectContaining({ control: "steer", actor: { principalId: "casey" }, route: "operator" }),
    ]);
    // The run's log and the audit log keep that it happened and who caused it, never the words.
    const log = JSON.stringify(await s.orchestrator.events(runId));
    for (const text of [words, "second thought"]) {
      expect(log).not.toContain(text);
      expect(JSON.stringify(s.audit.records)).not.toContain(text);
    }
    expect(s.audit.records).toEqual(
      expect.arrayContaining([expect.objectContaining({ operation: "operator.controlSession", outcome: "succeeded" })]),
    );
  });

  it("applies model and effort, and refuses permission-mode and the MCP kinds before reaching the session", async () => {
    const s = await setup({ kinds: ["model", "effort", "steer", "permission-mode", "mcp-reconnect", "mcp-enabled"] });
    const { runId, stepRunId } = await s.running();
    const model = OperatorControlSessionResultSchema.parse(
      ok(
        await s.call("operator.controlSession", {
          target: s.target,
          runId,
          stepRunId,
          control: { kind: "model", model: "gpt-5" },
        }),
      ),
    );
    expect(model).toMatchObject({ control: "model", applied: true, record: "model switched from the next turn" });
    expect(model.delivery).toBeUndefined();
    for (const control of [
      { kind: "permission-mode", mode: "default" },
      { kind: "mcp-reconnect", server: "x" },
      { kind: "mcp-enabled", server: "x", enabled: false },
      { kind: "steer", text: "smuggled" },
    ]) {
      const refused = await s.call("operator.controlSession", { target: s.target, runId, stepRunId, control });
      expect(refused).toMatchObject({ ok: false, error: { code: "PROTOCOL_MESSAGE" } });
    }
    // Over 16 KiB, or both a message and a setting: refused too.
    const tooLong = await s.call("operator.controlSession", {
      target: s.target,
      runId,
      stepRunId,
      text: "x".repeat(16_385),
    });
    expect(tooLong.ok).toBe(false);
    expect(s.applied).toEqual([{ kind: "model", model: "gpt-5" }]);
  });

  it("answers not-deliverable, naming what does work, when nothing can take the message", async () => {
    const s = await setup({ kinds: ["model", "effort"] });
    const { runId, stepRunId } = await s.running();
    // The session has no steer of its own: the step's live delivery (#1888) holds the words for its
    // next checkpoint instead, and never sends them as a second prompt.
    const held = OperatorControlSessionResultSchema.parse(
      ok(await s.call("operator.controlSession", { target: s.target, runId, stepRunId, text: "hello" })),
    );
    expect(held).toMatchObject({ applied: true, delivery: { outcome: "next-prompt" } });
    expect(s.applied).toEqual([]);
    // The caller named another session than the one the step holds.
    const changed = OperatorControlSessionResultSchema.parse(
      ok(
        await s.call("operator.controlSession", {
          target: s.target,
          runId,
          stepRunId,
          sessionId: "sess_old",
          control: { kind: "effort", effort: "high" },
        }),
      ),
    );
    expect(changed).toMatchObject({ applied: false, delivery: { reason: "session-changed" } });

    // A run parked at a gate: answer, revise or continue it instead.
    const parkedRun = await s.orchestrator.startRun({ workflowId: "gated" });
    await s.orchestrator.run(parkedRun);
    const gateStep = Object.values((await s.orchestrator.getState(parkedRun)).steps).find((x) => x.nodeId === "gate")!;
    const parked = OperatorControlSessionResultSchema.parse(
      ok(
        await s.call("operator.controlSession", {
          target: s.target,
          runId: parkedRun,
          stepRunId: gateStep.id,
          text: "hurry up",
        }),
      ),
    );
    expect(parked).toMatchObject({
      applied: false,
      delivery: {
        outcome: "not-deliverable",
        reason: "parked",
        use: ["respond_to_approval", "revise_input", "continue_run"],
      },
    });
    const parkedRead = OperatorLiveSessionResultSchema.parse(
      ok(await s.call("operator.liveSession", { target: s.target, runId: parkedRun, stepRunId: gateStep.id })),
    );
    expect(parkedRead).toMatchObject({ session: null, absent: { reason: "parked" } });

    // A run another process drives: owner unavailable.
    const elsewhere = await s.orchestrator.startRun({ workflowId: "work" });
    await s.stores.leases.acquire({ resource: `run:${elsewhere}`, holder: "orc_other_process", ttlMs: 3_600_000 });
    const away = OperatorControlSessionResultSchema.parse(
      ok(await s.call("operator.controlSession", { target: s.target, runId: elsewhere, stepRunId: "any", text: "hi" })),
    );
    expect(away.delivery).toMatchObject({ outcome: "not-deliverable", reason: "owner-unavailable" });
    expect(away.delivery && "message" in away.delivery ? away.delivery.message : "").toContain("owner unavailable");

    // Nothing was applied, and nothing was recorded for any of them but the held message.
    expect(s.applied).toEqual([]);
    expect((await s.controlled(runId)).map((e) => (e.payload as { record: string }).record)).toEqual([
      "guidance held for the step's next prompt",
    ]);
    expect(await s.controlled(parkedRun)).toEqual([]);
  });

  it("checks the caller's grant and its sight of the exact run, and the target", async () => {
    const s = await setup();
    const { runId, stepRunId } = await s.running();
    // A viewer reads but cannot message.
    ok(await s.call("operator.liveSession", { target: s.target, runId, stepRunId }, s.tokens.viewer));
    expect(
      await s.call("operator.controlSession", { target: s.target, runId, stepRunId, text: "hi" }, s.tokens.viewer),
    ).toMatchObject({ ok: false, error: { code: "AUTH_FORBIDDEN" } });
    // A client sees only the runs it started: someone else's run is not there to read or message.
    const read = await s.call("operator.liveSession", { target: s.target, runId, stepRunId }, s.tokens.client);
    expect(read.ok).toBe(false);
    const sent = await s.call(
      "operator.controlSession",
      { target: s.target, runId, stepRunId, text: "hi" },
      s.tokens.client,
    );
    expect(sent.ok).toBe(false);
    expect(JSON.stringify(sent)).not.toContain("sess_codex");
    // Another deployment's target is refused before anything is read.
    const other = { workspaceId: randomUUID(), instanceId: randomUUID() };
    expect(await s.call("operator.controlSession", { target: other, runId, stepRunId, text: "hi" })).toMatchObject({
      ok: false,
      error: { code: "RUN_STATE" },
    });
    expect(s.applied).toEqual([]);
  });
});

describe("message delivery through the shared live delivery (#1888)", () => {
  it("answers not-deliverable when the step's live delivery refuses, and refuses a client's own steer the same way", async () => {
    const s = await setup();
    const { runId, stepRunId } = await s.running();
    // The steering bounds of a step outside any group: the ceilings (10 a visit, 10 a minute).
    for (let i = 0; i < 10; i++)
      expect(
        OperatorControlSessionResultSchema.parse(
          ok(await s.call("operator.controlSession", { target: s.target, runId, stepRunId, text: `note ${i}` })),
        ).delivery,
      ).toEqual({ outcome: "steered" });
    const refused = OperatorControlSessionResultSchema.parse(
      ok(await s.call("operator.controlSession", { target: s.target, runId, stepRunId, text: "one too many" })),
    );
    expect(refused).toMatchObject({
      control: "steer",
      applied: false,
      sessionId: "sess_codex",
      delivery: { outcome: "not-deliverable", reason: "not-supported" },
    });
    expect(refused.record).toBeUndefined();
    expect(refused.delivery && "message" in refused.delivery ? refused.delivery.message : "").toContain("steersPer");
    // A client's own `runs.controlSession` is refused as an error, as any control the step refuses.
    const read = ok(await s.call("runs.liveSession", { runId, stepRunId })) as { session: { sessionId: string } };
    const direct = await s.call("runs.controlSession", {
      runId,
      stepRunId,
      sessionId: read.session.sessionId,
      control: { kind: "steer", text: "and another" },
    });
    expect(direct.ok).toBe(false);
    expect(direct.error).toMatchObject({ code: "NOT_SUPPORTED" });
    // Only what reached the route went to it and into the log.
    expect(s.applied).toHaveLength(10);
    expect(await s.controlled(runId)).toHaveLength(10);
    expect(JSON.stringify(await s.orchestrator.events(runId))).not.toContain("one too many");
  });

  it("holds an ACP step's message for its next checkpoint, never as a second prompt, and drops it with the step", async () => {
    const s = await setup({ acp: true });
    const { runId, stepRunId, driven } = await s.running();
    const read = OperatorLiveSessionResultSchema.parse(
      ok(await s.call("operator.liveSession", { target: s.target, runId, stepRunId })),
    );
    expect(read.session).toMatchObject({ sessionId: "sess_codex", kinds: ["steer"] });
    const held = OperatorControlSessionResultSchema.parse(
      ok(await s.call("operator.controlSession", { target: s.target, runId, stepRunId, text: "keep it small" })),
    );
    expect(held).toMatchObject({ applied: true, delivery: { outcome: "next-prompt" } });
    expect(s.prompts()).toBe(1);
    // The step ends without another prompt: the words are dropped, said in the log, and never
    // reach the run's next step.
    s.endTurn();
    await driven;
    expect(s.prompts()).toBe(1);
    expect((await s.controlled(runId)).map((e) => (e.payload as { record: string }).record)).toEqual([
      "guidance held for the step's next prompt",
      "guidance held for the step's next prompt was dropped unsent: the step let go of its session",
    ]);
    const after = OperatorControlSessionResultSchema.parse(
      ok(await s.call("operator.controlSession", { target: s.target, runId, stepRunId, text: "late" })),
    );
    expect(after).toMatchObject({ applied: false, delivery: { outcome: "not-deliverable", reason: "finished" } });
  });

  it("holds no ACP session with the coordinator flag off", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    vi.stubEnv("ORRERY_INCUBATING", "");
    const s = await setup({ acp: true });
    const { runId, stepRunId } = await s.running();
    expect(await s.orchestrator.liveSessions.view(runId, stepRunId)).toBeUndefined();
  });
});

describe("the coordinator is told how a message that waited for the next prompt came out (#1888)", () => {
  /**
   * An ACP step takes a person's words only at its next prompt. The coordinator's agent was answered
   * `next-prompt`; at the start of a later turn it is told what the run's log shows (`guidance`):
   * `sent` only once the prompt that carried them was answered, `dropped` when no prompt sent them,
   * `unconfirmed` for anything ambiguous. The outcome is journaled once; it counts as told only once
   * the coordinator prompt carrying it was answered.
   */
  async function messaged(
    workflowId: string,
    texts: string[] = ["keep it small"],
    later: ScriptedCoordinatorStep[][] = [[{ say: "Ok." }]],
  ) {
    const s = await setup({ acp: true, approvals: { read: "allow", message: "ask" } });
    const { runId, stepRunId, driven } = await s.running(workflowId);
    s.turns.splice(
      0,
      s.turns.length,
      [...texts.map((text) => ({ call: "message_agent", arguments: { runId, stepRunId, text } })), { say: "Asked." }],
      ...later,
    );
    const threadId = (ok(await s.call("coordinator.threads.open")).thread as { id: string }).id;
    const idle = () =>
      vi.waitFor(
        async () =>
          expect(
            CoordinatorThreadResultSchema.parse(ok(await s.call("coordinator.threads.get", { threadId }))).thread
              .runningTurn,
          ).toBeUndefined(),
        { timeout: 5000 },
      );
    const turn = async (text: string) => {
      ok(await s.call("coordinator.send", { threadId, text }));
      await idle();
      return s.records.at(-1)!.prompts.at(-1)!;
    };
    await turn("Tell the step.");
    const proposals = CoordinatorActionsListResultSchema.parse(
      ok(await s.call("coordinator.actions.list", { threadId })),
    ).actions;
    expect(proposals).toHaveLength(texts.length);
    for (const proposed of proposals) {
      const approved = ok(
        await s.call("coordinator.actions.decide", {
          threadId,
          actionId: proposed.id,
          decision: "approve",
          argsDigest: proposed.argsDigest,
        }),
      );
      expect(approved.action).toMatchObject({ status: "executed", outcome: "ok" });
    }
    const ids = proposals.map((p) => p.id);
    const action = async (id = ids[0]!) => (await s.journal.state(threadId)).thread!.actions[id]!;
    for (const id of ids) expect(await action(id)).toMatchObject({ held: "next-prompt" });
    const guidance = async () =>
      (await s.controlled(runId)).map((e) => {
        const p = e.payload as { guidance?: string; actor?: { via?: { action?: string } } };
        return [p.guidance, p.actor?.via?.action];
      });
    const told = (id: string) => `Action ${id} (message_agent to step ${stepRunId} of run ${runId}):`;
    return { s, runId, stepRunId, driven, threadId, ids, turn, idle, action, guidance, told };
  }

  it("tells the agent the words were NOT delivered when the step ended before another prompt, once", async () => {
    const m = await messaged("work");
    const [id] = m.ids as [string];
    // Still waiting: a turn now is told nothing of how the words came out.
    expect(await m.turn("Anything new?")).not.toContain("message_agent to step");
    m.s.endTurn();
    await m.driven;
    expect(m.s.prompts()).toBe(1);
    expect(await m.guidance()).toEqual([
      ["held", id],
      ["dropped", id],
    ]);
    expect(await m.turn("Did the step get it?")).toContain(`${m.told(id)} NOT delivered`);
    expect(await m.action()).toMatchObject({ delivery: "dropped", notified: true });
    expect(await m.turn("And now?")).not.toContain("message_agent to step");
    expect(JSON.stringify(await m.s.orchestrator.events(m.runId))).not.toContain("keep it small");
  });

  it("records sent for each message of a batch only once the prompt that carried them was answered", async () => {
    const m = await messaged("followup", ["keep it small", "and add a test"]);
    const [a, b] = m.ids as [string, string];
    // The deliverable is missing after the first turn: the follow-up prompt carries both messages.
    await m.s.nextTurn();
    expect(m.s.prompts()).toBe(2);
    // Handed over but not answered yet: nothing says sent.
    expect(await m.guidance()).toEqual([
      ["held", a],
      ["held", b],
    ]);
    m.s.endTurn();
    await m.driven.catch(() => undefined);
    expect(await m.guidance()).toEqual([
      ["held", a],
      ["held", b],
      ["sent", a],
      ["sent", b],
    ]);
    const told = await m.turn("Did the step get them?");
    for (const id of [a, b]) {
      expect(told).toContain(`${m.told(id)} the words that waited for the step's next prompt went with that prompt`);
      expect(await m.action(id)).toMatchObject({ delivery: "sent", notified: true });
    }
  });

  it("drops what a prompt never sent: a send Orrery refused before handing it over", async () => {
    const m = await messaged("followup");
    const [id] = m.ids as [string];
    m.s.hooks.promptError = (n) =>
      n === 2 ? new OrreryError("RUN_STATE", "the session is closed", { promptSent: false }) : undefined;
    await m.s.nextTurn();
    await m.driven.catch(() => undefined);
    expect(await m.guidance()).toEqual([
      ["held", id],
      ["dropped", id],
    ]);
    expect(await m.turn("Did the step get it?")).toContain(`${m.told(id)} NOT delivered`);
  });

  it("is unconfirmed when the prompt that carried the words failed after it may have reached the agent", async () => {
    const m = await messaged("followup");
    const [id] = m.ids as [string];
    m.s.hooks.promptError = (n) => (n === 2 ? new Error("the connection dropped mid-turn") : undefined);
    await m.s.nextTurn();
    await m.driven.catch(() => undefined);
    expect(await m.guidance()).toEqual([
      ["held", id],
      ["unconfirmed", id],
    ]);
    const told = await m.turn("Did the step get it?");
    expect(told).toContain(`${m.told(id)} unconfirmed`);
    expect(told).not.toContain("went with that prompt");
    expect(await m.action()).toMatchObject({ delivery: "unconfirmed", notified: true });
  });

  it("tells the outcome again when the turn that carried it stopped before the agent answered", async () => {
    const m = await messaged("work", ["keep it small"], [[{ hang: true }], [{ say: "Ok." }]]);
    const [id] = m.ids as [string];
    m.s.endTurn();
    await m.driven;
    // This turn's prompt carries the notice, and the turn is cancelled before the agent answers.
    const sent = ok(await m.s.call("coordinator.send", { threadId: m.threadId, text: "Did the step get it?" }));
    await vi.waitFor(() => expect(m.s.records.at(-1)!.prompts.at(-1)).toContain(`${m.told(id)} NOT delivered`));
    ok(await m.s.call("coordinator.cancelTurn", { threadId: m.threadId, turnId: sent.turnId }));
    await m.idle();
    // The outcome is journaled; the telling is not.
    const after = await m.action();
    expect(after.delivery).toBe("dropped");
    expect(after.notified).toBeUndefined();
    // The next turn tells it again, and that one counts.
    expect(await m.turn("And now?")).toContain(`${m.told(id)} NOT delivered`);
    expect(await m.action()).toMatchObject({ delivery: "dropped", notified: true });
    expect(await m.turn("Anything else?")).not.toContain("message_agent to step");
  });
});

describe("a grant changed while operator.controlSession runs (#1887)", () => {
  /**
   * Replaces the owner's credential, from the next check on, with what `change` makes of it: a
   * synthetic grant change at an exact point of the call (the stand-in route's diagnostics read or
   * its apply), with the credential otherwise as issued.
   */
  const grantChange = (s: Awaited<ReturnType<typeof setup>>, change: (p: Principal) => Principal) => {
    const original = s.credentials.current.bind(s.credentials);
    let changed = false;
    vi.spyOn(s.credentials, "current").mockImplementation((id) => {
      const check = original(id);
      return changed && check.ok && id === s.ownerCredentialId
        ? { ok: true, principal: change(check.principal) }
        : check;
    });
    return () => (changed = true);
  };
  /** Still sees the run (`work`), but no longer the same resource scope. */
  const narrowedScope = (p: Principal): Principal => ({ ...p, scope: { workflows: ["work"], runs: "all" } });
  const withoutRead = (p: Principal): Principal => ({
    ...p,
    permissions: new Set([...p.permissions].filter((x) => x !== "runs.read")),
  });

  for (const [label, change] of [
    ["resource scope", narrowedScope],
    ["permissions", withoutRead],
  ] as const)
    it(`refuses before dispatch when the ${label} changed during the live-session read`, async () => {
      const s = await setup();
      const { runId, stepRunId } = await s.running();
      s.hooks.onDiagnostics = grantChange(s, change);
      const refused = await s.call("operator.controlSession", { target: s.target, runId, stepRunId, text: "hi" });
      expect(refused).toMatchObject({ ok: false, error: { code: "AUTH_FORBIDDEN" } });
      // A refusal before dispatch: nothing says it was sent, and nothing was.
      expect(JSON.stringify(refused.error)).not.toContain("dispatched");
      expect(s.applied).toEqual([]);
      expect(await s.controlled(runId)).toEqual([]);
    });

  it("says the control was dispatched when the grant changed after it reached the session", async () => {
    const s = await setup();
    const { runId, stepRunId } = await s.running();
    s.hooks.onApply = grantChange(s, narrowedScope);
    const after = await s.call("operator.controlSession", { target: s.target, runId, stepRunId, text: "use staging" });
    expect(after).toMatchObject({
      ok: false,
      error: { code: "AUTH_FORBIDDEN", details: { dispatched: true, outcome: "unknown" } },
    });
    expect(after.error!.message).toContain("may have taken effect");
    // The result (record, delivery) is withheld; the steer did happen and the run's log says so.
    expect(JSON.stringify(after)).not.toContain("guidance sent into the running turn");
    expect(s.applied.map((c) => c.kind)).toEqual(["steer"]);
    expect((await s.controlled(runId)).map((e) => e.payload)).toEqual([
      expect.objectContaining({ control: "steer", actor: { principalId: "casey" }, route: "operator" }),
    ]);
  });

  it("says the control was dispatched when the credential was revoked while it applied", async () => {
    const s = await setup();
    const { runId, stepRunId } = await s.running();
    s.hooks.onApply = () => void s.credentials.revoke(s.ownerCredentialId);
    const after = await s.call("operator.controlSession", {
      target: s.target,
      runId,
      stepRunId,
      control: { kind: "model", model: "gpt-5" },
    });
    expect(after).toMatchObject({ ok: false, error: { code: "AUTH_INVALID", details: { dispatched: true } } });
    expect(s.applied).toEqual([{ kind: "model", model: "gpt-5" }]);
  });
});

describe("the coordinator's live session tools (#1887)", () => {
  it("reads a step's session through the gateway as the person, narrowed, and offers no message tool unless approvals.message is ask", async () => {
    const s = await setup();
    const { runId, stepRunId } = await s.running();
    s.turns.splice(0, s.turns.length, [
      { call: "get_agent_session", arguments: { runId, stepRunId } },
      { call: "message_agent", arguments: { runId, stepRunId, text: "use the staging database" } },
      { call: "set_session_control", arguments: { runId, stepRunId, control: { kind: "model", model: "gpt-5" } } },
      { say: "Done." },
    ]);
    const threadId = (ok(await s.call("coordinator.threads.open")).thread as { id: string }).id;
    const offered = ok(await s.call("coordinator.tools.list", { threadId })).tools as { name: string }[];
    expect(offered.map((t) => t.name)).toContain("get_agent_session");
    expect(offered.map((t) => t.name)).not.toEqual(expect.arrayContaining(["message_agent"]));
    expect(offered.map((t) => t.name)).not.toEqual(expect.arrayContaining(["set_session_control"]));

    ok(await s.call("coordinator.send", { threadId, text: "Tell the build step to use staging." }));
    await vi.waitFor(
      async () =>
        expect(
          CoordinatorThreadResultSchema.parse(ok(await s.call("coordinator.threads.get", { threadId }))).thread
            .runningTurn,
        ).toBeUndefined(),
      { timeout: 5000 },
    );
    const calls = s.records[0]!.calls;
    expect(calls.map((c) => c.tool)).toEqual(["get_agent_session", "message_agent", "set_session_control"]);
    // The read ran as the person (narrowed) and answered the live session.
    expect(calls[0]!.result.isError).toBeUndefined();
    expect(JSON.parse(calls[0]!.result.content[0]!.text)).toMatchObject({
      session: { sessionId: "sess_codex" },
    });
    // No approvals set, so `message` is not offered: the two writes fail closed. The session is never
    // served them, so nothing reached the step's session or the run's log, and the journal holds
    // only the read.
    for (const c of calls.slice(1)) expect(c.result.isError).toBe(true);
    expect(s.applied).toEqual([]);
    expect(await s.controlled(runId)).toEqual([]);
    const thread = CoordinatorThreadResultSchema.parse(
      ok(await s.call("coordinator.threads.get", { threadId })),
    ).thread;
    expect(thread.toolCalls.map((c) => [c.tool, c.result?.outcome])).toEqual([["get_agent_session", "ok"]]);
  });
});

describe("the coordinator's session tools through the action gate (#1887, #1885)", () => {
  /**
   * `approvals.message: ask`: the coordinator proposes, the owner decides. One case per tool shape:
   * a message (`message_agent`, a steer) and a setting (`set_session_control`, effort).
   */
  const SHAPES = [
    {
      tool: "message_agent",
      args: { text: "use the staging database" },
      applied: { kind: "steer", text: "use the staging database" },
    },
    {
      tool: "set_session_control",
      args: { control: { kind: "effort", effort: "high" } },
      applied: { kind: "effort", effort: "high" },
    },
  ] as const;

  it.each(SHAPES)(
    "$tool: nothing reaches the session before approval or after denial; approval dispatches once, as the approver, by the coordinator",
    async (shape) => {
      const s = await setup({ approvals: { read: "allow", message: "ask" } });
      const { runId, stepRunId } = await s.running();
      const args = { runId, stepRunId, sessionId: "sess_codex", ...shape.args };
      // Two proposals of the same control: the first is denied, the second approved.
      s.turns.splice(
        0,
        s.turns.length,
        [{ call: shape.tool, arguments: args }, { say: "Asked." }],
        [{ call: shape.tool, arguments: args }, { say: "Asked again." }],
        [{ say: "Noted." }],
      );
      const threadId = (ok(await s.call("coordinator.threads.open")).thread as { id: string }).id;
      const offered = ok(await s.call("coordinator.tools.list", { threadId })).tools as {
        name: string;
        effect: string;
      }[];
      expect(offered.find((t) => t.name === shape.tool)).toMatchObject({ effect: "message" });

      const turn = async (text: string) => {
        ok(await s.call("coordinator.send", { threadId, text }));
        await vi.waitFor(
          async () =>
            expect(
              CoordinatorThreadResultSchema.parse(ok(await s.call("coordinator.threads.get", { threadId }))).thread
                .runningTurn,
            ).toBeUndefined(),
          { timeout: 5000 },
        );
      };
      const actions = async () =>
        CoordinatorActionsListResultSchema.parse(ok(await s.call("coordinator.actions.list", { threadId }))).actions;
      const waiting = (index: number) =>
        JSON.parse(s.records[0]!.calls[index]!.result.content[0]!.text) as { waiting: boolean; actionId: string };
      const dispatches = () => s.audit.records.filter((r) => r.operation === "operator.controlSession");
      const nothingReached = async () => {
        expect(s.applied).toEqual([]);
        expect(await s.controlled(runId)).toEqual([]);
        expect(dispatches()).toEqual([]);
      };

      // Proposed: the call answers waiting, and nothing reaches the session.
      await turn("Tell the step.");
      const first = waiting(0);
      expect(first).toMatchObject({ waiting: true, actionId: expect.stringMatching(/^act_/) });
      await nothingReached();
      const [proposed] = await actions();
      expect(proposed).toMatchObject({
        id: first.actionId,
        status: "proposed",
        tool: shape.tool,
        effect: "message",
        args,
      });

      // Denied: still nothing, and the denied action cannot be approved afterwards.
      const denied = ok(
        await s.call("coordinator.actions.decide", { threadId, actionId: first.actionId, decision: "deny" }),
      );
      expect(denied.action).toMatchObject({ status: "denied" });
      await nothingReached();
      const late = await s.call("coordinator.actions.decide", {
        threadId,
        actionId: first.actionId,
        decision: "approve",
        argsDigest: proposed!.argsDigest,
      });
      expect(late).toMatchObject({ ok: false, error: { details: { reason: "not-pending" } } });
      await nothingReached();

      // Proposed again, then approved: dispatched once, to the reviewed session, as the approver.
      await turn("Tell the step after all.");
      const second = waiting(1);
      expect(second).toMatchObject({ waiting: true });
      expect(second.actionId).not.toBe(first.actionId);
      await nothingReached();
      const reviewed = (await actions()).find((a) => a.id === second.actionId)!;
      expect(reviewed).toMatchObject({ status: "proposed", args });
      const approved = ok(
        await s.call("coordinator.actions.decide", {
          threadId,
          actionId: reviewed.id,
          decision: "approve",
          argsDigest: reviewed.argsDigest,
        }),
      );
      expect(approved.action).toMatchObject({ status: "executed", outcome: "ok", decidedBy: "casey" });

      const via = { coordinator: threadId, action: reviewed.id };
      expect(s.applied).toEqual([shape.applied]);
      expect((await s.controlled(runId)).map((e) => e.payload)).toEqual([
        expect.objectContaining({
          stepRunId,
          sessionId: "sess_codex",
          control: shape.applied.kind,
          actor: { principalId: "casey", via },
          route: "coordinator",
        }),
      ]);
      expect(dispatches()).toEqual([
        expect.objectContaining({
          transport: "coordinator",
          actor: expect.objectContaining({ principal: "casey" }),
          outcome: "succeeded",
          via,
        }),
      ]);

      // Approving again reaches nothing more.
      const again = await s.call("coordinator.actions.decide", {
        threadId,
        actionId: reviewed.id,
        decision: "approve",
        argsDigest: reviewed.argsDigest,
      });
      expect(again).toMatchObject({ ok: false, error: { details: { reason: "not-pending" } } });
      expect(s.applied).toEqual([shape.applied]);
      expect(await s.controlled(runId)).toHaveLength(1);
      expect(dispatches()).toHaveLength(1);
      // The words never reach the run's log or the audit log.
      if (shape.tool === "message_agent") {
        expect(JSON.stringify(await s.orchestrator.events(runId))).not.toContain(shape.args.text);
        expect(JSON.stringify(s.audit.records)).not.toContain(shape.args.text);
      }
    },
  );
});

describe("the coordinator's gateway without approvals.message: ask (#1887)", () => {
  it("never offers or calls an ask tool, even when discovery lists its method for the person", async () => {
    const invoked: string[] = [];
    const target = { workspaceId: randomUUID(), instanceId: randomUUID() };
    const gateway = new CoordinatorGateway({
      invoke: async (_actor, method) => {
        invoked.push(method);
        if (method !== "operator.discover")
          return { session: null, runId: "r", stepRunId: "s", asOf: new Date().toISOString() };
        return {
          target,
          protocol: PROTOCOL_VERSION,
          orreryVersion: "test",
          principalId: "casey",
          authentication: "credential",
          scope: { runs: "all", workflows: "*", permissions: ["runs.read", "runs.control"] },
          operations: [],
          allOperations: ["operator.discover", "operator.liveSession", "operator.controlSession"],
          collections: [],
          asOf: new Date().toISOString(),
        };
      },
    });
    const me = { principalId: "casey", credentialId: "cred_1" };
    const listed = (await gateway.list(me)).map((t) => t.name);
    expect(listed).toContain("get_agent_session");
    expect(listed).not.toContain("message_agent");
    expect(listed).not.toContain("set_session_control");
    for (const [name, args] of [
      ["message_agent", { runId: "r", stepRunId: "s", text: "hi" }],
      ["set_session_control", { runId: "r", stepRunId: "s", control: { kind: "model", model: "m" } }],
    ] as const)
      expect(await gateway.call(me, name, args)).toMatchObject({ outcome: "denied", code: "NOT_SUPPORTED" });
    expect(invoked).not.toContain("operator.controlSession");
    expect(await gateway.call(me, "get_agent_session", { runId: "r", stepRunId: "s" })).toMatchObject({
      outcome: "ok",
    });
    expect(invoked).toContain("operator.liveSession");
  });
});
