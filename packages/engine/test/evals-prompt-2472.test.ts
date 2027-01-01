// A prompt template tested by itself (#2472), over real runs of the scripted agent.
import { mkdir, mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry } from "@orrery/agents";
import {
  OrreryError,
  parseEvalSuite,
  parseOrreryConfig,
  parsePromptTemplate,
  parseWorkflow,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  type EvalSuite,
  type WorkflowDefinition,
} from "@orrery/core";
import {
  ConfigurationGenerations,
  createExperiment,
  LocalWorkspaceProvider,
  Orchestrator,
  prepareExperiment,
  regradeEvalTrial,
  runEvalExperiment,
  type EvalEngine,
} from "@orrery/engine";
import { fileStores, JsonlExperimentJournal } from "@orrery/store";
import { scriptedAgentSpec } from "@orrery/testing";
import { FileRetryClaimStore } from "../../store/src/admission-retry-store.js";
import { RegisteredRetryClaims } from "../src/admission-retry.js";
import { DirectAdmissionService } from "../src/direct-admission.js";

const dirs: string[] = [];
beforeEach(() => void vi.stubEnv("ORRERY_INCUBATING", "evals"));
afterEach(async () => {
  vi.unstubAllEnvs();
  await Promise.all(dirs.splice(0).map((dir) => rm(dir, { recursive: true, force: true })));
});

const actor = { principalId: "owner" };
const never = new AbortController().signal;
const template = (id: string, body: string) =>
  parsePromptTemplate(`---\nid: ${id}\nproduces: review\n---\n${body}\n{{> about }}`);
const TEMPLATES = [
  template("review", "Review this change: {{ vars.diff }}"),
  parsePromptTemplate(
    "---\nid: against\nproduces: review\n---\n{{#if artifacts.spec}}{{ artifacts.spec.data.risk }}|{{ artifacts.spec.content }}|" +
      "{{ inputs.testReport.content }}|{{else}}no spec|{{/if}}END",
  ),
  template("strict/review", "Review this change as strictly as you can: {{ vars.diff }}"),
  parsePromptTemplate("---\nid: about\n---\nWork in {{ workspace.cwd }}. {{ memory }}"),
];
/** A person's own workflow around the same template. */
const byHand = parseWorkflow(`
id: by-hand
name: By hand
start: start
nodes:
  start: { type: start }
  check:
    type: agent
    agent: { role: reviewer }
    template: review
    produces: [{ kind: review, path: .orrery/evals/review.md }]
  done: { type: end }
edges:
  - { from: start, to: check }
  - { from: check, to: done }
`);

async function world(dir?: string, extra: WorkflowDefinition[] = [], makes = [{ body: "a finding" }] as object[]) {
  if (!dir) {
    dir = await mkdtemp(join(tmpdir(), "orrery-evals-prompt-"));
    dirs.push(dir);
    await mkdir(join(dir, "work"));
  }
  const log = join(dir, "prompts.log");
  const cfg = parseOrreryConfig({
    hosts: [{ id: "local", type: "local" }],
    remotes: [{ id: "other", destination: "other.invalid" }],
    agents: [
      {
        ...scriptedAgentSpec({
          playbookJson: { kinds: { review: makes } },
          stateFile: join(dir, "agent.json"),
          promptLog: log,
        }),
        id: "first",
      },
      { id: "elsewhere", type: "orrery-daemon", profile: "other", workflow: "by-hand" },
    ],
    roles: { reviewer: "first" },
  });
  const stores = fileStores(join(dir, "store"));
  const workflows = [byHand, ...extra];
  const orchestrator = new Orchestrator({
    stores,
    agents: AgentRegistry.fromConfig(cfg),
    workflows: workflows.reduce((all, one) => all.register(one), new WorkflowRegistry()),
    templates: new TemplateRegistry(),
    logger: silentLogger,
    workspaceProvider: new LocalWorkspaceProvider(join(dir, "work")),
  });
  const generations = new ConfigurationGenerations({
    store: stores.execution,
    workflows: stores.workflows,
    loadAssets: async () => ({ workflows, templates: TEMPLATES }),
    nodeTypes: () => orchestrator.executors.types(),
    admission: {
      validateStartRun: (opts, material) => orchestrator.validateStartRun(opts, material),
      startRun: (opts, material) => orchestrator.startRun(opts, material),
    },
  });
  await generations.initialize(cfg, "test");
  orchestrator.generations = generations;
  const engine: EvalEngine = { orchestrator, generations, journal: new JsonlExperimentJournal(join(dir, "store")) };
  const prompts = async (): Promise<string[]> =>
    (await readFile(log, "utf8"))
      .trim()
      .split("\n")
      .map((line) => (JSON.parse(line) as { text: string }).text);
  return { dir, engine, prompts };
}

const suite = (more = ""): EvalSuite =>
  parseEvalSuite(`
id: s
target: { template: review, agent: { role: reviewer } }
cases: [{ id: a, vars: { diff: "+ one" } }]
workspace: shared
repeats: 1
graders: [{ id: found, type: text, artifact: review, contains: finding }]
${more}`);
const PACKS = "variants: [{ id: plain }, { id: strict, overrides: { templatePack: strict } }]";

describe("an experiment on a prompt template", () => {
  it("runs and grades both of two packs, and leaves the configuration and its workflows as they were", async () => {
    const { engine, prompts } = await world();
    const { generations, orchestrator } = engine;
    const before = structuredClone((generations as ConfigurationGenerations).current.snapshot);
    const { experimentId } = await createExperiment(engine, await prepareExperiment(engine, suite(PACKS), actor));
    const state = await runEvalExperiment(engine, experimentId, { cancel: never });

    expect(state.ended?.outcome).toBe("completed");
    expect(state.trials.map((t) => [t.plan.variantId, t.outcome, t.grades.map((g) => g.verdict)]).sort()).toEqual([
      ["plain", "success", ["pass"]],
      ["strict", "success", ["pass"]],
    ]);
    const sent = await prompts();
    expect(sent.filter((p) => p.startsWith("Review this change: + one"))).toHaveLength(1);
    expect(sent.filter((p) => p.startsWith("Review this change as strictly as you can: + one"))).toHaveLength(1);

    const { current } = generations as ConfigurationGenerations;
    expect(current.snapshot).toEqual(before);
    expect(current.workflows.has(state.pins.workflows["plain"]!.id)).toBe(false);
    expect(orchestrator.workflows.has(state.pins.workflows["plain"]!.id)).toBe(false);
  });

  it("sends what a workflow step using the template sends", async () => {
    const { engine, prompts, dir } = await world();
    const { experimentId } = await createExperiment(engine, await prepareExperiment(engine, suite(), actor));
    const trial = (await runEvalExperiment(engine, experimentId, { cancel: never })).trials[0]!;
    const { orchestrator } = engine;
    const launch = await engine.generations.captureLaunch({ purpose: "workflow", workflowId: "by-hand" });
    const hand = await launch.startRun({ actor, vars: { diff: "+ one" } });
    await orchestrator.run(hand);
    // The only difference is each run's own output slot.
    const without = async (runId: string, text: string) => {
      const { steps } = await orchestrator.getState(runId);
      return Object.keys(steps).reduce((t, id) => t.replaceAll(id, "STEP"), text.replaceAll(runId, "RUN"));
    };
    const [first, second] = await prompts();
    expect(first).toContain(`Work in ${join(dir, "work")}.`);
    expect(await without(trial.runId!, first!)).toBe(await without(hand, second!));
  });

  it("gives a template a case's artifacts, and a case without them none", async () => {
    const { engine, prompts } = await world();
    const s = suite();
    s.target = { template: "against", agent: { role: "reviewer" } };
    s.cases[0]!.artifacts = { spec: "---\nrisk: low\n---\nDo it", testReport: "all pass" };
    s.cases.push({ ...s.cases[0]!, id: "b", artifacts: undefined });
    const { experimentId } = await createExperiment(engine, await prepareExperiment(engine, s, actor));
    const state = await runEvalExperiment(engine, experimentId, { cancel: never });
    expect(state.trials.map((t) => t.grades[0]?.verdict)).toEqual(["pass", "pass"]);
    const sent = (await prompts()).map((p) => p.split("END")[0]);
    expect(sent).toEqual(["low|---\nrisk: low\n---\nDo it|all pass|", "no spec|"]);
  });

  it.each([
    ["the prompt's own result", { body: "a finding" }, "pass"],
    ["nothing when the prompt made none", { skip: true }, "fail"],
  ])("grades %s, never a given artifact of that name", async (_, makes, verdict) => {
    const { engine } = await world(undefined, [], [makes]);
    const s = suite();
    s.cases[0]!.artifacts = { review: "body" in makes ? "an old one" : "an old finding" };
    const { experimentId } = await createExperiment(engine, await prepareExperiment(engine, s, actor));
    const [trial] = (await runEvalExperiment(engine, experimentId, { cancel: never })).trials;
    expect(trial).toMatchObject({ status: "finished", grades: [{ verdict }] });
  });

  it.each([
    ["is missing", async () => undefined],
    ["cannot be read", async () => Promise.reject(new Error("unreadable"))],
    [
      "does not say what it makes",
      async (made: WorkflowDefinition) => ({ ...made, nodes: { given: made.nodes["given"]! } }),
    ],
  ])("decides nothing from what a case gave when the trial's workflow %s", async (_, get) => {
    for (const makes of [{ skip: true }, { body: "a finding" }]) {
      const { engine } = await world(undefined, [], [makes]);
      const s = suite();
      s.cases[0]!.artifacts = { review: "an old finding" };
      s.graders.push({
        id: "judged",
        type: "judge",
        required: true,
        agent: { role: "reviewer" },
        rubric: "r",
        artifacts: ["review"],
      });
      const asked: unknown[] = [];
      engine.judge = () => async (agent, question) => {
        asked.push(question);
        return {
          text: JSON.stringify({ verdict: "pass", reason: "r" }),
          agentId: "first",
          usage: { costs: [], costComplete: true },
        };
      };
      const prepared = await prepareExperiment(engine, s, actor);
      const { experimentId } = await createExperiment(engine, prepared);
      await runEvalExperiment(engine, experimentId, { cancel: never });
      asked.length = 0;
      vi.spyOn(engine.orchestrator.stores.workflows, "get").mockImplementation(() => get(prepared.promptWorkflow!));
      const [trial] = (await regradeEvalTrial(engine, experimentId, "a.baseline.1", { cancel: never })).trials;
      expect(trial!.outcome).toBe("skip" in makes ? "failure" : "success");
      expect(trial!.grades.map((g) => [g.graderId, g.verdict])).toEqual([
        ["found", "ungraded"],
        ["judged", "ungraded"],
      ]);
      expect(trial!.grades[0]!.reason).toContain("could not be read");
      expect(asked).toEqual([]);
    }
  });

  it("keeps the step that records them out of a person's workflows", async () => {
    const theirs = parseWorkflow(`
id: theirs
name: Theirs
start: start
nodes:
  start: { type: start }
  given: { type: "custom:eval-given" }
  done: { type: end }
edges:
  - { from: start, to: given }
  - { from: given, to: done }
`);
    const { engine } = await world();
    const { orchestrator, generations } = engine;
    expect(orchestrator.executors.validateNode(theirs.nodes["given"]!)?.errors).toHaveLength(1);
    expect((generations as ConfigurationGenerations).customNodeTypes()).not.toContain("custom:eval-given");
    orchestrator.workflows.register(theirs);
    await orchestrator.stores.workflows.put(theirs);
    const runId = await orchestrator.startRun({ workflowId: "theirs", workflowVersion: "1" });
    expect((await orchestrator.run(runId)).run.status).toBe("failed");
  });

  it("reports a value a case leaves out, and records nothing", async () => {
    const { engine } = await world();
    const s = suite(PACKS);
    s.cases[0]!.vars = {};
    await expect(prepareExperiment(engine, s, actor)).rejects.toMatchObject({
      code: "EVAL_INVALID",
      details: { issues: [{ path: "cases.0.vars.diff" }, { path: "cases.0.vars.diff" }] },
    });
    expect(await engine.journal.list()).toEqual([]);
    expect(await engine.orchestrator.listRuns()).toEqual([]);
  });

  it("refuses a variant whose agent is another daemon", async () => {
    const { engine } = await world();
    const s = suite("variants: [{ id: a }, { id: b, overrides: { roles: { reviewer: elsewhere } } }]");
    await expect(prepareExperiment(engine, s, actor)).rejects.toMatchObject({
      details: {
        issues: [{ path: "variants.1", message: expect.stringContaining("another Orrery daemon") as string }],
      },
    });
  });

  it("writes nothing while it is only prepared, and goes on in another process once created", async () => {
    const w = await world();
    const prepared = await prepareExperiment(w.engine, suite(), actor);
    const { id, version } = prepared.pins.workflows["baseline"]!;
    expect(await w.engine.orchestrator.stores.workflows.versions(id)).toEqual([]);
    const { experimentId } = await createExperiment(w.engine, prepared);
    const later = await world(w.dir);
    const state = await runEvalExperiment(later.engine, experimentId, { cancel: never });
    expect(state.trials[0]).toMatchObject({ status: "finished", outcome: "success" });
    expect(await later.engine.orchestrator.stores.workflows.get(id, version)).toEqual(prepared.promptWorkflow);
  });
});

describe("the workflow made for a prompt", () => {
  const refused = { code: "NOT_SUPPORTED", message: expect.stringContaining("starts no other way") as string };
  /** A person's own workflow, registered under the id Orrery gave to the one it made. */
  const lookalike = (made: WorkflowDefinition): WorkflowDefinition => ({ ...byHand, id: made.id, version: "mine" });
  async function recorded(alike = false) {
    const w = await world();
    const prepared = await prepareExperiment(w.engine, suite(), actor);
    const { experimentId } = await createExperiment(w.engine, prepared);
    const definition = prepared.promptWorkflow!;
    const selection = { workflowId: definition.id, workflowVersion: definition.version };
    return { ...(alike ? await world(w.dir, [lookalike(definition)]) : w), definition, selection, experimentId };
  }
  const EITHER = [
    ["", false],
    [" while a person's workflow has its id", true],
  ] as const;

  it.each(EITHER)("does not start by its id and version%s", async (_, alike) => {
    const { engine, selection } = await recorded(alike);
    const vars = { diff: "x", itemWorkflow: "by-hand" };
    await expect(engine.orchestrator.startRun({ ...selection, vars })).rejects.toMatchObject(refused);
    for (const purpose of ["workflow", "request"] as const) {
      const launch = await engine.generations.captureLaunch({ purpose, ...selection });
      await expect(launch.validateStartRun({ actor, vars })).rejects.toMatchObject(refused);
      await expect(launch.startRun({ actor, vars })).rejects.toMatchObject(refused);
    }
    expect(await engine.orchestrator.listRuns()).toEqual([]);
  });

  it.each(EITHER)("does not start as a delegated run%s", async (_, alike) => {
    const { engine, selection, dir } = await recorded(alike);
    const { orchestrator, generations } = engine;
    const faults = {
      conflict: () => new OrreryError("RETRY_CONFLICT", "Conflict"),
      limit: () => new OrreryError("RETRY_LIMIT", "Limit"),
    };
    const store = new FileRetryClaimStore({
      storeDir: join(dir, "store"),
      execution: orchestrator.stores.execution,
      faults,
      lockTimeoutMs: 2_000,
    });
    const service = new DirectAdmissionService({
      orchestrator,
      retries: new RegisteredRetryClaims(store, faults),
      captureLaunch: (chosen) => generations.captureLaunch(chosen),
      restoreLaunch: (chosen) => generations.restoreDirectLaunch(chosen),
    });
    await expect(
      service.admitRun(
        {
          ...selection,
          vars: { diff: "x" },
          origin: {
            workspaceId: "00000000-0000-4000-8000-000000000001",
            runId: "run_00000000-0000-4000-8000-000000000002",
          },
        },
        { idempotencyKey: "one" },
        { actor, workspaceId: "w", authorize: async () => {}, onRunAdmitted: async () => {} },
      ),
    ).rejects.toMatchObject(refused);
    expect(await orchestrator.listRuns()).toEqual([]);
  });

  it("does not start as a step of another workflow, a trial of one included", async () => {
    const { engine, definition, dir } = await recorded();
    const calls = parseWorkflow(`
id: calls
name: Calls
start: start
nodes:
  start: { type: start }
  child: { type: subworkflow, workflow: ${definition.id} }
  done: { type: end }
edges:
  - { from: start, to: child }
  - { from: child, to: done }
`);
    // No configuration can name it: nothing registers it.
    await expect(world(dir, [calls])).rejects.toMatchObject({ code: "CONFIG_INVALID" });
    // One recorded some other way still meets the refusal when its step starts the child.
    const { orchestrator } = engine;
    await orchestrator.stores.workflows.put(calls);
    for (const evalTrial of [
      undefined,
      { experimentId: "exp_1", trialId: "a.b.1", caseId: "a", variantId: "b", repeat: 1 },
    ]) {
      const runId = await orchestrator.startRun({
        workflowId: "calls",
        workflowVersion: "1",
        vars: { diff: "x" },
        ...(evalTrial ? { evalTrial } : {}),
      });
      const state = await orchestrator.run(runId);
      expect(state.run.status).toBe("failed");
      expect(Object.values(state.steps).flatMap((s) => s.childRunIds)).toEqual([]);
      // And by version, which finds the recorded copy.
      await expect(
        orchestrator.startRun({
          workflowId: definition.id,
          workflowVersion: definition.version,
          parentRunId: runId,
          vars: { diff: "x" },
        }),
      ).rejects.toMatchObject(refused);
    }
  });

  it("does not start as a child while a person's workflow has its id", async () => {
    const { engine, selection } = await recorded(true);
    const { orchestrator, generations } = engine;
    const launch = await generations.captureLaunch({ purpose: "workflow", workflowId: "by-hand" });
    const parentRunId = await launch.startRun({ actor, vars: { diff: "x" } });
    const child = { ...selection, parentRunId, vars: { diff: "x" } };
    await expect(orchestrator.startRun(child)).rejects.toMatchObject(refused);
  });

  it("still starts and goes on as its own trial while a person's workflow has its id", async () => {
    const { engine, experimentId, definition } = await recorded(true);
    const state = await runEvalExperiment(engine, experimentId, { cancel: never });
    expect(state.trials[0]).toMatchObject({ status: "finished", outcome: "success" });
    const { run } = await engine.orchestrator.getState(state.trials[0]!.runId!);
    expect(run).toMatchObject({ workflowId: definition.id, workflowVersion: definition.version });
  });

  it("resumes a trial that was stopped once its run existed, in another process", async () => {
    const { engine, experimentId, definition, dir } = await recorded(true);
    const stop = new AbortController();
    const made: string[] = [];
    engine.onTrialRun = async (runId) => {
      made.push(runId);
      stop.abort();
    };
    const left = await runEvalExperiment(engine, experimentId, { cancel: never, stop: stop.signal });
    expect(left.ended).toBeUndefined();
    const later = await world(dir, [lookalike(definition)]);
    const state = await runEvalExperiment(later.engine, experimentId, { cancel: never });
    expect(made).toHaveLength(1);
    expect(state.trials[0]).toMatchObject({ runId: made[0], attempt: 1, status: "finished", outcome: "success" });
  });

  it.each(EITHER)("cannot be the workflow another suite tests%s", async (_, alike) => {
    const { engine, definition } = await recorded(alike);
    const other = suite();
    other.target = { workflow: definition.id, version: definition.version };
    await expect(prepareExperiment(engine, other, actor)).rejects.toMatchObject({ code: "EVAL_INVALID" });
  });

  it("does not stand in the way of a person's workflow with such an id, which starts as itself", async () => {
    const { engine, definition } = await recorded(true);
    const mine = lookalike(definition);
    for (const workflowVersion of [undefined, mine.version]) {
      const launch = await engine.generations.captureLaunch({
        purpose: "workflow",
        workflowId: mine.id,
        ...(workflowVersion ? { workflowVersion } : {}),
      });
      const runId = await launch.startRun({ actor, vars: { diff: "x" } });
      const { run } = await engine.orchestrator.run(runId);
      expect(run).toMatchObject({ outcome: "success", workflowId: mine.id, workflowVersion: "mine" });
    }
  });
});
