// Experiments over real runs (#2471): the scripted agent, a real repository, a file store and restarts.
import { execFileSync } from "node:child_process";
import { existsSync } from "node:fs";
import { cp, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import {
  OrreryError,
  parseEvalSuite,
  parseOrreryConfig,
  parseWorkflow,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  type EvalJudgeAsk,
  type EvalSuite,
  type ExperimentState,
} from "@orrery/core";
import {
  ConfigurationGenerations,
  createExperiment as record,
  GitWorktreeProvider,
  LocalWorkspaceProvider,
  Orchestrator,
  prepareExperiment,
  cancelEvalExperiment,
  regradeEvalTrial,
  runEvalExperiment,
  type EvalEngine,
  type HumanInputPort,
} from "@orrery/engine";
import { fileStores, JsonlExperimentJournal } from "@orrery/store";
import { scriptedAgentSpec, type PlaybookInput } from "@orrery/testing";

const dirs: string[] = [];
beforeEach(() => void vi.stubEnv("ORRERY_INCUBATING", "evals"));
afterEach(async () => {
  vi.unstubAllEnvs();
  // A run cancelled by the test itself may still be writing its last events.
  await Promise.all(
    dirs.splice(0).map((dir) => rm(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 })),
  );
});
const git = (cwd: string, ...args: string[]) =>
  execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@example.invalid", ...args], {
    cwd,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  }).trim();

const actor = { principalId: "owner" };
const never = new AbortController().signal;

const gated = (version = "1") =>
  parseWorkflow(`
id: gated
name: Gated
version: '${version}'
start: start
nodes:
  start: { type: start }
  ok: { type: gate, question: Go on?, options: [go, halt] }
  done: { type: end }
  no: { type: end, outcome: failure }
edges:
  - { from: start, to: ok }
  - { from: ok, to: done, when: "choice == 'go'" }
  - { from: ok, to: no, when: "choice == 'halt'" }
`);
/** Its gate is asked by a child run. */
const nested = parseWorkflow(`
id: nested
name: Nested
version: '1'
start: start
nodes:
  start: { type: start }
  child: { type: subworkflow, workflow: gated }
  done: { type: end }
edges:
  - { from: start, to: child }
  - { from: child, to: done }
`);
const writes = parseWorkflow(`
id: writes
name: Writes
version: '1'
start: start
nodes:
  start: { type: start }
  build:
    type: agent
    agent: { role: builder }
    prompt: Write the note.
    completion: { maxAttempts: 1 }
    produces: [{ kind: note, path: ".orrery/note.md" }]
  done: { type: end }
edges:
  - { from: start, to: build }
  - { from: build, to: done }
`);

interface World {
  engine: EvalEngine;
  repo: string;
  /** The same store and repository, as another process would open them. */
  restart(changed?: { playbook?: PlaybookInput; store?: string; judge?: EvalJudgeAsk }): Promise<World>;
  asked: string[];
}

async function world(
  options: { isolated?: boolean; playbook?: PlaybookInput; judge?: EvalJudgeAsk; dir?: string; store?: string } = {},
): Promise<World> {
  const { isolated = true, store = "store" } = options;
  let { dir } = options;
  if (!dir) {
    dir = await mkdtemp(join(tmpdir(), "orrery-evals-"));
    dirs.push(dir);
    await mkdir(join(dir, "repo"));
    git(join(dir, "repo"), "init", "-q", "-b", "main");
    await writeFile(join(dir, "repo", "seed.txt"), "one");
    git(join(dir, "repo"), "add", ".");
    git(join(dir, "repo"), "commit", "-qm", "one");
  }
  const repo = join(dir, "repo");
  const spec = (id: string, playbook: PlaybookInput) => ({
    ...scriptedAgentSpec({
      playbookJson: playbook,
      stateFile: join(dir, `${id}.json`),
      promptLog: join(dir, `${id}.log`),
    }),
    id,
    permissions: { default: "ask" as const },
  });
  const cfg = parseOrreryConfig({
    hosts: [{ id: "local", type: "local" }],
    remotes: [{ id: "other", destination: "other.invalid" }],
    agents: [
      spec("first", options.playbook ?? { kinds: { note: [{ body: "good note" }] } }),
      spec("second", { kinds: { note: [{ body: "poor note" }] } }),
      { id: "elsewhere", type: "orrery-daemon", profile: "other", workflow: "writes" },
      { id: "missing", command: join(dir, "no-such-agent"), hostId: "local" },
    ],
    roles: { builder: "first" },
  });
  const asked: string[] = [];
  const person: HumanInputPort = {
    ask: async (query) => {
      asked.push(query.kind);
      return query.options[0]?.id;
    },
  };
  const stores = fileStores(join(dir, store));
  const orchestrator = new Orchestrator({
    stores,
    agents: AgentRegistry.fromConfig(cfg),
    workflows: new WorkflowRegistry().register(gated()).register(nested).register(writes),
    templates: new TemplateRegistry(),
    humanInput: person,
    logger: silentLogger,
    workspaceProvider: isolated
      ? new GitWorktreeProvider({
          host: new LocalHost({ id: "local", type: "local" }),
          repo,
          worktreeRoot: join(dir, "trees"),
          isolateRoots: true,
          allowedRefs: ["refs/heads/*"],
        })
      : new LocalWorkspaceProvider(repo),
  });
  const generations = new ConfigurationGenerations({
    store: stores.execution,
    workflows: stores.workflows,
    loadAssets: async () => ({ workflows: [gated(), nested, writes], templates: [] }),
    admission: {
      validateStartRun: (opts, material) => orchestrator.validateStartRun(opts, material),
      startRun: (opts, material) => orchestrator.startRun(opts, material),
    },
  });
  await generations.initialize(cfg, "test");
  orchestrator.generations = generations;
  const journal = new JsonlExperimentJournal(join(dir, store));
  const { judge } = options;
  return {
    engine: { orchestrator, generations, journal, ...(judge ? { judge: () => judge } : {}) },
    repo,
    asked,
    restart: (changed) => world({ ...options, dir, ...changed }),
  };
}

const createExperiment = async (engine: EvalEngine, s: EvalSuite) =>
  record(engine, await prepareExperiment(engine, s, actor));
const suite = (text: string): EvalSuite => parseEvalSuite(`id: s\n${text}`);
const GATED = `
target: { workflow: gated }
cases: [{ id: a }]
repeats: 1
`;
const WRITES = `
target: { workflow: writes }
cases: [{ id: a }]
`;
const run = async (w: World, s: EvalSuite, cancel: AbortSignal = never) => {
  const { experimentId } = await createExperiment(w.engine, s);
  return runEvalExperiment(w.engine, experimentId, { cancel });
};

describe.skipIf(process.platform !== "linux")("an experiment over real runs", () => {
  it("runs two variants, three cases and two repeats to a complete set of grades", async () => {
    const w = await world();
    const state = await run(
      w,
      suite(`
target: { workflow: writes }
cases: [{ id: a }, { id: b }, { id: c }]
variants: [{ id: old }, { id: new, overrides: { roles: { builder: second } } }]
repeats: 2
graders:
  - { id: ended, type: outcome }
  - { id: good, type: text, artifact: note, contains: good }
limits: { concurrency: 3 }
`),
    );
    expect(state.ended?.outcome).toBe("completed");
    expect(state.trials).toHaveLength(12);
    for (const trial of state.trials) {
      expect(trial).toMatchObject({ status: "finished", outcome: "success", usage: { turns: 1, costComplete: false } });
      expect(trial.grades.map((g) => g.verdict)).toEqual(["pass", trial.plan.variantId === "old" ? "pass" : "fail"]);
    }
    const runs = await Promise.all(state.trials.map((t) => w.engine.orchestrator.getState(t.runId!)));
    expect(new Set(runs.map((r) => r.run.workspace.cwd)).size).toBe(12);
    expect(runs[0]!.run.evalTrial).toMatchObject({ experimentId: state.experimentId, trialId: "a.old.1" });
  });

  it("keeps every trial on the commit and configuration it began with", async () => {
    const w = await world();
    const { experimentId, pins } = await createExperiment(
      w.engine,
      suite(`${WRITES}repeats: 1\ngraders: [{ id: ended, type: outcome }]`),
    );
    await writeFile(join(w.repo, "seed.txt"), "two");
    git(w.repo, "commit", "-qam", "two");
    // The same store under a configuration whose builder is now somebody else.
    const later = await w.restart({ playbook: { kinds: { note: [{ body: "changed" }] } } });
    const state = await runEvalExperiment(later.engine, experimentId, { cancel: never });
    const { run: made } = await later.engine.orchestrator.getState(state.trials[0]!.runId!);
    expect(made.workspace.rootProvisioning?.baseCommit).toBe(pins.commits?.base);
    expect(git(w.repo, "rev-parse", "HEAD")).not.toBe(pins.commits?.base);
    expect(made.provenance?.configGeneration).toBe(pins.configGeneration);
  });

  it("records an experiment once under an id its caller chose", async () => {
    const w = await world();
    const prepared = await prepareExperiment(w.engine, suite(`${GATED}graders: [{ id: e, type: outcome }]`), actor);
    const id = (await record(w.engine, prepared)).experimentId;
    await record(w.engine, prepared, id);
    expect(await w.engine.journal.read(id)).toHaveLength(1);
    const other = { ...prepared, suite: suite(`${GATED}graders: [{ id: f, type: outcome }]`) };
    await expect(record(w.engine, other, id)).rejects.toMatchObject({ code: "EXPERIMENT_INVALID" });
    expect(await w.engine.journal.list()).toEqual([id]);
  });

  it("refuses before recording anything when trials cannot each have a checkout", async () => {
    const w = await world({ isolated: false });
    await expect(
      createExperiment(w.engine, suite(GATED + "graders: [{ id: e, type: outcome }]")),
    ).rejects.toMatchObject({
      code: "EVAL_INVALID",
      details: { issues: [{ path: "workspace" }] },
    });
    expect(await w.engine.journal.list()).toEqual([]);
  });
});

describe("what a trial may ask", () => {
  const shared = `${GATED}workspace: shared\ngraders: [{ id: ended, type: outcome }]\n`;

  it("answers a gate as the suite says, and asks nobody", async () => {
    const w = await world({ isolated: false });
    const go = await run(w, suite(`${shared}answers: { ok: go }`));
    expect(go.trials[0]).toMatchObject({ status: "finished", outcome: "success", grades: [{ verdict: "pass" }] });
    const halt = await run(w, suite(`${shared}answers: { ok: halt }`));
    expect(halt.trials[0]).toMatchObject({ status: "finished", outcome: "failure", grades: [{ verdict: "fail" }] });
    expect(w.asked).toEqual([]);
  });

  it("stops at a gate the suite does not answer, and leaves no run going", async () => {
    const w = await world({ isolated: false });
    const state = await run(w, suite(shared));
    expect(state.trials[0]).toMatchObject({ status: "needs-person", attempt: 1, round: 0 });
    expect(state.trials[0]!.reason).toContain('"ok"');
    expect((await w.engine.orchestrator.getState(state.trials[0]!.runId!)).run.status).toBe("cancelled");
    expect(w.asked).toEqual([]);
  });

  it("holds to the same in a child run", async () => {
    const w = await world({ isolated: false });
    const child = shared.replace("workflow: gated", "workflow: nested");
    const go = await run(w, suite(`${child}answers: { ok: go }`));
    expect(go.trials[0]).toMatchObject({ status: "finished", outcome: "success" });
    const left = await run(w, suite(child));
    expect(left.trials[0]).toMatchObject({ status: "needs-person" });
    expect(w.asked).toEqual([]);
  });

  it("stops when an agent asks for permission, whatever the suite answers", async () => {
    const w = await world({
      isolated: false,
      playbook: { kinds: { note: [{ body: "good note", askPermission: true }] } },
    });
    const state = await run(
      w,
      suite(`${WRITES}repeats: 1\nworkspace: shared\ngraders: [{ id: ended, type: outcome }]`),
    );
    expect(state.trials[0]).toMatchObject({
      status: "needs-person",
      reason: "an agent asked for permission to use a tool",
    });
    expect(w.asked).toEqual([]);
  });
});

describe("a trial whose agent cannot be used", () => {
  it("is tried once more and counts for nobody", async () => {
    const w = await world({ isolated: false });
    const state = await run(
      w,
      suite(`${WRITES}repeats: 1
workspace: shared
variants: [{ id: old, overrides: { roles: { builder: missing } } }]
graders: [{ id: ended, type: outcome }]`),
    );
    expect(state.trials[0]).toMatchObject({ status: "not-run", attempt: 2, round: 0 });
    expect(state.ended?.outcome).toBe("completed");
  });
});

describe("stopping and starting again", () => {
  const slow: PlaybookInput = { kinds: { note: [{ body: "good note", delayMs: 60_000 }] } };
  const one = suite(`${WRITES}repeats: 1\nworkspace: shared\ngraders: [{ id: ended, type: outcome }]`);
  const working = async (w: World, experimentId: string) => {
    for (;;) {
      const runId = (await w.engine.journal.state(experimentId))!.trials[0]!.runId;
      if (runId && (await w.engine.orchestrator.stores.events.readTypes(runId, ["agent.turn.started"])).length)
        return runId;
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
  };

  it("cancelling ends the run that was going", async () => {
    const w = await world({ isolated: false, playbook: slow });
    const { experimentId } = await createExperiment(w.engine, one);
    const cancel = new AbortController();
    const going = runEvalExperiment(w.engine, experimentId, { cancel: cancel.signal });
    const runId = await working(w, experimentId);
    await cancelEvalExperiment(w.engine, experimentId, actor);
    cancel.abort();
    const state = await going;
    expect(state.trials[0]!.status).toBe("cancelled");
    expect(state.ended?.outcome).toBe("cancelled");
    expect((await w.engine.journal.read(experimentId)).at(-1)).toMatchObject({ type: "experiment.ended", actor });
    expect((await w.engine.orchestrator.getState(runId)).run.status).toBe("cancelled");
  });

  it("records a trial cut off in the middle of a step as unknown, and ends its run", async () => {
    const w = await world({ isolated: false, playbook: slow });
    const { experimentId } = await createExperiment(w.engine, one);
    const stop = new AbortController();
    const going = runEvalExperiment(w.engine, experimentId, { cancel: never, stop: stop.signal });
    const runId = await working(w, experimentId);
    // What a killed process leaves: a store in which the step started and never ended, and an old lease.
    const left = join(w.repo, "..", "left");
    // Without its leases and locks: they come and go while it is copied, and one that is copied is never let go.
    await cp(join(w.repo, "..", "store"), left, {
      recursive: true,
      filter: (path) => !/^leases$|\.lock$/.test(basename(path)),
    });
    stop.abort();
    expect((await going).ended).toBeUndefined();
    await w.engine.orchestrator.cancel(runId);
    const later = await w.restart({ store: "left" });
    const state = await runEvalExperiment(later.engine, experimentId, { cancel: never });
    expect(state.trials[0]).toMatchObject({ runId, attempt: 1, status: "unknown", round: 0 });
    expect((await later.engine.orchestrator.getState(runId)).run.status).toBe("cancelled");
    expect(state.ended?.outcome).toBe("completed");
  });

  /** Runs `then` right after a trial's run is made, before the launch answers. */
  const afterAdmission = (w: World, then: () => void) => {
    const { generations } = w.engine;
    w.engine.generations = {
      captureLaunch: (input) => generations.captureLaunch(input),
      captureUnlisted: (write) => generations.captureUnlisted(write),
      restore: (id) => generations.restore(id),
      restoreDirectLaunch: async (input) => {
        const launch = await generations.restoreDirectLaunch(input);
        return {
          ...launch,
          startRun: async (options) => {
            const runId = await launch.startRun(options);
            then();
            return runId;
          },
        };
      },
    };
  };

  it.each(["the run is made", "its owner is recorded"])(
    "a cancel that arrives while %s stops it before any agent is asked",
    async (when) => {
      const w = await world({ isolated: false, playbook: slow });
      const { orchestrator } = w.engine;
      const { experimentId } = await createExperiment(w.engine, one);
      const cancel = new AbortController();
      if (when === "the run is made") afterAdmission(w, () => cancel.abort());
      else w.engine.onTrialRun = async () => cancel.abort();
      // Slow enough that a run handed over meanwhile would have asked its agent.
      const cancelRun = orchestrator.cancel.bind(orchestrator);
      orchestrator.cancel = async (...args) => {
        await new Promise((resolve) => setTimeout(resolve, 1000));
        return cancelRun(...args);
      };
      const state = await runEvalExperiment(w.engine, experimentId, { cancel: cancel.signal });
      expect(state.trials[0]).toMatchObject({ status: "cancelled", attempt: 1 });
      const runId = state.trials[0]!.runId!;
      expect((await orchestrator.getState(runId)).run.status).toBe("cancelled");
      expect(await orchestrator.stores.events.readTypes(runId, ["agent.turn.started"])).toEqual([]);
      expect(existsSync(join(w.repo, "..", "first.log"))).toBe(false);
    },
  );

  it("a cancel refused because the run is just being handed over is not lost", async () => {
    const w = await world({ isolated: false, playbook: slow });
    const { orchestrator } = w.engine;
    const { experimentId } = await createExperiment(w.engine, one);
    const cancelRun = orchestrator.cancel.bind(orchestrator);
    let refused = 0;
    orchestrator.cancel = async (...args) => {
      if (refused++ < 2) throw new OrreryError("RUN_LEASED", "it is being interpreted");
      return cancelRun(...args);
    };
    const cancel = new AbortController();
    const going = runEvalExperiment(w.engine, experimentId, { cancel: cancel.signal });
    const runId = await working(w, experimentId);
    cancel.abort();
    expect((await going).trials[0]).toMatchObject({ runId, status: "cancelled" });
    expect((await orchestrator.getState(runId)).run.status).toBe("cancelled");
  });

  it.each(["cancelled", "continued"])(
    "says a run leased elsewhere is held when %s, records no end and starts no other",
    async (how) => {
      const w = await world({ isolated: false });
      const { experimentId } = await createExperiment(w.engine, one);
      const stop = new AbortController();
      afterAdmission(w, () => stop.abort());
      const { runId } = (await runEvalExperiment(w.engine, experimentId, { cancel: never, stop: stop.signal }))
        .trials[0]!;
      const { leases } = w.engine.orchestrator.stores;
      const lease = await leases.acquire({ resource: `run:${runId}`, holder: "someone-else", ttlMs: 600_000 });
      if (how === "cancelled") await cancelEvalExperiment(w.engine, experimentId, actor);

      const later = await w.restart();
      const again = () => runEvalExperiment(later.engine, experimentId, { cancel: never });
      await expect(again()).rejects.toMatchObject({ code: "RUN_LEASED" });
      const held = (await later.engine.journal.state(experimentId))!;
      expect(held.ended).toBeUndefined();
      expect(held.trials[0]).toMatchObject({ runId, attempt: 1 });
      expect(held.trials[0]!.status).toBeUndefined();
      expect(await later.engine.orchestrator.listRuns()).toEqual([runId]);

      await leases.release(lease);
      const state = await again();
      expect(state.trials[0]).toMatchObject({
        runId,
        attempt: 1,
        status: how === "cancelled" ? "cancelled" : "finished",
      });
    },
  );

  it("leaves a run made while Orrery stops for the next start, unexecuted", async () => {
    const w = await world({ isolated: false });
    const { experimentId } = await createExperiment(w.engine, one);
    const stop = new AbortController();
    afterAdmission(w, () => stop.abort());
    const held = await runEvalExperiment(w.engine, experimentId, { cancel: never, stop: stop.signal });
    const { runId } = held.trials[0]!;
    expect((await w.engine.orchestrator.getState(runId!)).run.status).toBe("created");
    const later = await w.restart();
    const state = await runEvalExperiment(later.engine, experimentId, { cancel: never });
    expect(state.trials[0]).toMatchObject({ runId, attempt: 1, status: "finished", outcome: "success" });
  });

  it.each(["refused", "killed"])("never tries a second run after a start that was %s part way", async (how) => {
    const w = await world({ isolated: false });
    const { experimentId } = await createExperiment(w.engine, one);
    // Its private inputs were written and its first event was not.
    const inputs = (runId: string) =>
      w.engine.orchestrator.stores.execution.putInputs({
        runId,
        workflowId: "writes",
        workflowVersion: "1",
        vars: {},
        sensitiveNames: [],
        secrets: [],
      });
    if (how === "killed") {
      const runId = "run_00000000-0000-4000-8000-000000000002";
      await w.engine.journal.append(experimentId, {
        type: "trial.started",
        trialId: "a.baseline.1",
        attempt: 1,
        runId,
      });
      await inputs(runId);
    } else
      w.engine.orchestrator.startRun = async (options) => {
        await inputs(options.admissionRunId!);
        throw new Error("no room");
      };
    const state = await runEvalExperiment(w.engine, experimentId, { cancel: never });
    expect(state.trials[0]).toMatchObject({ attempt: 1, status: "unknown" });
    expect(await w.engine.orchestrator.listRuns()).toEqual([]);
  });

  it("stays cancelled after a restart", async () => {
    const w = await world({ isolated: false });
    const two = suite(`${WRITES}repeats: 2\nworkspace: shared\ngraders: [{ id: ended, type: outcome }]`);
    const { experimentId } = await createExperiment(w.engine, two);
    const asked = await cancelEvalExperiment(w.engine, experimentId, actor);
    // Asked again, by anyone: the first stands.
    expect(await cancelEvalExperiment(w.engine, experimentId, { principalId: "other" })).toEqual(asked);
    const later = await w.restart();
    const state = await runEvalExperiment(later.engine, experimentId, { cancel: never });
    expect(state.ended?.outcome).toBe("cancelled");
    expect((await later.engine.journal.read(experimentId)).at(-1)).toMatchObject({ type: "experiment.ended", actor });
    expect(await later.engine.orchestrator.listRuns()).toEqual([]);
  });

  it("starts the reserved run after a crash between the record and the launch", async () => {
    const w = await world({ isolated: false });
    const { experimentId } = await createExperiment(w.engine, one);
    const runId = "run_00000000-0000-4000-8000-000000000001";
    await w.engine.journal.append(experimentId, { type: "trial.started", trialId: "a.baseline.1", attempt: 1, runId });
    const later = await w.restart();
    const state = await runEvalExperiment(later.engine, experimentId, { cancel: never });
    expect(state.trials[0]).toMatchObject({ runId, attempt: 1, status: "finished", outcome: "success" });
    expect(await later.engine.orchestrator.listRuns()).toEqual([runId]);
  });

  it("does no work twice after a crash that followed the launch", async () => {
    const w = await world({ isolated: false });
    const { experimentId } = await createExperiment(w.engine, one);
    // The journal dies as the trial's end is written, so its run is over and nothing says so.
    const append = w.engine.journal.append.bind(w.engine.journal);
    w.engine.journal.append = async (id, event) => {
      if (event.type === "trial.finished") throw new Error("the process died");
      return append(id, event);
    };
    await expect(runEvalExperiment(w.engine, experimentId, { cancel: never })).rejects.toThrow("the process died");
    const later = await w.restart();
    const state = await runEvalExperiment(later.engine, experimentId, { cancel: never });
    const runId = state.trials[0]!.runId!;
    expect(state.trials[0]).toMatchObject({ attempt: 1, status: "finished", round: 1 });
    expect(await later.engine.orchestrator.listRuns()).toEqual([runId]);
    expect(await later.engine.orchestrator.stores.events.readTypes(runId, ["agent.turn.started"])).toHaveLength(1);
  });

  it("is run by one caller at a time", async () => {
    const w = await world({ isolated: false, playbook: slow });
    const { experimentId } = await createExperiment(w.engine, one);
    const cancel = new AbortController();
    const going = runEvalExperiment(w.engine, experimentId, { cancel: cancel.signal });
    await working(w, experimentId);
    await expect(runEvalExperiment(w.engine, experimentId, { cancel: never })).rejects.toMatchObject({
      code: "RUN_LEASED",
    });
    cancel.abort();
    await going;
  });
});

describe("who owns a trial's run", () => {
  it("is recorded before any of it executes", async () => {
    const w = await world();
    const seen: string[] = [];
    w.engine.onTrialRun = async (runId) => {
      seen.push(`${runId} ${(await w.engine.orchestrator.getState(runId)).run.status}`);
    };
    const state = await run(w, suite(`${GATED}answers: { ok: go }\ngraders: [{ id: ended, type: outcome }]`));
    expect(state.trials[0]).toMatchObject({ status: "finished", outcome: "success" });
    expect(seen).toEqual([`${state.trials[0]!.runId} created`]);
  });

  it("leaves the trial to be tried again when it cannot be recorded", async () => {
    const w = await world();
    w.engine.onTrialRun = () => Promise.reject(new Error("no room"));
    const state = await run(w, suite(`${GATED}answers: { ok: go }\ngraders: [{ id: ended, type: outcome }]`));
    expect(state.trials[0]).toMatchObject({
      status: "not-run",
      attempt: 2,
      reason: expect.stringContaining("no room"),
    });
    expect((await w.engine.orchestrator.getState(state.trials[0]!.runId!)).run.status).toBe("cancelled");
  });
});

describe("access lost at a launch", () => {
  it("holds the trial until it is back, when Orrery is told to stop there", async () => {
    const w = await world();
    const stop = new AbortController();
    w.engine.onTrialRun = async () => {
      stop.abort();
      throw new Error("no access");
    };
    const { experimentId } = await createExperiment(
      w.engine,
      suite(`${GATED}answers: { ok: go }\ngraders: [{ id: ended, type: outcome }]`),
    );
    const held = await runEvalExperiment(w.engine, experimentId, { cancel: never, stop: stop.signal });
    expect(held.ended).toBeUndefined();
    expect(held.trials[0]).toMatchObject({ status: "not-run", attempt: 1 });
    delete w.engine.onTrialRun;
    const state = await runEvalExperiment(w.engine, experimentId, { cancel: never });
    expect(state.trials[0]).toMatchObject({ status: "finished", outcome: "success", attempt: 2 });
  });
});

describe("a step another daemon would run", () => {
  it("is refused before anything is recorded", async () => {
    const w = await world({ isolated: false });
    const far = suite(`${WRITES}workspace: shared
variants: [{ id: near }, { id: far, overrides: { roles: { builder: elsewhere } } }]
graders: [{ id: ended, type: outcome }]`);
    await expect(prepareExperiment(w.engine, far, actor)).rejects.toMatchObject({
      code: "EVAL_INVALID",
      details: { issues: [{ path: "variants.1", message: expect.stringContaining('"build"') }] },
    });
  });
});

describe("judges", () => {
  it("are named before anything is recorded, by the agent the configuration gives them", async () => {
    const w = await world({ isolated: false });
    const prepared = await prepareExperiment(
      w.engine,
      suite(`
target: { workflow: writes }
cases:
  - id: a
    graders: [{ id: own, type: judge, agent: second, rubric: Is it short?, artifacts: [note] }]
variants: [{ id: old, overrides: { roles: { builder: second } } }]
workspace: shared
graders: [{ id: kind, type: judge, agent: { role: builder }, rubric: Is it kind?, artifacts: [note] }]
`),
      actor,
    );
    expect(prepared.judges).toEqual([
      { graderId: "kind", agentId: "first", artifacts: ["note"] },
      { graderId: "own", caseId: "a", agentId: "second", artifacts: ["note"] },
    ]);
    expect(await w.engine.journal.list()).toEqual([]);
  });

  it("sends one only the artifacts its grader names, and grades again without a run", async () => {
    const sent: string[] = [];
    let verdict = "fail";
    let onAsked = () => {};
    const judge: EvalJudgeAsk = async (_agent, question) => {
      sent.push(question.text);
      onAsked();
      return {
        agentId: "first",
        text: JSON.stringify({ verdict, score: null, reason: "because" }),
        usage: { costs: [{ currency: "USD", amount: 0.5 }], costComplete: true },
      };
    };
    const w = await world({ isolated: false, judge });
    const state = await run(
      w,
      suite(`${WRITES}repeats: 1
workspace: shared
graders:
  - { id: kind, type: judge, agent: { role: builder }, rubric: Is it kind?, artifacts: [note] }
  - { id: ended, type: outcome }`),
    );
    expect(state.trials[0]!.grades.map((g) => [g.graderId, g.verdict])).toEqual([
      ["kind", "fail"],
      ["ended", "pass"],
    ]);
    expect(sent[0]).toContain("good note");
    // Only what trials spent and judges cost: half a dollar for the one question so far.
    expect(state.spent).toEqual([{ currency: "USD", amount: 0.5 }]);
    verdict = "pass";
    const again = await regradeEvalTrial(w.engine, state.experimentId, "a.baseline.1", { cancel: never });
    expect(again.trials[0]).toMatchObject({ round: 2, grades: [{ verdict: "pass" }, { verdict: "pass" }] });
    expect(await w.engine.orchestrator.listRuns()).toHaveLength(1);

    // Cancelled while its judge was answering: the grades stand, and what it cost still counts.
    verdict = "fail";
    const stop = new AbortController();
    onAsked = () => stop.abort();
    const stopped = await regradeEvalTrial(w.engine, state.experimentId, "a.baseline.1", { cancel: stop.signal });
    expect(stopped.trials[0]).toMatchObject({ round: 3, grades: [{ verdict: "pass" }, { verdict: "pass" }] });
    expect(stopped.spent).toEqual([{ currency: "USD", amount: 1.5 }]);
    // Cancelled before anything was asked: nothing to record.
    const { seq } = await regradeEvalTrial(w.engine, state.experimentId, "a.baseline.1", { cancel: stop.signal });
    expect(seq).toBe(stopped.seq);
  });

  /** Judges that answer `verdict` when let go, whatever is aborted meanwhile. */
  const slowJudge = (verdict: string) => {
    const sent: string[] = [];
    let letGo = () => {};
    const released = new Promise<void>((resolve) => (letGo = resolve));
    let bothSent = () => {};
    const busy = new Promise<void>((resolve) => (bothSent = resolve));
    const ask: EvalJudgeAsk = async (_agent, question, { beforeSend }) => {
      await beforeSend?.();
      sent.push(question.text);
      if (sent.length === 2) bothSent();
      await released;
      return {
        agentId: "first",
        text: JSON.stringify({ verdict, score: null, reason: "because" }),
        usage: { costs: [{ currency: "USD", amount: 0.5 }], costComplete: true },
      };
    };
    return { ask, sent, letGo, busy };
  };
  const judged = ["one", "two", "three"].map(
    (id) => `  - { id: ${id}, type: judge, agent: { role: builder }, rubric: Is it ${id}?, artifacts: [note] }\n`,
  );
  // Two are asked at once, so the third is still waiting when the lease goes.
  const THREE = suite(`${WRITES}repeats: 1\nworkspace: shared\ngraders:\n${judged.join("")}`);
  const verdicts = (state: ExperimentState) => state.trials[0]!.grades.map((g) => g.verdict);

  it("are asked nothing more, and grade nothing, for a process that lost the experiment", async () => {
    const old = slowJudge("fail");
    const w = await world({ isolated: false, judge: old.ask });
    const { experimentId } = await createExperiment(w.engine, THREE);
    const going = runEvalExperiment(w.engine, experimentId, { cancel: never });
    going.catch(() => undefined);
    await old.busy;
    await w.engine.orchestrator.stores.leases.forceRelease(`experiment:${experimentId}`);

    // The next owner is at the same trial, with its judges asked, when the first ones answer.
    const next = slowJudge("pass");
    const later = await w.restart({ judge: next.ask });
    const goingOn = runEvalExperiment(later.engine, experimentId, { cancel: never });
    await next.busy;
    old.letGo();
    await expect(going).rejects.toMatchObject({ code: "RUN_LEASED" });
    expect(old.sent).toHaveLength(2);
    expect((await later.engine.journal.state(experimentId))!.trials[0]).toMatchObject({ round: 0 });

    next.letGo();
    const state = await goingOn;
    expect(state.ended?.outcome).toBe("completed");
    expect(verdicts(state)).toEqual(["pass", "pass", "pass"]);
    expect(next.sent).toHaveLength(3);
    expect(state.spent).toEqual([{ currency: "USD", amount: 1.5 }]);
    const types = (await later.engine.journal.read(experimentId)).map((e) => e.type);
    expect(types.filter((t) => t === "trial.graded" || t === "experiment.ended")).toHaveLength(2);
    expect(await later.engine.orchestrator.listRuns()).toHaveLength(1);
  });

  it("add no round to a trial graded again by a process that lost the experiment", async () => {
    const first = slowJudge("pass");
    first.letGo();
    const w = await world({ isolated: false, judge: first.ask });
    const { experimentId, seq } = await run(w, THREE);

    const old = slowJudge("fail");
    const again = await w.restart({ judge: old.ask });
    const going = regradeEvalTrial(again.engine, experimentId, "a.baseline.1", { cancel: never });
    going.catch(() => undefined);
    await old.busy;
    await w.engine.orchestrator.stores.leases.forceRelease(`experiment:${experimentId}`);
    old.letGo();
    await expect(going).rejects.toMatchObject({ code: "RUN_LEASED" });
    expect(old.sent).toHaveLength(2);
    expect((await w.engine.journal.state(experimentId))!.seq).toBe(seq);
  });

  it("are left for the next start when Orrery stops, and nothing is recorded", async () => {
    const stop = new AbortController();
    const asked = vi.fn();
    // As the agent's own asker does: it settles without an answer once it is aborted.
    const judge: EvalJudgeAsk = async (_agent, _question, { signal }) => {
      asked();
      stop.abort();
      expect(signal.aborted).toBe(true);
      return { agentId: "first", failed: "It was stopped.", usage: { costs: [], costComplete: false } };
    };
    const w = await world({ isolated: false, judge });
    const { experimentId } = await createExperiment(w.engine, THREE);
    const state = await runEvalExperiment(w.engine, experimentId, { cancel: never, stop: stop.signal });
    expect(state.ended).toBeUndefined();
    expect(state.trials[0]).toMatchObject({ status: "finished", round: 0 });
    expect(asked).toHaveBeenCalledTimes(1);

    const next = slowJudge("pass");
    next.letGo();
    const later = await w.restart({ judge: next.ask });
    const done = await runEvalExperiment(later.engine, experimentId, { cancel: never });
    expect(verdicts(done)).toEqual(["pass", "pass", "pass"]);
    expect(await later.engine.orchestrator.listRuns()).toHaveLength(1);
  });
});
