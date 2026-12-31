/**
 * One-off workflows for the coordinator (#2442, #2445; incubating flag `one-off-workflows`), through
 * the real daemon, transport, gateway and guard with the scripted stand-in agent: a check answers
 * every problem and writes nothing; a proposal is one card holding the daemon's own reading of the
 * graph; approving it starts that graph once, and only while everything the card showed still holds.
 * The start (#2444) is a stand-in here. Synthetic credentials.
 */
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { randomUUID } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost, permissionPolicyPath } from "@orrery/agents";
import {
  AgentSpecSchema,
  FakeClock,
  ONE_OFF_GRAPH_FORMAT,
  TemplateRegistry,
  WorkflowDefinitionSchema,
  WorkflowRegistry,
  type AgentSpec,
} from "@orrery/core";
import { SessionSlots, workflowRevision, type GenerationMaterial } from "@orrery/engine";
import {
  CheckOneOffWorkflowResultSchema,
  CoordinatorActionsListResultSchema,
  CoordinatorOneOffActionArgsSchema,
  CoordinatorThreadResultSchema,
  OPERATOR_TOOLS,
  readOneOffCard,
} from "@orrery/protocol";
import { InMemoryCoordinatorJournal } from "@orrery/store";
import { scriptedCoordinatorFactory, type ScriptedCoordinatorStep } from "@orrery/testing";
import { ControlModel, ReadModel, startDaemon } from "@orrery/daemon";
import {
  CredentialStore,
  MemoryAuditSink,
  OwnershipStore,
  orchestratorResolver,
  type Permission,
} from "../src/auth/index.js";
import {
  coordinatorDigest,
  oneOffShell,
  OneOffStartRefused,
  type OneOffStart,
  type OneOffStartInput,
} from "../src/coordinator/index.js";
import { fixture } from "./fixture.js";

type Answer = { ok: boolean; result?: Record<string, unknown>; error?: { code: string; message?: string } };

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
  vi.stubEnv("ORRERY_INCUBATING", "one-off-workflows");
});
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

const COORD = AgentSpecSchema.parse({ id: "coord", command: "scripted-coordinator" });
const spec = (raw: Record<string, unknown>): AgentSpec => AgentSpecSchema.parse({ command: "agent", ...raw });

const published = (id: string, version: string, step: Record<string, unknown>) =>
  WorkflowDefinitionSchema.parse({
    id,
    name: `The ${id}`,
    version,
    start: "start",
    nodes: { start: { type: "start" }, step, end: { type: "end" } },
    edges: [
      { from: "start", to: "step" },
      { from: "step", to: "end" },
    ],
  });
const INNER = published("inner", "1", { type: "agent", agent: "asks", prompt: "Lint it." });
const SUITE = published("suite", "3", { type: "subworkflow", workflow: "inner" });

/** One configuration generation, built by hand. */
function generation(id: string, over: { suite?: typeof SUITE; model?: string } = {}): GenerationMaterial {
  const agents = new AgentRegistry()
    .addHost(new LocalHost({ id: "local", type: "local" }))
    .addAgent(
      spec({
        id: "asks",
        driver: "claude-agent-sdk",
        roles: ["reviewer"],
        ...(over.model ? { defaultModel: over.model } : {}),
      }),
    )
    .addAgent(spec({ id: "open", permissions: { default: "allow" } }));
  const templates = new TemplateRegistry();
  templates.registerSource("---\nid: review\n---\nReview {{ vars.area }}.\n{{> tone }}");
  templates.registerSource("---\nid: tone\n---\nBe brief.");
  const workflows = new WorkflowRegistry();
  for (const definition of [INNER, over.suite ?? SUITE]) workflows.register(definition);
  return { snapshot: { id }, agents, templates, workflows } as unknown as GenerationMaterial;
}

const GRAPH = {
  start: "start",
  inputSchema: { fields: { area: { type: "string", required: true } } },
  nodes: {
    start: { type: "start" },
    write: { type: "agent", agent: "open", prompt: "Write it under {{ vars.area }}." },
    read: { type: "agent", agent: { role: "reviewer" }, template: "review" },
    keep: { type: "gate", question: "Keep it?" },
    suite: { type: "subworkflow", workflow: "suite" },
    end: { type: "end" },
  },
  edges: [
    { from: "start", to: "write" },
    { from: "write", to: "read" },
    { from: "read", to: "keep" },
    { from: "keep", to: "suite" },
    { from: "suite", to: "end" },
  ],
};
const ARGS = { task: "Add a CSV export", graph: GRAPH, inputs: { area: "src/runs" } };
const BAD_GRAPH = { ...GRAPH, nodes: { ...GRAPH.nodes, write: { type: "agent", agent: "nobody", prompt: "x" } } };

async function setup(
  turns: ScriptedCoordinatorStep[][],
  opts: {
    /** Null: no start is wired. */
    start?: OneOffStart | null;
    clock?: FakeClock;
    approvals?: { read: "allow" | "deny"; message: "ask"; mutate: "ask"; run: "ask" | "deny" };
    oneOffMaxTurns?: number;
    /** The owner's grants instead of the preset's. */
    permissions?: Permission[];
  } = {},
) {
  const f = await fixture();
  const dir = await mkdtemp(join(tmpdir(), "orrery-coordinator-one-off-"));
  closers.push(() => rm(dir, { recursive: true, force: true }));
  const reads = new ReadModel({ orchestrator: f.orchestrator });
  const credentials = new CredentialStore();
  const issued = await credentials.issue({
    principal: "laptop",
    preset: "owner",
    ...(opts.permissions ? { permissions: opts.permissions } : {}),
  });
  const workspaceId = randomUUID();
  const records: { prompts: string[]; calls: { result: { content: { text: string }[] } }[] }[] = [];
  const factory = scriptedCoordinatorFactory({ turns, onOpen: (record) => records.push(record) });
  const registry = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(COORD);
  const journal = new InMemoryCoordinatorJournal(opts.clock ? { clock: opts.clock } : undefined);
  const live = {
    material: generation("generation-1"),
    approvals: opts.approvals ?? {
      read: "allow" as const,
      message: "ask" as const,
      mutate: "ask" as const,
      run: "ask" as const,
    },
  };
  const started: OneOffStartInput[] = [];
  const start: OneOffStart =
    opts.start ??
    (async (input) => {
      input.check();
      started.push(input);
      return { state: "started", runId: "run_one", operationId: "op_one" };
    });
  const daemon = await startDaemon({
    orreryVersion: "test",
    capabilities: ["runs.read", "runs.control"],
    workspaceId,
    identity: { workspaceId, instanceId: randomUUID() },
    reads,
    source: f.orchestrator,
    control: new ControlModel({ orchestrator: f.orchestrator, reads }),
    operatorSources: { events: f.stores.events },
    coordinatorSource: {
      service: {
        journal,
        ...(opts.clock ? { clock: opts.clock } : {}),
        config: () => ({
          agent: COORD.id,
          maxLiveSessions: 1,
          idleCloseMinutes: 10,
          approvals: live.approvals,
          mandates: { maxActions: 20, maxHours: 24 },
          ...(opts.oneOffMaxTurns !== undefined ? { oneOffMaxTurns: opts.oneOffMaxTurns } : {}),
        }),
        host: { sessionFactory: factory, agents: () => registry, slots: new SessionSlots(), scratchRoot: dir },
        oneOff: {
          material: () => live.material,
          context: () => ({}),
          permissionFiles: [permissionPolicyPath(dir)],
          ...(opts.start === null ? {} : { start }),
        },
        updateIntervalMs: 5,
        cancelGraceMs: 200,
      },
    },
    auth: {
      mode: "token",
      credentials,
      ownership: new OwnershipStore(),
      resolver: orchestratorResolver(f.orchestrator),
      audit: new MemoryAuditSink(),
    },
  });
  closers.push(() => daemon.close());
  const call = async (method: string, params: unknown = {}): Promise<Answer> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${issued.token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  const ok = async (method: string, params: unknown = {}) => {
    const answer = await call(method, params);
    expect(answer.ok, `${method}: ${JSON.stringify(answer.error)}`).toBe(true);
    return answer.result!;
  };
  const threadId = ((await ok("coordinator.threads.open", {})) as { thread: { id: string } }).thread.id;
  const turn = async (text: string) => {
    await ok("coordinator.send", { threadId, text });
    await vi.waitFor(
      async () =>
        expect(
          CoordinatorThreadResultSchema.parse(await ok("coordinator.threads.get", { threadId })).thread.runningTurn,
        ).toBeUndefined(),
      { timeout: 5000 },
    );
  };
  const actions = async () =>
    CoordinatorActionsListResultSchema.parse(await ok("coordinator.actions.list", { threadId })).actions;
  const decide = async (decision: "approve" | "deny") => {
    const [action] = await actions();
    return call("coordinator.actions.decide", {
      threadId,
      actionId: action!.id,
      decision,
      ...(decision === "approve" ? { argsDigest: action!.argsDigest } : {}),
    });
  };
  /** What the agent was answered for its `n`th call: the text, and it parsed. */
  const said = (n: number) => records.flatMap((r) => r.calls)[n]!.result.content[0]!.text;
  const answer = (n: number) => JSON.parse(said(n)) as Record<string, unknown>;
  const tools = async () =>
    (
      (await ok("coordinator.tools.list", { threadId })) as {
        tools: { name: string; effect: string; description: string }[];
      }
    ).tools.filter((t) => t.name.includes("one_off"));
  return { ok, dir, live, started, turn, actions, decide, said, answer, tools, records, threadId };
}

const propose: ScriptedCoordinatorStep[] = [
  { call: "run_one_off_workflow", arguments: ARGS },
  { say: "Approve it to start." },
];
const ONE_OFF_GRANTS: Permission[] = ["coordinator.use", "config.read", "config.write", "runs.read", "runs.start"];

describe("which coordinators are offered the tools", () => {
  it("offers both, and neither is in the registry an outside client reads", async () => {
    const s = await setup([]);
    expect((await s.tools()).map((t) => [t.name, t.effect])).toEqual([
      ["check_one_off_workflow", "read"],
      ["run_one_off_workflow", "run"],
    ]);
    // The format the real-model test measured (#2441), word for word.
    expect((await s.tools())[0]!.description).toContain(ONE_OFF_GRAPH_FORMAT);
    expect(OPERATOR_TOOLS.filter((t) => t.name.includes("one_off"))).toEqual([]);
    const all = (
      (await s.ok("coordinator.tools.list", { threadId: s.threadId })) as {
        tools: { name: string; inputSchema: unknown }[];
      }
    ).tools;
    expect(JSON.stringify(all.find((t) => t.name === "request_mandate")!.inputSchema)).not.toContain("one_off");
  });

  it("offers neither with the flag off", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "");
    const s = await setup([[{ call: "check_one_off_workflow", arguments: { graph: GRAPH } }, { say: "No." }]]);
    expect(await s.tools()).toEqual([]);
    await s.turn("check it");
    expect(s.said(0)).toContain("no tool check_one_off_workflow");
  });

  it("offers only the check when nothing can start one, or runs are denied", async () => {
    expect((await (await setup([], { start: null })).tools()).map((t) => t.name)).toEqual(["check_one_off_workflow"]);
    const denied = await setup([], { approvals: { read: "allow", message: "ask", mutate: "ask", run: "deny" } });
    expect((await denied.tools()).map((t) => t.name)).toEqual(["check_one_off_workflow"]);
  });

  it("needs every grant that writing and starting any workflow takes", async () => {
    expect(await (await setup([], { permissions: ONE_OFF_GRANTS })).tools()).toHaveLength(2);
    for (const missing of ["config.read", "config.write", "runs.start"]) {
      const s = await setup([], { permissions: ONE_OFF_GRANTS.filter((p) => p !== missing) });
      expect(await s.tools(), missing).toEqual([]);
    }
  });
});

describe("check_one_off_workflow", () => {
  it("answers the guards of a valid graph, and proposes nothing", async () => {
    const s = await setup([
      [{ call: "check_one_off_workflow", arguments: { graph: GRAPH, inputs: ARGS.inputs } }, { say: "Fine." }],
    ]);
    await s.turn("check it");
    const result = CheckOneOffWorkflowResultSchema.parse(s.answer(0));
    expect(result.validation).toMatchObject({ ok: true, errors: [] });
    expect(result.guards).toEqual({
      graphRevision: expect.stringMatching(/^sha256:/),
      configGeneration: "generation-1",
    });
    expect(await s.actions()).toEqual([]);
    expect(s.started).toEqual([]);
  });

  it("names every problem and its place, and gives no guards", async () => {
    const s = await setup([
      [{ call: "check_one_off_workflow", arguments: { graph: BAD_GRAPH, inputs: {} } }, { say: "Not yet." }],
    ]);
    await s.turn("check it");
    const result = CheckOneOffWorkflowResultSchema.parse(s.answer(0));
    expect(result.validation.ok).toBe(false);
    const paths = result.validation.errors.map((e) => e.path);
    expect(paths.some((p) => p.startsWith("graph.nodes.write"))).toBe(true);
    expect(paths.some((p) => p.startsWith("inputs"))).toBe(true);
    expect(result.guards).toBeUndefined();
  });
});

describe("run_one_off_workflow", () => {
  it("is one card with the daemon's reading of everything that would run", async () => {
    const s = await setup([propose], { oneOffMaxTurns: 12 });
    await s.turn("add an export");
    expect(s.answer(0)).toMatchObject({ waiting: true });
    const [card] = await s.actions();
    expect(card).toMatchObject({ tool: "run_one_off_workflow", effect: "run", status: "proposed" });
    const args = CoordinatorOneOffActionArgsSchema.parse(card!.args);
    expect(args).toMatchObject({ task: ARGS.task, graph: GRAPH, inputs: ARGS.inputs });
    expect(args.checked).toEqual({
      graphRevision: expect.stringMatching(/^sha256:/),
      configGeneration: "generation-1",
      turnLimit: { max: 12 },
      agents: [
        { path: "graph.nodes.write", agentId: "open", hostId: "local", shell: "any" },
        {
          path: "graph.nodes.read",
          agentId: "asks",
          hostId: "local",
          shell: "none",
          template: {
            id: "review",
            text: expect.stringMatching(/^Review \{\{ vars\.area \}\}\.[^]*included template: tone ---\nBe brief\./),
          },
        },
      ],
      questions: [{ path: "graph.nodes.keep", automatic: null }],
      runs: [{ path: "graph.nodes.suite.workflow", id: "suite" }],
      workflows: [
        {
          id: "suite",
          name: "The suite",
          version: "3",
          revision: workflowRevision(SUITE),
          agents: [],
          questions: [],
          runs: ["inner"],
          extras: [],
        },
        {
          id: "inner",
          name: "The inner",
          version: "1",
          revision: workflowRevision(INNER),
          agents: [{ path: "workflow(inner).nodes.step", agentId: "asks", hostId: "local", shell: "none" }],
          questions: [],
          runs: [],
          extras: [],
        },
      ],
    });
    expect(readOneOffCard(card!.args)).toMatchObject({ ok: true });
    // The digest a person approves covers the graph, the inputs, the limit and the generation.
    expect(card!.argsDigest).toBe(coordinatorDigest(card!.args));
    expect(s.started).toEqual([]);
  });

  it("starts exactly that graph once, as the person, and tells the agent the run", async () => {
    const s = await setup([propose, [{ say: "It runs." }]]);
    await s.turn("add an export");
    const [card] = await s.actions();
    expect(await s.decide("approve")).toMatchObject({
      ok: true,
      result: { action: { status: "executed", outcome: "ok", receipt: "run_one" } },
    });
    expect(s.started).toHaveLength(1);
    const checked = CoordinatorOneOffActionArgsSchema.parse(card!.args).checked;
    expect(s.started[0]).toMatchObject({
      ...ARGS,
      turnLimit: { max: 30 },
      graphRevision: checked.graphRevision,
      configGeneration: "generation-1",
      workflows: [
        { id: "suite", version: "3", revision: workflowRevision(SUITE) },
        { id: "inner", version: "1", revision: workflowRevision(INNER) },
      ],
      approver: { principalId: "laptop" },
      via: { coordinator: s.threadId, action: card!.id },
    });
    await s.decide("approve");
    expect(s.started).toHaveLength(1);
    await s.turn("how did it go?");
    expect(s.records.flatMap((r) => r.prompts).at(-1)).toContain("run run_one");
  });

  it("answers an invalid graph to the agent and never raises a card", async () => {
    const s = await setup([
      [{ call: "run_one_off_workflow", arguments: { ...ARGS, graph: BAD_GRAPH } }, { say: "I will fix it." }],
      [{ call: "run_one_off_workflow", arguments: { ...ARGS, checked: { shell: "none" } } }, { say: "No." }],
    ]);
    await s.turn("add an export");
    expect(s.answer(0)).toMatchObject({
      error: { code: "WORKFLOW_INVALID", message: expect.stringContaining("graph.nodes.write") },
    });
    // The daemon's reading is never the agent's to supply.
    await s.turn("again");
    expect(s.answer(1)).toMatchObject({ error: { code: "PROTOCOL_MESSAGE" } });
    expect(await s.actions()).toEqual([]);
  });

  it("refuses a graph that is over the action limit only with its reading added", async () => {
    const s = await setup([propose]);
    s.live.material.templates.registerSource(`---\nid: tone\n---\n${"Be brief. ".repeat(7000)}`);
    await s.turn("add an export");
    expect(s.said(0)).toContain("over the 64 KiB");
    expect(await s.actions()).toEqual([]);
  });

  it("refuses a graph its card cannot show whole, with the reason, and raises no card", async () => {
    // Valid to run, but two of its branches have one path, so the card cannot tell which was checked.
    const suite = { workflow: "suite" };
    const inner = {
      start: "start",
      nodes: { start: { type: "start" }, fan: { type: "parallel", branches: { b: suite } }, end: { type: "end" } },
      edges: [
        { from: "start", to: "fan" },
        { from: "fan", to: "end" },
      ],
    };
    const branches = { a: { graph: inner }, "a.graph.nodes.fan.branches.b": suite };
    const graph = { ...GRAPH, nodes: { ...GRAPH.nodes, suite: { type: "parallel", branches } } };
    const s = await setup([
      [{ call: "check_one_off_workflow", arguments: { graph, inputs: ARGS.inputs } }, { say: "It is valid." }],
      [{ call: "run_one_off_workflow", arguments: { ...ARGS, graph } }, { say: "I will rewrite it." }],
    ]);
    await s.turn("add an export");
    expect(s.answer(0)).toMatchObject({ validation: { ok: true } });
    await s.turn("run it");
    expect(s.answer(1)).toMatchObject({
      error: { code: "WORKFLOW_INVALID", message: expect.stringContaining("names one step twice") },
    });
    expect(await s.actions()).toEqual([]);
    expect(s.started).toEqual([]);
  });

  it("starts nothing when it is denied", async () => {
    const s = await setup([propose]);
    await s.turn("add an export");
    await s.decide("deny");
    expect((await s.actions())[0]).toMatchObject({ status: "denied" });
    expect(s.started).toEqual([]);
  });

  it("starts nothing once anything the card showed has changed", async () => {
    const changes: [string, (s: Awaited<ReturnType<typeof setup>>) => unknown][] = [
      ["the configuration generation", (s) => (s.live.material = generation("generation-2"))],
      [
        "a published workflow",
        (s) =>
          (s.live.material = generation("generation-1", {
            suite: published("suite", "3", { type: "agent", agent: "open", prompt: "Something else." }),
          })),
      ],
      ["an agent's model", (s) => (s.live.material = generation("generation-1", { model: "another" }))],
      [
        "an agent's saved permissions",
        (s) =>
          writeFile(
            permissionPolicyPath(s.dir),
            JSON.stringify({ version: 1, agents: { asks: [{ match: { kind: "execute" }, decision: "allow" }] } }),
          ),
      ],
    ];
    for (const [what, change] of changes) {
      const s = await setup([propose, [{ say: "I will propose it again." }]]);
      await s.turn("add an export");
      await change(s);
      expect(await s.decide("approve"), what).toMatchObject({
        result: { action: { outcome: "failed", code: "ONE_OFF_CHANGED", attempted: false } },
      });
      expect(s.started, what).toEqual([]);
    }
  });

  it("starts nothing when the approval lapses, or the grant goes, before the first write", async () => {
    const clock = new FakeClock(Date.parse("2026-12-25T00:00:00Z"));
    const slow = await setup([propose], {
      clock,
      start: async (input) => {
        clock.advance(6 * 60_000);
        input.check();
        return { state: "started", runId: "run_late", operationId: "op_late" };
      },
    });
    await slow.turn("add an export");
    expect(await slow.decide("approve")).toMatchObject({
      result: { action: { outcome: "failed", code: "lapsed", attempted: false } },
    });

    const cut: { s?: Awaited<ReturnType<typeof setup>> } = {};
    cut.s = await setup([propose], {
      start: async (input) => {
        cut.s!.live.approvals = { ...cut.s!.live.approvals, run: "deny" };
        input.check();
        return { state: "started", runId: "run_late", operationId: "op_late" };
      },
    });
    await cut.s.turn("add an export");
    expect(await cut.s.decide("approve")).toMatchObject({
      result: { action: { outcome: "failed", code: "AUTH_FORBIDDEN", attempted: false } },
    });
  });

  it("records a refused start as failed, and an unconfirmed or broken one as unknown", async () => {
    const outcomes: [OneOffStart, Record<string, unknown>][] = [
      [
        async () => ({ state: "refused", code: "LIMIT_EXCEEDED", message: "busy" }),
        { outcome: "failed", code: "LIMIT_EXCEEDED", attempted: false },
      ],
      [
        async () => ({ state: "unknown", message: "cut off", runId: "run_maybe" }),
        { outcome: "unknown", code: "unconfirmed" },
      ],
      [() => Promise.reject(new Error("disk")), { outcome: "unknown", code: "unconfirmed" }],
      [
        () => Promise.reject(new OneOffStartRefused("lapsed", "late")),
        { outcome: "failed", code: "lapsed", attempted: false },
      ],
    ];
    for (const [start, expected] of outcomes) {
      const s = await setup([propose], { start });
      await s.turn("add an export");
      expect(await s.decide("approve")).toMatchObject({ result: { action: expected } });
    }
  });
});

describe("whether an agent may run commands without asking", () => {
  const sdk = { id: "a", driver: "claude-agent-sdk" };
  const rules = (...list: unknown[]) => ({ ...sdk, permissions: { rules: list } });
  const allow = (match: object) => ({ match, decision: "allow" });
  const cases: [string, Record<string, unknown>, string][] = [
    ["no rules: every command asks", sdk, "none"],
    ["default allow", { ...sdk, permissions: { default: "allow" } }, "any"],
    ["every command allowed", rules(allow({ kind: "execute" })), "any"],
    ["a rule for any kind of call", rules(allow({})), "any"],
    ["unclassified calls, which may be commands", rules(allow({ kind: "other" })), "any"],
    ["a place does not limit what a command does", rules(allow({ kind: "execute", scope: "workspace" })), "any"],
    ["certain commands", rules(allow({ kind: "execute", titlePattern: "^npm test$" })), "some"],
    ["a pattern that matches everything", rules(allow({ kind: "execute", titlePattern: ".*" })), "any"],
    ["a rule about edits", rules(allow({ kind: "edit" })), "none"],
    [
      "an earlier ask for every command",
      rules({ match: { kind: "execute" }, decision: "ask" }, allow({ kind: "execute" })),
      "none",
    ],
    [
      "a command rule turns every allow into an ask",
      rules({ match: { kind: "execute", command: "git push" }, decision: "deny" }, allow({ kind: "edit" })),
      "none",
    ],
    ["an ACP agent may allow more itself", { id: "a" }, "unknown"],
    ["an ACP agent that only opted into the hook", { id: "a", nativeToolHook: "experimental" }, "unknown"],
    [
      "an ACP agent with the hook and a narrow rule",
      {
        id: "a",
        nativeToolHook: "experimental",
        permissions: rules(allow({ kind: "execute", titlePattern: "^npm test$" })).permissions,
      },
      "unknown",
    ],
    ["an ACP agent allowed everything", { id: "a", permissions: { default: "allow" } }, "any"],
    ["Codex app-server runs commands in its sandbox", { id: "a", command: "codex", driver: "codex-app-server" }, "any"],
    [
      "another daemon's agents",
      { id: "a", type: "orrery-daemon", command: "", profile: "box", workflow: "w" },
      "unknown",
    ],
  ];
  it.each(cases)("%s", async (_, agent, expected) => {
    expect(await oneOffShell(spec(agent), [])).toBe(expected);
  });

  it("is unknown when the saved permissions cannot be read", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-one-off-shell-"));
    closers.push(() => rm(dir, { recursive: true, force: true }));
    await writeFile(permissionPolicyPath(dir), "not json");
    expect(await oneOffShell(spec(sdk), [permissionPolicyPath(dir)])).toBe("unknown");
  });
});
