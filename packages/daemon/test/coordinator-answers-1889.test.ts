/**
 * Answers through the coordinator (#1889, C2.5; incubating flag `coordinator`). At the gateway, over
 * a discovery and an input list that a test moves under the action: what an answer's action stores,
 * and every refusal at the proposal and again at the call (a permission ask with its link, "always",
 * a closed turn, a moved revision, another daemon's question, a changed input). Over the daemon:
 * a gate answered on the card is the person's own `human.answered`, with the approver and `via`;
 * a gate answered elsewhere first is never answered again by an old approval. Synthetic credentials.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { randomUUID } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import { AgentSpecSchema, OrreryError, parseWorkflow, type CoordinatorVia, type MutationActor } from "@orrery/core";
import { SessionSlots } from "@orrery/engine";
import {
  CoordinatorActionsListResultSchema,
  CoordinatorThreadResultSchema,
  encodeElicitationAnswer,
  type OpenInputView,
} from "@orrery/protocol";
import { InMemoryCoordinatorJournal } from "@orrery/store";
import { scriptedCoordinatorFactory, type ScriptedCoordinatorRecord } from "@orrery/testing";
import { ControlModel, ReadModel, startDaemon } from "@orrery/daemon";
import {
  CoordinatorDispatchLapsed,
  CoordinatorGateway,
  COORDINATOR_PENDING_KEY,
  type PendingInputSnapshot,
} from "../src/coordinator/index.js";
import { OperatorReadModel } from "../src/operator-read-model.js";
import type { Principal } from "../src/auth/principal.js";
import { CredentialStore, MemoryAuditSink, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { fixture } from "./fixture.js";

beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
  vi.stubEnv("ORRERY_INCUBATING", "");
});
afterEach(() => vi.unstubAllEnvs());

const THREAD = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB";
const OWNER: MutationActor = { principalId: "laptop", credentialId: "cred_owner" };
const VIA: CoordinatorVia = { coordinator: THREAD, action: "act_9" };
/** The approval's deadline as `CoordinatorGateway.execute` asks it (#1885): not passed. */
const due = () => true;

describe("answers at the gateway (#1889)", () => {
  const target = {
    workspaceId: "a05d4634-3cb0-451c-b0ba-6255ac03bf89",
    instanceId: "030ed95f-f03c-49c0-a3ae-8c932c508311",
  };
  const principal: Principal = {
    id: "laptop",
    kind: "credential",
    credentialId: "cred_owner",
    scope: { runs: "all", workflows: "*" },
    permissions: new Set(["runs.read", "artifacts.read", "workflows.read", "plan.read", "agents.read"]),
  };

  function input(over: Partial<OpenInputView> = {}): OpenInputView {
    return {
      id: "req_1",
      kind: "decision",
      question: "Ship the rollout?",
      options: [
        { id: "approve", label: "Approve and ship" },
        { id: "hold", label: "Hold for now" },
      ],
      context: { secret: "never copied" },
      runId: "run-gate",
      runName: "sdlc",
      stepRunId: "s1",
      requestedAt: new Date(0).toISOString(),
      waitingMs: 5,
      artifacts: [],
      ...over,
    };
  }

  /** A gateway whose `inputs.list` answers whatever `state.inputs` holds when it is asked. */
  function gateway() {
    const state: { inputs: OpenInputView[] } = { inputs: [] };
    const made: { method: string; params: unknown; via: CoordinatorVia }[] = [];
    const reads = new OperatorReadModel({
      target,
      orreryVersion: "test",
      protocol: { major: 2, minor: 85 },
      current: async () => principal,
      allowsRun: async () => true,
      collections: {},
      operations: () => ["operator.discover", "operator.page", "inputs.list"],
    });
    const g = new CoordinatorGateway({
      invoke: async (_actor, method) => {
        if (method === "operator.discover") return reads.discover();
        if (method === "inputs.list")
          return {
            inputs: structuredClone(state.inputs),
            waiting: state.inputs.length,
            asOf: new Date(0).toISOString(),
          };
        throw new OrreryError("NOT_SUPPORTED", method);
      },
      approvals: () => ({ read: "allow", message: "ask", mutate: "ask", run: "ask" }),
      mayAct: () => true,
      execute: async (_approver, method, params, via, due) => {
        // As the guarded table does (#1885): the deadline is asked last, before the handler.
        if (!due()) throw new CoordinatorDispatchLapsed();
        made.push({ method, params, via });
        // Answers that fit each tool's contract: one that does not is `unknown`, never ok (#1885).
        return method === "operator.revise"
          ? {
              state: "resolved",
              operationId: "op_1",
              replayed: false,
              result: {
                revisionId: "rev_1",
                target: (params as { command: { target: unknown } }).command.target,
                state: "pending",
                attemptId: "att_1",
                currentRevisionId: "rev_1",
                expectedRevision: "cas_2",
              },
            }
          : { runId: "run-gate", requestId: "req_1", asOf: new Date().toISOString() };
      },
    });
    /** Propose `args` for `tool`: the stored arguments of a gated call, or the refusal. */
    const propose = async (tool: string, args: Record<string, unknown>) => g.call(OWNER, tool, args);
    return { g, state, made, propose };
  }

  const durable = {
    decision: {
      lifetime: "durable",
      runId: "run-gate",
      stepRunId: "s1",
      requestId: "req_1",
      optionId: "approve",
      resume: false,
    },
  };
  const liveTarget = {
    instanceId: target.instanceId,
    sessionId: "sess_1",
    turnId: "turn_1",
    invocationId: "inv_1",
    runId: "run-gate",
    stepRunId: "s1",
    requestId: "req_1",
  };
  const form = {
    message: "Which database?",
    fields: [{ key: "db", kind: "choice", required: true, options: [{ value: "pg", label: "Postgres" }] }],
  };
  const question = (over: Partial<OpenInputView> = {}) =>
    input({
      kind: "question",
      question: "Which database?",
      options: [],
      context: { elicitation: form, toolCall: { title: "not shown" } },
      live: { target: liveTarget, state: "pending" },
      agent: { id: "builder", hostId: "local" },
      ...over,
    });
  const liveAnswer = {
    decision: {
      lifetime: "live",
      live: liveTarget,
      optionId: encodeElicitationAnswer({ action: "accept", content: { db: "pg" } }),
    },
  };

  it("stores the input as the card shows it beside the agent's call, and makes only the agent's call", async () => {
    const { g, state, made, propose } = gateway();
    state.inputs = [input()];
    const gated = await propose("respond_to_approval", durable);
    expect(gated).toMatchObject({ outcome: "gated", tool: "respond_to_approval", method: "operator.answer" });
    const args = (gated as { args: Record<string, unknown> }).args;
    expect(args.decision).toEqual(durable.decision);
    const pending = args[COORDINATOR_PENDING_KEY] as PendingInputSnapshot;
    expect(pending).toMatchObject({
      inputId: "req_1",
      runId: "run-gate",
      stepRunId: "s1",
      kind: "decision",
      question: "Ship the rollout?",
      options: input().options,
      attention: "orrery://gate/req_1",
      // The coordinator's suggestion, marked as its own.
      suggested: { by: "coordinator", optionId: "approve", optionLabel: "Approve and ship" },
      fingerprint: expect.stringMatching(/^sha256:[0-9a-f]{64}$/),
    });
    // Nothing of the input's context but a question's form is copied.
    expect(JSON.stringify(pending)).not.toContain("never copied");
    expect(made).toEqual([]);
    // The agent cannot supply the input it answers.
    expect(await propose("respond_to_approval", { ...durable, [COORDINATOR_PENDING_KEY]: pending })).toMatchObject({
      outcome: "error",
      code: "PROTOCOL_MESSAGE",
    });

    const done = await g.execute(OWNER, "respond_to_approval", args, VIA, due);
    expect(done).toMatchObject({ outcome: "ok", made: true });
    // The call is the agent's exact call, with the daemon's target: never the snapshot.
    expect(made).toEqual([{ method: "operator.answer", params: { ...durable, target }, via: VIA }]);
  });

  it("never answers an input once the approval has lapsed, before or inside the dispatch (#1885)", async () => {
    const { g, state, made, propose } = gateway();
    state.inputs = [input()];
    const gated = (await propose("respond_to_approval", durable)) as { args: Record<string, unknown> };
    // Lapsed by the time the input was read again: refused before the dispatch.
    expect(await g.execute(OWNER, "respond_to_approval", gated.args, VIA, () => false)).toMatchObject({
      outcome: "failed",
      made: false,
      code: "lapsed",
    });
    // Lapsed between the gateway's last check and the handler: refused inside the dispatch.
    let asked = 0;
    expect(await g.execute(OWNER, "respond_to_approval", gated.args, VIA, () => ++asked < 2)).toMatchObject({
      outcome: "failed",
      made: false,
      code: "lapsed",
    });
    expect(made).toEqual([]);
  });

  it("refuses a permission ask with a link to its card, at the proposal and again at the call", async () => {
    const { g, state, made, propose } = gateway();
    state.inputs = [input({ kind: "permission", question: "Run rm?", options: [{ id: "allow", label: "Allow" }] })];
    const refused = await propose("respond_to_approval", {
      decision: { ...durable.decision, optionId: "allow" },
    });
    expect(refused).toMatchObject({ outcome: "denied", code: "AUTH_FORBIDDEN", refs: ["orrery://gate/req_1"] });
    expect((refused as { message: string }).message).toContain("orrery://gate/req_1");

    // Proposed while the record said decision; a permission ask by the time the call is due.
    state.inputs = [input()];
    const gated = (await propose("respond_to_approval", durable)) as { args: Record<string, unknown> };
    state.inputs = [input({ kind: "permission" })];
    expect(await g.execute(OWNER, "respond_to_approval", gated.args, VIA, due)).toMatchObject({
      outcome: "failed",
      made: false,
      code: "AUTH_FORBIDDEN",
      refs: ["orrery://gate/req_1"],
    });
    expect(made).toEqual([]);
  });

  it("never gives an always or remembered answer", async () => {
    const { g, state, made, propose } = gateway();
    state.inputs = [
      input({
        options: [
          { id: "allow_always", label: "Allow" },
          { id: "yes", label: "Always allow" },
          { id: "session", label: "Allow for this session" },
          { id: "approve", label: "Approve" },
        ],
      }),
    ];
    for (const optionId of ["allow_always", "yes", "session"])
      expect(await propose("respond_to_approval", { decision: { ...durable.decision, optionId } })).toMatchObject({
        outcome: "denied",
        code: "ALWAYS_REFUSED",
      });
    // An `always` field is refused by name, before the schema would only call it unknown.
    expect(
      await propose("respond_to_approval", {
        decision: { ...durable.decision, always: { decision: "allow", previewRef: "x" } },
      }),
    ).toMatchObject({ outcome: "denied", code: "ALWAYS_REFUSED" });
    // And at the call, should one ever be stored.
    const gated = (await propose("respond_to_approval", durable)) as { args: Record<string, unknown> };
    const decision = gated.args.decision as Record<string, unknown>;
    expect(
      await g.execute(OWNER, "respond_to_approval", { ...gated.args, decision: { ...decision, always: {} } }, VIA, due),
    ).toMatchObject({ outcome: "failed", made: false, code: "ALWAYS_REFUSED" });
    expect(made).toEqual([]);
  });

  it("answers a live question only while its turn is open: a closed turn is never answered late", async () => {
    const { g, state, made, propose } = gateway();
    state.inputs = [question()];
    const gated = (await propose("respond_to_approval", liveAnswer)) as { args: Record<string, unknown> };
    expect(gated).toMatchObject({ outcome: "gated" });
    expect(gated.args[COORDINATOR_PENDING_KEY]).toMatchObject({
      kind: "question",
      form,
      live: liveTarget,
      agent: { id: "builder", hostId: "local" },
    });
    expect(JSON.stringify(gated.args[COORDINATOR_PENDING_KEY])).not.toContain("not shown");

    // The turn ended: the callback expired, then the input left the list.
    state.inputs = [question({ live: { target: liveTarget, state: "expired" } })];
    expect(await g.execute(OWNER, "respond_to_approval", gated.args, VIA, due)).toMatchObject({
      outcome: "failed",
      made: false,
      code: "INPUT_CLOSED",
    });
    state.inputs = [];
    expect(await g.execute(OWNER, "respond_to_approval", gated.args, VIA, due)).toMatchObject({
      outcome: "failed",
      made: false,
      code: "INPUT_CLOSED",
    });
    // Asked again in a new turn: the old approval does not reach the new question.
    state.inputs = [
      question({ live: { target: { ...liveTarget, turnId: "turn_2", invocationId: "inv_2" }, state: "pending" } }),
    ];
    expect(await g.execute(OWNER, "respond_to_approval", gated.args, VIA, due)).toMatchObject({
      outcome: "failed",
      made: false,
      code: "INPUT_CHANGED",
    });
    // Closed already at the proposal: not proposed.
    state.inputs = [question({ live: { target: liveTarget, state: "expired" } })];
    expect(await propose("respond_to_approval", liveAnswer)).toMatchObject({ outcome: "denied", code: "INPUT_CLOSED" });
    expect(made).toEqual([]);
  });

  it("answers a live question only on the daemon that owns its turn", async () => {
    const { g, state, made, propose } = gateway();
    const elsewhere = { ...liveTarget, instanceId: "11111111-2222-4333-8444-555555555555" };
    state.inputs = [question({ live: { target: elsewhere, state: "pending" } })];
    expect(
      await propose("respond_to_approval", { decision: { ...liveAnswer.decision, live: elsewhere } }),
    ).toMatchObject({ outcome: "denied", code: "INPUT_NOT_OWNED" });
    state.inputs = [question({ live: { target: liveTarget, state: "owner-unavailable" } })];
    expect(await propose("respond_to_approval", liveAnswer)).toMatchObject({
      outcome: "denied",
      code: "INPUT_NOT_OWNED",
    });
    // Owned here at the proposal, not by the time the call is due.
    state.inputs = [question()];
    const gated = (await propose("respond_to_approval", liveAnswer)) as { args: Record<string, unknown> };
    state.inputs = [question({ live: { target: liveTarget, state: "owner-unavailable" } })];
    expect(await g.execute(OWNER, "respond_to_approval", gated.args, VIA, due)).toMatchObject({
      outcome: "failed",
      made: false,
      code: "INPUT_NOT_OWNED",
    });
    expect(made).toEqual([]);
  });

  it("binds a revision to its token: a moved revision is refused at the proposal and at the call", async () => {
    const { g, state, made, propose } = gateway();
    const revTarget = {
      runId: "run-gate",
      stepRunId: "s1",
      requestId: "req_1",
      destinationId: "dst_1",
      expectedRevision: "cas_1",
    };
    const boundary = (expectedRevision: string) => ({
      target: { ...revTarget, expectedRevision },
      capability: {
        actionId: "changes",
        destinationNodeId: "build",
        composition: "replace-revision-slot" as const,
        payload: { kind: "text" as const, maxBytes: 8192 },
      },
      destinationDescription: "build",
    });
    const revise = {
      command: { target: revTarget, payload: { kind: "text", text: "use the v2 API" }, actionId: "changes" },
    };
    state.inputs = [input({ revision: boundary("cas_2") })];
    expect(await propose("revise_input", revise)).toMatchObject({ outcome: "denied", code: "INPUT_CHANGED" });

    state.inputs = [input({ revision: boundary("cas_1") })];
    const gated = (await propose("revise_input", revise)) as { args: Record<string, unknown> };
    expect(gated).toMatchObject({ outcome: "gated", method: "operator.revise" });
    expect(gated.args[COORDINATOR_PENDING_KEY]).toMatchObject({
      revision: boundary("cas_1"),
      suggested: { by: "coordinator", revisionActionId: "changes" },
    });
    // The revision option is not answered as a plain option.
    expect(
      await propose("respond_to_approval", { decision: { ...durable.decision, optionId: "changes" } }),
    ).toMatchObject({ outcome: "denied", code: "REVISION_REQUIRED" });

    state.inputs = [input({ revision: boundary("cas_2") })];
    expect(await g.execute(OWNER, "revise_input", gated.args, VIA, due)).toMatchObject({
      outcome: "failed",
      made: false,
      code: "INPUT_CHANGED",
    });
    expect(made).toEqual([]);
    state.inputs = [input({ revision: boundary("cas_1") })];
    expect(await g.execute(OWNER, "revise_input", gated.args, VIA, due)).toMatchObject({ outcome: "ok", made: true });
    expect(made).toHaveLength(1);
    expect(made[0]!.params).not.toHaveProperty(COORDINATOR_PENDING_KEY);
  });

  it("refuses a changed or re-asked input, an option it does not offer, and a snapshot that is not the input's", async () => {
    const { g, state, made, propose } = gateway();
    state.inputs = [input()];
    expect(
      await propose("respond_to_approval", { decision: { ...durable.decision, optionId: "ship-it" } }),
    ).toMatchObject({ outcome: "denied", code: "NOT_AN_OPTION" });
    const gated = (await propose("respond_to_approval", durable)) as { args: Record<string, unknown> };

    // Other options under the same id: changed.
    state.inputs = [input({ options: [{ id: "approve", label: "Approve and delete prod" }] })];
    expect(await g.execute(OWNER, "respond_to_approval", gated.args, VIA, due)).toMatchObject({
      code: "INPUT_CHANGED",
    });
    // Asked again by another step attempt.
    state.inputs = [input({ stepRunId: "s2" })];
    expect(await g.execute(OWNER, "respond_to_approval", gated.args, VIA, due)).toMatchObject({
      code: "INPUT_CHANGED",
    });
    // A snapshot edited after the proposal is not the input that was checked.
    state.inputs = [input()];
    const edited = {
      ...gated.args,
      [COORDINATOR_PENDING_KEY]: { ...(gated.args[COORDINATOR_PENDING_KEY] as object), question: "Something else?" },
    };
    expect(await g.execute(OWNER, "respond_to_approval", edited, VIA, due)).toMatchObject({ code: "INPUT_CHANGED" });
    // No snapshot at all: an answer is never made blind.
    const { [COORDINATOR_PENDING_KEY]: _p, ...bare } = gated.args;
    expect(await g.execute(OWNER, "respond_to_approval", bare, VIA, due)).toMatchObject({ code: "NOT_EXECUTABLE" });
    // An input list that does not answer fails closed.
    state.inputs = [{ id: "req_1" } as unknown as OpenInputView];
    expect(await g.execute(OWNER, "respond_to_approval", gated.args, VIA, due)).toMatchObject({
      code: "INPUT_UNREADABLE",
    });
    expect(made).toEqual([]);
  });
});

// ------------------------------------------------------------------------------- over the daemon

type Answer = {
  ok: boolean;
  result?: Record<string, unknown>;
  error?: { code: string; details?: { reason?: string } };
};

const closers: (() => Promise<void> | void)[] = [];
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
});

const AGENT = AgentSpecSchema.parse({ id: "coord", command: "scripted-coordinator" });
const GATE_ANSWER = {
  decision: {
    lifetime: "durable",
    runId: "run-ask",
    stepRunId: "s-ask",
    requestId: "hi-ask",
    optionId: "approve",
    resume: false,
  },
};

/**
 * A run parked on a decision its agent step asked (not a pinned workflow gate, which the fixture's
 * legacy runs cannot list under token authentication): the input the coordinator answers.
 */
async function parkedRun(f: Awaited<ReturnType<typeof fixture>>) {
  const created = (await f.stores.events.read("run-gate")).find((e) => e.type === "run.created")!;
  const workflow = parseWorkflow(`
id: asked
name: asked
start: s
nodes:
  s: { type: start }
  write: { type: agent, agent: builder, prompt: "write it" }
  e: { type: end }
edges: [{ from: s, to: write }, { from: write, to: e }]
`);
  f.orchestrator.workflows.register(workflow);
  const append = (type: string, payload: unknown) =>
    f.stores.events.append({ type, runId: "run-ask", payload } as Parameters<typeof f.stores.events.append>[0]);
  await append("run.created", { ...created.payload, workflowId: workflow.id, workflowVersion: workflow.version });
  await append("run.started", {});
  await append("step.scheduled", { stepRunId: "s-ask", nodeId: "write", nodeType: "agent", attempt: 1 });
  await append("step.started", { stepRunId: "s-ask", inputArtifactIds: [] });
  await append("human.requested", {
    stepRunId: "s-ask",
    requestId: "hi-ask",
    kind: "decision",
    question: "Ship the rollout?",
    options: [
      { id: "approve", label: "Approve and ship" },
      { id: "hold", label: "Hold for now", consequence: "The rollout stays parked until someone answers again." },
    ],
    context: {},
  });
  await append("step.waiting", { stepRunId: "s-ask", on: "human-input", detail: "hi-ask" });
  await append("run.paused", { reason: "human input" });
}

async function daemonSetup() {
  const f = await fixture();
  await parkedRun(f);
  const reads = new ReadModel({ orchestrator: f.orchestrator });
  const credentials = new CredentialStore();
  const owner = (await credentials.issue({ principal: "laptop", preset: "owner" })).token;
  const workspaceId = randomUUID();
  const identity = { workspaceId, instanceId: randomUUID() };
  const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-coordinator-"));
  closers.push(() => rm(scratchRoot, { recursive: true, force: true }));
  const records: ScriptedCoordinatorRecord[] = [];
  const factory = scriptedCoordinatorFactory({
    turns: [[{ call: "respond_to_approval", arguments: GATE_ANSWER }, { say: "Proposed." }], [{ say: "Noted." }]],
    onOpen: (record) => records.push(record),
  });
  const registry = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(AGENT);
  const journal = new InMemoryCoordinatorJournal();
  const audit = new MemoryAuditSink();
  const control = new ControlModel({ orchestrator: f.orchestrator, reads });
  const daemon = await startDaemon({
    orreryVersion: "test",
    capabilities: ["runs.read", "runs.control"],
    workspaceId,
    identity,
    reads,
    source: f.orchestrator,
    control,
    operatorSources: { events: f.stores.events },
    coordinatorSource: {
      service: {
        journal,
        config: () => ({
          agent: AGENT.id,
          maxLiveSessions: 1,
          idleCloseMinutes: 10,
          approvals: { read: "allow", message: "ask", mutate: "ask", run: "ask" },
        }),
        host: { sessionFactory: factory, agents: () => registry, slots: new SessionSlots(), scratchRoot },
        updateIntervalMs: 5,
        cancelGraceMs: 200,
      },
    },
    auth: {
      mode: "token",
      credentials,
      ownership: new OwnershipStore(),
      resolver: orchestratorResolver(f.orchestrator),
      audit,
    },
  });
  closers.push(() => daemon.close());
  const call = async (method: string, params: unknown = {}): Promise<Answer> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${owner}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  const thread = async (threadId: string) =>
    CoordinatorThreadResultSchema.parse((await call("coordinator.threads.get", { threadId })).result).thread;
  const threadId = ((await call("coordinator.threads.open", {})).result as { thread: { id: string } }).thread.id;
  const turn = async (text: string) => {
    expect((await call("coordinator.send", { threadId, text })).ok).toBe(true);
    await vi.waitFor(async () => expect((await thread(threadId)).runningTurn).toBeUndefined(), { timeout: 5000 });
  };
  const actions = async () =>
    CoordinatorActionsListResultSchema.parse((await call("coordinator.actions.list", { threadId })).result).actions;
  const answered = async () => (await f.stores.events.read("run-ask")).filter((e) => e.type === "human.answered");
  return { f, call, threadId, turn, actions, answered, records, journal, audit, identity };
}

describe("answers over the daemon (#1889)", () => {
  it("a gate answered on the card is the person's own human.answered, with the approver and via", async () => {
    const s = await daemonSetup();
    await s.turn("approve the rollout gate");
    const [action] = await s.actions();
    expect(action).toMatchObject({ tool: "respond_to_approval", status: "proposed" });
    // The card's material: the agent's exact answer, and the input as Attention shows it.
    expect(action!.args).toMatchObject({
      decision: GATE_ANSWER.decision,
      pending: {
        inputId: "hi-ask",
        kind: "decision",
        question: "Ship the rollout?",
        options: [
          { id: "approve", label: "Approve and ship" },
          { id: "hold", label: "Hold for now", consequence: expect.any(String) },
        ],
        artifactIds: [],
        attention: "orrery://gate/hi-ask",
        suggested: { by: "coordinator", optionId: "approve", optionLabel: "Approve and ship" },
      },
    });
    expect(await s.answered()).toEqual([]);

    const decided = await s.call("coordinator.actions.decide", {
      threadId: s.threadId,
      actionId: action!.id,
      decision: "approve",
      argsDigest: action!.argsDigest,
    });
    expect(decided.result?.action).toMatchObject({ status: "executed", outcome: "ok", decidedBy: "laptop" });
    const via = { coordinator: s.threadId, action: action!.id };
    const answered = await s.answered();
    expect(answered).toHaveLength(1);
    expect(answered[0]!.payload).toMatchObject({
      requestId: "hi-ask",
      answer: "approve",
      actor: { principalId: "laptop", via },
    });
    expect(s.audit.records).toEqual(
      expect.arrayContaining([
        expect.objectContaining({ operation: "operator.answer", outcome: "succeeded", transport: "coordinator", via }),
      ]),
    );
    await s.turn("done?");
    expect(s.records[0]!.prompts[1]).toContain("approved and made as the person: ok");
  });

  it("a gate answered elsewhere before the approval: the approval answers nothing, and says so", async () => {
    const s = await daemonSetup();
    await s.turn("approve the rollout gate");
    const [action] = await s.actions();
    // The person answers the gate in Attention while the card waits.
    expect(
      (
        await s.call("inputs.answer", {
          runId: "run-ask",
          requestId: "hi-ask",
          optionId: "hold",
          resume: false,
        })
      ).ok,
    ).toBe(true);
    const decided = await s.call("coordinator.actions.decide", {
      threadId: s.threadId,
      actionId: action!.id,
      decision: "approve",
      argsDigest: action!.argsDigest,
    });
    expect(decided.result?.action).toMatchObject({ status: "executed", outcome: "failed", code: "INPUT_CLOSED" });
    const answered = await s.answered();
    expect(answered).toHaveLength(1);
    expect(answered[0]!.payload).toMatchObject({ answer: "hold" });
    expect(answered[0]!.payload.actor).not.toHaveProperty("via");
    await s.turn("done?");
    expect(s.records[0]!.prompts[1]).toContain("approved, but not applied");
    expect(s.records[0]!.prompts[1]).toContain("nothing was answered");
  });
});
