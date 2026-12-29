/**
 * Eval trial runs (#2465, incubating flag `evals`): who may mark one, that every run of its tree and
 * every restart keeps the mark, that it neither reads nor teaches project memory, and that a run
 * without the mark is as it was.
 */
import { randomUUID } from "node:crypto";
import { rm } from "node:fs/promises";
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  AgentSpecSchema,
  memorySessionPlace,
  OrreryError,
  parseWorkflow,
  reduceRun,
  reduceRunSummary,
  runSummary,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  type EvalTrial,
  type MutationActor,
} from "@orrery/core";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import { memoryStores, type Stores } from "@orrery/store";
import {
  daemonOwnerPeople,
  LocalWorkspaceProvider,
  memoryEvidenceExecutor,
  MemoryService,
  Orchestrator,
  PausingHumanInput,
  type MemoryConsolidationSource,
} from "../src/index.js";
import { harness } from "./helpers.js";
import { actor, admissionRuntime } from "./admission-execution-fixture.js";

const TRIAL: EvalTrial = {
  experimentId: "exp_1",
  trialId: "trial_1",
  caseId: "null-check",
  variantId: "baseline",
  repeat: 2,
};
const WORKSPACE = "6f1c2a3b-4d5e-4f60-8a7b-9c0d1e2f3a4b";
const owner: MutationActor = { principalId: "local-owner" };

const dirs: string[] = [];
afterAll(async () => {
  for (const d of dirs) await rm(d, { recursive: true, force: true });
});
beforeEach(() => {
  vi.stubEnv("ORRERY_INCUBATING", "evals");
  vi.stubEnv("ORRERY_EXPERIMENTAL", "project-memory");
});
afterEach(() => vi.unstubAllEnvs());

const PARENT = `
id: parent
name: Parent
version: "1"
start: s
nodes:
  s: { type: start }
  sub: { type: subworkflow, workflow: child }
  done: { type: end }
edges:
  - { from: s, to: sub }
  - { from: sub, to: done }
`;
const CHILD = `
id: child
name: Child
version: "1"
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: "Go on?", options: [yes, no] }
  done: { type: end }
edges:
  - { from: s, to: gate }
  - { from: gate, to: done }
`;

const DELEGATES = `
id: delegates
name: Delegates
version: "1"
start: s
nodes:
  s: { type: start }
  away: { type: agent, agent: { id: away }, prompt: "Do it." }
  done: { type: end }
edges:
  - { from: s, to: away }
  - { from: away, to: done }
`;

function gated(stores: Stores = memoryStores()) {
  return new Orchestrator({
    stores,
    agents: new AgentRegistry(),
    workflows: new WorkflowRegistry().register(parseWorkflow(PARENT)).register(parseWorkflow(CHILD)),
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider("/tmp"),
    humanInput: new PausingHumanInput(),
    logger: silentLogger,
  });
}

describe("marking a trial", () => {
  it("records the mark on the root and its children, and keeps it over a restart and a resume", async () => {
    const stores = memoryStores();
    const first = gated(stores);
    const parked = await first.startAndRun({ workflowId: "parent", evalTrial: TRIAL });
    expect(parked.run).toMatchObject({ status: "paused", evalTrial: TRIAL });

    // Another process over the same store, where the flag may be off by now.
    vi.stubEnv("ORRERY_INCUBATING", "");
    const next = gated(stores);
    const [ask] = await next.pendingInputs();
    await next.answer(ask!.id, "yes");
    const done = await next.resume(parked.run.id);
    expect(done.run).toMatchObject({ status: "completed", evalTrial: TRIAL });

    const runs = await next.listRunSummaries();
    expect(runs).toHaveLength(2);
    expect(runs.filter((run) => run.parentRunId)).toHaveLength(1);
    for (const run of runs) {
      expect(run.evalTrial).toEqual(TRIAL);
      expect(runSummary(await next.getState(run.id)).evalTrial).toEqual(TRIAL);
    }
  });

  it("refuses one with the flag off, malformed, or bound to a Request, a work item or a parent", async () => {
    const orc = gated();
    const plain = await orc.startRun({ workflowId: "parent" });
    const before = await orc.listRuns();
    await expect(orc.startRun({ workflowId: "parent", evalTrial: TRIAL, parentRunId: plain })).rejects.toMatchObject({
      code: "RUN_STATE",
    });
    await expect(orc.startRun({ workflowId: "parent", evalTrial: { ...TRIAL, repeat: 0 } })).rejects.toMatchObject({
      code: "RUN_STATE",
    });
    const at = "2026-03-01T09:00:00.000Z";
    await orc.stores.requests.put({
      id: "req_1",
      title: "A request",
      body: "",
      source: { kind: "manual" },
      status: "pending",
      createdAt: at,
      updatedAt: at,
    } as never);
    await expect(orc.startRun({ workflowId: "parent", evalTrial: TRIAL, requestId: "req_1" })).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
    vi.stubEnv("ORRERY_INCUBATING", "");
    await expect(orc.startRun({ workflowId: "parent", evalTrial: TRIAL })).rejects.toThrow(/ORRERY_INCUBATING=evals/);
    expect(await orc.listRuns()).toEqual(before);
  });

  it("leaves a run without the mark exactly as it was", async () => {
    const orc = gated();
    const { run } = await orc.startAndRun({ workflowId: "parent" });
    const events = await orc.events(run.id);
    expect(events[0]!.payload).not.toHaveProperty("evalTrial");
    expect(reduceRun(events).run).not.toHaveProperty("evalTrial");
    expect(reduceRunSummary(events)).not.toHaveProperty("evalTrial");
  });
});

describe("project memory in a trial", () => {
  const workflow = (prompt: string) => `
id: brief
name: Brief
version: "1"
start: start
nodes:
  start: { type: start }
  build:
    type: agent
    agent: { role: builder }
    prompt: ${JSON.stringify(prompt)}
    produces:
      - { kind: note, path: ".orrery/brief/note.md" }
  done: { type: end }
edges:
  - { from: start, to: build }
  - { from: build, to: done }
`;

  async function setup(prompt: string) {
    const stores = memoryStores();
    const h = await harness(
      { kinds: { note: [{ data: { status: "done" }, body: "noted" }] } },
      { workflows: new WorkflowRegistry().register(parseWorkflow(workflow(prompt), "brief.yaml")), stores },
    );
    dirs.push(h.dir);
    const memory = new MemoryService({
      journal: stores.memory!,
      events: stores.events,
      execution: stores.execution,
      workspace: WORKSPACE,
      people: daemonOwnerPeople("local-owner", ["local-owner"]),
    });
    await memory.add(owner, {
      kind: "convention",
      text: "Run the linter before committing.",
      place: { kind: "project", workspace: WORKSPACE },
      visibility: "shareable",
    });
    const place = memorySessionPlace(WORKSPACE);
    const brief = vi.fn((step: { runId: string }) => memory.briefForRun(step.runId, place));
    const offered = vi.fn(() => ({ search: true, marks: true }));
    h.orchestrator.memoryBrief = brief;
    h.orchestrator.memoryTools = {
      offered,
      search: (call) => memory.searchForRun(call.runId, place, { query: call.query }),
      propose: async () => ({ id: "mem_x" }),
    };
    return { h, memory, brief, offered, stores };
  }

  it("gives its agent no brief and no memory tools, even where the prompt places the brief", async () => {
    const f = await setup("Known: [{{ memory }}]\nBuild the login form.");
    const state = await f.h.orchestrator.startAndRun({ workflowId: "brief", evalTrial: TRIAL });
    expect(state.run.status, JSON.stringify(state.run.error)).toBe("completed");
    const prompt = (await f.h.prompts()).find((p) => p.text.includes("Build the login form."))!.text;
    // The template renders, with nothing in the place it left for memory.
    expect(prompt).toContain("Known: []");
    expect(prompt).not.toContain("linter");
    expect(f.brief).not.toHaveBeenCalled();
    expect(f.offered).not.toHaveBeenCalled();
    const log = JSON.stringify(await f.stores.events.read(state.run.id));
    expect(log).not.toContain('"memory"');
    expect(await f.memory.list(owner)).toHaveLength(1);
  });

  it("still gives an ordinary run of the same workflow its brief", async () => {
    const f = await setup("Build the login form.");
    await f.h.orchestrator.startAndRun({ workflowId: "brief" });
    const prompt = (await f.h.prompts()).find((p) => p.text.includes("Build the login form."))!.text;
    expect(prompt).toContain("Run the linter before committing.");
    expect(f.offered).toHaveBeenCalled();
  });

  it("refuses the memory consolidation nodes before they read anything", async () => {
    const settings = vi.fn();
    const outcome = await memoryEvidenceExecutor({ settings } as unknown as MemoryConsolidationSource).execute({
      run: { state: { run: { evalTrial: TRIAL } } },
    } as never);
    expect(outcome).toMatchObject({ kind: "failed", error: { code: "NOT_SUPPORTED" } });
    expect(settings).not.toHaveBeenCalled();
  });
});

describe("the launch paths a trial takes", () => {
  it("does not hand a step to another daemon, which could not tell it is a trial", async () => {
    const opened = vi.fn(async () => {
      throw new OrreryError("AGENT_TRANSPORT", "reached the other daemon");
    });
    const agents = new AgentRegistry();
    agents.addHost(new LocalHost({ id: "local", type: "local" }));
    agents.addAgent(
      AgentSpecSchema.parse({ id: "away", type: "orrery-daemon", profile: "box-a", command: "", workflow: "task" }),
    );
    const orc = new Orchestrator({
      stores: memoryStores(),
      agents,
      workflows: new WorkflowRegistry().register(parseWorkflow(DELEGATES)),
      templates: new TemplateRegistry(),
      workspaceProvider: new LocalWorkspaceProvider("/tmp"),
      humanInput: new PausingHumanInput(),
      logger: silentLogger,
      sessionFactory: opened,
    });
    const trial = await orc.startAndRun({ workflowId: "delegates", evalTrial: TRIAL });
    expect(trial.run).toMatchObject({ status: "failed" });
    expect(JSON.stringify(await orc.events(trial.run.id))).toContain("which an eval trial cannot do");
    expect(opened).not.toHaveBeenCalled();

    // The same step of an ordinary run is sent.
    await orc.startAndRun({ workflowId: "delegates" });
    expect(opened).toHaveBeenCalled();
  });

  it("passes through a captured launch with a reserved run id", async () => {
    const { generations, orc } = await admissionRuntime();
    const launch = await generations.captureLaunch({ purpose: "workflow", workflowId: "admission-fence" });
    const runId = `run_${randomUUID()}`;
    const started = await launch.startRun({
      actor,
      admissionRunId: runId,
      directAdmissionId: `admission_${randomUUID()}`,
      evalTrial: TRIAL,
    });
    expect(started).toBe(runId);
    expect((await orc.getSummary(runId)).evalTrial).toEqual(TRIAL);
  });

  it("keeps the mark on a checkpoint attempt of a failed trial", async () => {
    const spec = {
      data: { status: "ready", risk: "low" },
      body: "# Spec\n\nEnough words to satisfy the minimum body length requirement of the design step.",
    };
    const h = await harness({ kinds: { spec: [spec], implementation: [{ skip: true }] } });
    dirs.push(h.dir);
    const workItem = {
      id: "wi_1",
      requestId: "req_1",
      slug: "auth-api",
      title: "Auth API",
      description: "Add login endpoint",
      kind: "task",
      acceptanceCriteria: ["POST /login returns a token"],
      dependsOn: [],
      status: "pending",
      createdAt: "t",
      updatedAt: "t",
    };
    const o = h.orchestrator;
    const failed = await o.startAndRun({ workflowId: "ai-sdlc", vars: { workItem }, evalTrial: TRIAL });
    expect(failed.run.status).toBe("failed");
    const build = Object.values(failed.steps).find((s) => s.nodeId === "build")!;
    await o.reviewEffect(failed.run.id, build.id, "run-again");
    const attempt = await o.startCheckpointAttempt({ runId: failed.run.id });
    expect((await o.getSummary(attempt)).evalTrial).toEqual(TRIAL);
  });
});
