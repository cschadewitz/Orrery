/**
 * `orrery eval run|show|resume|cancel|grade|case` (#2473): experiments, from this process. No daemon
 * is needed: the experiment runs here, under a lease, and its journal is in the workspace's store.
 *
 * Trials are real runs and cost money, and starting one lets its artifacts go to the suite's judges.
 * So `run` prints what the engine pinned, judges and their models included, and starts only what a
 * person then agreed to. `grade` asks too when a judge would be asked again.
 *
 * Ctrl-C cancels. A terminal sends it to the agents as well, so a trial it breaks off must not be
 * left for `resume` to read as the variant's own failure. SIGTERM comes to this process alone and
 * leaves the experiment as it is, for `resume`.
 */
import readline from "node:readline/promises";
import { resolve } from "node:path";
import {
  consoleLogger,
  evalCaseFromRun,
  evalReport,
  loadEvalSuites,
  OrreryError,
  reduceRun,
  validateEvalSuite,
  type DirectAdmissionAuthority,
  type EvalPins,
  type EvalSuite,
  type EvalSuiteFile,
  type ExperimentState,
  type MutationActor,
  type RunState,
  type ValidationIssue,
} from "@orrery/core";
import { evalJudgeAsk } from "@orrery/agents/ask-agent";
import {
  cancelEvalExperiment,
  createExperiment,
  prepareExperiment,
  regradeEvalTrial,
  runEvalExperiment,
  type EvalEngine,
} from "@orrery/engine";
import {
  fileStores,
  JsonlExperimentJournal,
  recordedStoreBackend,
  sqliteStores,
  type ExperimentJournal,
  type Stores,
} from "@orrery/store";
import { bootstrap, loadConfig, type OrreryApp } from "../bootstrap.js";
import { localDirectAdmissionAuthority } from "../local-submission-authority.js";
import { EVAL_EXIT, evalGate, evalMarkdown, evalRunFailures, type EvalGate } from "./eval-report.js";
import { contextFrom, counted, fileIssues, judgesOf, named, printIssues, printSummary, trialsText } from "./eval.js";
import type { CommandContext } from "./index.js";
import { inertJson, inertLine } from "./ui.js";

/** What these commands take from outside. Tests replace them. */
export interface EvalRunDeps {
  /** Asks a yes/no question; `null` when there is no terminal to ask at. */
  confirm?: ((question: string) => Promise<boolean>) | null;
  /** In place of Ctrl-C and SIGTERM. */
  signals?: { cancel: AbortSignal; stop: AbortSignal };
  /** In place of the judges' own agents. It is still held to what the person here may do. */
  judge?: EvalEngine["judge"];
}

type ExperimentCommand = (ctx: CommandContext, args: string[], deps: EvalRunDeps) => Promise<number>;

export const EXPERIMENT_COMMANDS: Readonly<Record<string, ExperimentCommand | undefined>> = Object.assign(
  Object.create(null) as Record<string, ExperimentCommand>,
  { run, show, resume, cancel, grade, case: caseFromRun },
);

const usage = (message: string) => new OrreryError("CONFIG_INVALID", message);

function one(args: string[], what: string): string {
  if (args.length !== 1 || !args[0]) throw usage(`needs ${what}`);
  return args[0];
}

/** The gate the options ask for. Refused before anything is spent when it cannot be judged. */
function gateOf(ctx: CommandContext): EvalGate {
  const raw = ctx.flags["min-pass-rate"];
  const minPassRate = raw === undefined ? undefined : typeof raw === "string" && raw.trim() ? Number(raw) : NaN;
  if (minPassRate !== undefined && !(minPassRate >= 0 && minPassRate <= 1))
    throw usage("--min-pass-rate is a number from 0 to 1");
  return {
    ...(minPassRate === undefined ? {} : { minPassRate }),
    ...(ctx.flags["not-worse"] === true ? { notWorse: true } : {}),
  };
}

function checkGate(gate: EvalGate, suite: EvalSuite): void {
  if (gate.notWorse && suite.variants.length < 2)
    throw usage(`--not-worse compares variants, and suite "${suite.id}" has only one`);
}

/** Asks at the terminal, on stderr so that `--json` leaves only JSON on stdout. */
function terminalConfirm(): ((question: string) => Promise<boolean>) | null {
  if (!process.stdin.isTTY || !process.stderr.isTTY) return null;
  return async (question) => {
    const rl = readline.createInterface({ input: process.stdin, output: process.stderr });
    // Ctrl-C at the question is a no.
    const left = new AbortController();
    rl.once("SIGINT", () => left.abort());
    try {
      return /^y(es)?$/i.test((await rl.question(`${question} [y/N] `, { signal: left.signal })).trim());
    } catch {
      return false;
    } finally {
      rl.close();
    }
  };
}

async function agreed(ctx: CommandContext, deps: EvalRunDeps, question: string): Promise<boolean> {
  if (ctx.flags.yes === true) return true;
  const confirm = deps.confirm === undefined ? terminalConfirm() : deps.confirm;
  if (!confirm) throw usage("this asks first, and there is no terminal to ask at: pass --yes to go on without asking");
  return confirm(question);
}

/**
 * Runs `work` with Ctrl-C as `cancel` and SIGTERM as `stop`. A second Ctrl-C ends the process.
 * `beforeCancel` records the cancel, so that it holds even if this process ends before the trials do.
 */
async function withSignals<T>(
  ctx: CommandContext,
  deps: EvalRunDeps,
  beforeCancel: () => Promise<unknown>,
  work: (signals: { cancel: AbortSignal; stop: AbortSignal }) => Promise<T>,
): Promise<T> {
  const cancelling = new AbortController();
  const stopping = new AbortController();
  const onInterrupt = async () => {
    ctx.err("cancelling: waiting for the trials under way to stop. Press Ctrl-C again to quit at once");
    // A cancel that cannot be recorded still stops the work here.
    await beforeCancel().catch((e: unknown) => ctx.err(`the cancel was not recorded: ${(e as Error).message}`));
    cancelling.abort();
  };
  const onTerminate = () => stopping.abort();
  if (deps.signals) {
    const { cancel: interrupt, stop } = deps.signals;
    if (interrupt.aborted) await onInterrupt();
    interrupt.addEventListener("abort", () => void onInterrupt(), { once: true });
    return work({ cancel: cancelling.signal, stop });
  }
  process.once("SIGINT", onInterrupt);
  process.once("SIGTERM", onTerminate);
  try {
    return await work({ cancel: cancelling.signal, stop: stopping.signal });
  } finally {
    process.off("SIGINT", onInterrupt);
    process.off("SIGTERM", onTerminate);
  }
}

interface Opened {
  app: OrreryApp;
  engine: EvalEngine;
  storeDir: string;
  /** The person here, checked against this workspace's credentials. */
  authority: () => Promise<DirectAdmissionAuthority>;
}

async function open(ctx: CommandContext): Promise<Opened> {
  const app = await bootstrap({
    cwd: ctx.cwd,
    ...(ctx.configPath ? { configPath: ctx.configPath } : {}),
    // One line a trial is this command's own; each step's is for whoever asks.
    logger: consoleLogger((ctx.flags["log-level"] as never) ?? "warn"),
  });
  const storeDir = resolve(app.configDir, app.config.storeDir);
  const journal = new JsonlExperimentJournal(storeDir, { logger: app.logger });
  let admission: Promise<DirectAdmissionAuthority> | undefined;
  const authority = () => (admission ??= localDirectAdmissionAuthority(app));
  return {
    app,
    engine: {
      orchestrator: app.orchestrator,
      generations: app.generations,
      journal: ctx.flags.quiet === true ? journal : reporting(journal, ctx),
    },
    storeDir,
    authority,
  };
}

/** `journal`, with a line on stderr for each thing that is newly recorded. */
function reporting(journal: ExperimentJournal, ctx: CommandContext): ExperimentJournal {
  return {
    append: async (id, input) => {
      const result = await journal.append(id, input);
      const line = result.fresh ? progress(input, result.state) : undefined;
      if (line) ctx.err(line);
      return result;
    },
    read: (id) => journal.read(id),
    state: (id) => journal.state(id),
    list: () => journal.list(),
  };
}

type Recorded = Parameters<ExperimentJournal["append"]>[1];

function progress(event: Recorded, state: ExperimentState): string | undefined {
  const place = (trialId: string) =>
    `[${state.trials.findIndex((t) => t.plan.trialId === trialId) + 1}/${state.trials.length}] ${trialId}`;
  switch (event.type) {
    case "trial.started":
      return `${place(event.trialId)} started, run ${event.runId}${event.attempt > 1 ? ` (attempt ${event.attempt})` : ""}`;
    case "trial.finished":
      return `${place(event.trialId)} ${event.outcome ?? event.status}${event.reason ? `: ${inertLine(event.reason)}` : ""}`;
    case "trial.graded":
      return `${place(event.trialId)} graded: ${event.grades.map((g) => `${g.graderId} ${g.verdict}`).join(", ") || "no graders"}`;
    default:
      return undefined;
  }
}

/** Print the experiment and what the gate makes of it. */
async function result(
  ctx: CommandContext,
  state: ExperimentState,
  gate: EvalGate,
  readRun: (runId: string) => Promise<RunState>,
): Promise<keyof typeof EVAL_EXIT> {
  const report = evalReport(state);
  const failures = await evalRunFailures(state, readRun);
  const judged = evalGate(report, gate);
  if (ctx.flags.json === true)
    ctx.out(
      inertJson({
        experimentId: state.experimentId,
        createdAt: state.createdAt,
        pins: state.pins,
        ...(state.ended ? { ended: state.ended } : {}),
        gate: { ...gate, ...judged },
        report,
        trials: state.trials,
        // By trial: why the runs of trials that did not pass failed, for as many as the report lists.
        runFailures: Object.fromEntries(failures),
      }),
    );
  else {
    for (const line of evalMarkdown(state, report, failures)) ctx.out(line);
    if (gate.minPassRate !== undefined || gate.notWorse) {
      ctx.out("");
      ctx.out(`**Check: ${judged.outcome.replace("-", " ")}.**`);
      for (const reason of judged.reasons) ctx.out(`- ${reason}`);
    }
  }
  return judged.outcome;
}

/** The engine refuses a suite with its problems as issues, which read better as lines than as details. */
function refusedIssues(error: unknown): ValidationIssue[] | undefined {
  return error instanceof OrreryError && error.code === "EVAL_INVALID" ? fileIssues(error) : undefined;
}

function invalid(ctx: CommandContext, name: string, errors: ValidationIssue[], warnings: ValidationIssue[]): number {
  if (ctx.flags.json === true) ctx.out(inertJson({ ok: false, errors, warnings }));
  else {
    ctx.out(`FAIL ${inertLine(name, 80)}`);
    printIssues(ctx, { errors, warnings });
  }
  return 1;
}

async function run(ctx: CommandContext, args: string[], deps: EvalRunDeps): Promise<number> {
  const name = one(args, "one suite: its id or its file");
  const gate = gateOf(ctx);
  // Read and refused before the store is opened, which a mistyped name need not do.
  const { configDir } = await loadConfig(ctx.cwd, ctx.configPath, { adoptStoreDir: false });
  const files: EvalSuiteFile[] = named(ctx, await loadEvalSuites(resolve(configDir)), name);
  const file = files[0]!;
  if (!("suite" in file))
    return invalid(
      ctx,
      name,
      files.flatMap((f) => ("error" in f ? fileIssues(f.error) : [])),
      [],
    );
  const { suite } = file;
  checkGate(gate, suite);

  const opened = await open(ctx);
  const { app, engine, storeDir, authority } = opened;
  const context = await contextFrom(app, storeDir, [suite]);
  const { errors, warnings } = validateEvalSuite(suite, context);
  if (errors.length) return invalid(ctx, suite.id, errors, warnings);
  let prepared: Awaited<ReturnType<typeof prepareExperiment>>;
  try {
    prepared = await prepareExperiment(engine, suite, (await authority()).actor);
  } catch (error) {
    const issues = refusedIssues(error);
    if (!issues) throw error;
    return invalid(ctx, suite.id, issues, warnings);
  }
  await mayStart(opened, prepared.pins);

  // The agents and models the engine pinned, not the ones this command would have guessed.
  const judges = judgesOf(suite, context.agentId).map((judge) => {
    const pinned = prepared.judges.find((p) => p.graderId === judge.graderId && p.caseId === judge.caseId)!;
    return { ...judge, agentId: pinned.agentId, ...(pinned.model === undefined ? {} : { model: pinned.model }) };
  });
  const told: CommandContext = { ...ctx, out: ctx.err };
  printSummary(told, suite, judges, warnings);
  if (!(await agreed(ctx, deps, `Start ${trialsText(suite)}?`))) {
    ctx.err("no trial was started");
    return 1;
  }
  // Again: the question can have stood there for hours.
  await mayStart(opened, prepared.pins);
  const { experimentId } = await createExperiment(engine, prepared);
  ctx.err(`experiment ${experimentId}`);
  return drive(ctx, deps, guarded(opened, prepared.pins, deps), experimentId, gate, prepared.actor);
}

/** The trial's run that another process holds, when that is why the experiment could not go on. */
function heldRun(error: unknown): string | undefined {
  // The experiment's own lease names no run.
  if (!(error instanceof OrreryError) || error.code !== "RUN_LEASED") return undefined;
  const { runId } = (error.details ?? {}) as { runId?: unknown };
  return typeof runId === "string" ? runId : undefined;
}

const heldError = (error: unknown, runId: string, next: string) =>
  new OrreryError(
    "RUN_LEASED",
    `another process is using run ${runId}, one of this experiment's trials, so the experiment is not finished. Once that process stops, ${next}`,
    { runId, cause: (error as Error).message },
  );

/** Run or go on with an experiment, and report on it. */
async function drive(
  ctx: CommandContext,
  deps: EvalRunDeps,
  engine: EvalEngine,
  experimentId: string,
  gate: EvalGate,
  by: MutationActor,
): Promise<number> {
  const next = `Go on with: orrery eval resume ${experimentId} | end it with: orrery eval cancel ${experimentId}`;
  const state = await withSignals(
    ctx,
    deps,
    () => cancelEvalExperiment(engine, experimentId, by),
    (signals) => runEvalExperiment(engine, experimentId, signals),
  ).catch((error: unknown) => {
    const held = heldRun(error);
    if (held !== undefined) throw heldError(error, held, `go on with: orrery eval resume ${experimentId}`);
    ctx.err(`the experiment is not finished. ${next}`);
    throw error;
  });
  const outcome = await result(ctx, state, gate, (runId) => engine.orchestrator.getState(runId));
  if (!state.ended) ctx.err(`stopped. ${next}`);
  return EVAL_EXIT[outcome];
}

async function stateOf(journal: ExperimentJournal, experimentId: string): Promise<ExperimentState> {
  const state = await journal.state(experimentId);
  if (!state) throw usage(`there is no experiment ${inertLine(experimentId, 80)} in this workspace's store`);
  return state;
}

/** Reads one run's public state from the store alone. */
function storedRun(storeDir: string): (runId: string) => Promise<RunState> {
  return async (runId) => {
    const stores: Stores =
      recordedStoreBackend(storeDir) === "sqlite" ? sqliteStores(storeDir, { readOnly: true }) : fileStores(storeDir);
    try {
      const events = await stores.events.read(runId);
      if (!events.length) throw new OrreryError("RUN_NOT_FOUND", `run ${runId} not found`);
      return reduceRun(events);
    } finally {
      stores.close?.();
    }
  };
}

async function show(ctx: CommandContext, args: string[]): Promise<number> {
  if (args.length > 1) throw usage("eval show takes one experiment, or none to list them");
  const gate = gateOf(ctx);
  const gated = gate.minPassRate !== undefined || gate.notWorse === true;
  // Only the journal and the runs it names are read: no orchestrator is started, and nothing is written.
  const { config, configDir } = await loadConfig(ctx.cwd, ctx.configPath, { adoptStoreDir: false });
  const storeDir = resolve(configDir, config.storeDir);
  const journal = new JsonlExperimentJournal(storeDir);
  const [id] = args;
  if (id !== undefined) {
    const state = await stateOf(journal, id);
    checkGate(gate, state.suite);
    const outcome = await result(ctx, state, gate, storedRun(storeDir));
    return gated ? EVAL_EXIT[outcome] : 0;
  }
  if (gated) throw usage("--min-pass-rate and --not-worse need an experiment");
  const rows = [];
  for (const experimentId of await journal.list())
    try {
      const { suite, createdAt, ended, cancelling, trials } = await stateOf(journal, experimentId);
      const finished = trials.filter((t) => t.status !== undefined).length;
      rows.push({
        experimentId,
        suite: suite.id,
        createdAt,
        state: ended?.outcome ?? (cancelling ? "cancelling" : "not ended"),
        finished,
        trials: trials.length,
      });
    } catch (error) {
      if (!(error instanceof OrreryError)) throw error;
      // One damaged journal does not hide the others.
      rows.push({ experimentId, error: error.message });
    }
  if (ctx.flags.json === true) ctx.out(inertJson({ experiments: rows }));
  else if (!rows.length) ctx.out("no experiments");
  else
    for (const row of rows)
      ctx.out(
        "error" in row
          ? `${row.experimentId}  ${inertLine(row.error)}`
          : `${row.experimentId}  ${row.suite}  ${row.state}  ${row.finished}/${counted(row.trials, "trial")}  ${row.createdAt}`,
      );
  return 0;
}

/**
 * The person here, who must be the one who started the experiment. Being able to open the store does
 * not make somebody that person, and going on with it, ending it or grading it again acts for them:
 * its trials are their runs, and its artifacts go to judges because they agreed.
 */
async function starter({ engine, authority }: Opened, experimentId: string): Promise<MutationActor> {
  const [created] = await engine.journal.read(experimentId);
  const startedBy = created?.type === "experiment.created" ? created.actor?.principalId : undefined;
  const { actor } = await authority();
  if (startedBy !== actor.principalId)
    throw new OrreryError(
      "RUN_STATE",
      "somebody else started this experiment, and only they can go on with it, cancel it or grade it again. An experiment you started before this workspace had credentials counts as somebody else's",
    );
  return actor;
}

/**
 * Refuses unless the person here may, now, start runs of every workflow the experiment runs. A prompt
 * template's trials run a workflow written for it (#2472), which no credential limited to named
 * workflows covers.
 */
async function mayStart({ authority }: Opened, { workflows }: EvalPins): Promise<void> {
  const current = await authority();
  const ids = new Set(Object.values(workflows).map((w) => w.id));
  if (!ids.size) throw new OrreryError("RUN_STATE", "the experiment does not say which workflows it runs");
  for (const workflowId of ids) await current.authorize({ workflowId });
}

/**
 * The engine for one experiment, which starts no trial and sends a judge nothing unless the person here
 * may start its runs at that moment. An experiment outlasts the check made before it, and so can a
 * question at the terminal. A refusal ends the work with the experiment left open.
 */
function guarded(opened: Opened, pins: EvalPins, deps: EvalRunDeps): EvalEngine {
  const { engine, authority } = opened;
  const allowed = () => mayStart(opened, pins);
  const { journal, orchestrator } = engine;
  return {
    ...engine,
    // The same owner any run started here gets, without which it may use no secret or capability.
    onTrialRun: async (runId) => {
      await allowed();
      await (await authority()).onRunAdmitted(runId);
    },
    judge: (material) => {
      const ask =
        deps.judge?.(material) ??
        evalJudgeAsk({
          resolveAgent: (selector) => material.agents.resolve(selector).agent,
          logger: orchestrator.logger,
        });
      return (agent, question, { signal, beforeSend }) =>
        ask(agent, question, {
          signal,
          beforeSend: async () => {
            await beforeSend?.();
            await allowed();
          },
        });
    },
    journal: {
      append: async (id, event) => {
        if (event.type === "trial.started") await allowed();
        return journal.append(id, event);
      },
      read: (id) => journal.read(id),
      state: (id) => journal.state(id),
      list: () => journal.list(),
    },
  };
}

async function resume(ctx: CommandContext, args: string[], deps: EvalRunDeps): Promise<number> {
  const id = one(args, "an experiment id");
  const gate = gateOf(ctx);
  const opened = await open(ctx);
  const { engine } = opened;
  const { suite, pins } = await stateOf(engine.journal, id);
  checkGate(gate, suite);
  const by = await starter(opened, id);
  await mayStart(opened, pins);
  return drive(ctx, deps, guarded(opened, pins, deps), id, gate, by);
}

async function cancel(ctx: CommandContext, args: string[]): Promise<number> {
  const id = one(args, "an experiment id");
  const opened = await open(ctx);
  const { engine } = opened;
  const before = await stateOf(engine.journal, id);
  // Not whether they may still start runs: whoever began the spending can always end it.
  const by = await starter(opened, id);
  if (before.ended) {
    ctx.err(`experiment ${id} already ended: ${before.ended.outcome}`);
    return 1;
  }
  await cancelEvalExperiment(engine, id, by);
  let state: ExperimentState;
  try {
    state = await runEvalExperiment(engine, id, { cancel: AbortSignal.abort() });
  } catch (error) {
    if (!(error instanceof OrreryError) || error.code !== "RUN_LEASED") throw error;
    const held = heldRun(error);
    if (held !== undefined)
      throw heldError(error, held, `end it with: orrery eval cancel ${id}. No more of its trials will start`);
    // Whoever runs it reads the cancel at its next record.
    state = await stateOf(engine.journal, id);
  }
  if (ctx.flags.json === true)
    ctx.out(inertJson({ experimentId: id, cancelling: state.cancelling, ended: state.ended }));
  else
    ctx.out(
      `experiment ${id}: ${state.ended?.outcome ?? "cancelling. The process that runs it stops when it next records something"}`,
    );
  return 0;
}

async function grade(ctx: CommandContext, args: string[], deps: EvalRunDeps): Promise<number> {
  const [id, ...wanted] = args;
  if (!id) throw usage("eval grade needs an experiment id");
  const opened = await open(ctx);
  const { app, engine } = opened;
  const before = await stateOf(engine.journal, id);
  await starter(opened, id);
  await mayStart(opened, before.pins);
  const chosen = wanted.length
    ? [...new Set(wanted)].map((trialId) => {
        const trial = before.trials.find((t) => t.plan.trialId === trialId);
        if (!trial) throw usage(`experiment ${id} has no trial ${inertLine(trialId, 200)}`);
        if (trial.status !== "finished")
          throw usage(`trial ${trialId} is ${trial.status ?? "not finished"}, so there is nothing to grade`);
        return trial;
      })
    : before.trials.filter((t) => t.status === "finished");
  if (!chosen.length) throw usage(`experiment ${id} has no finished trial`);

  const cases = new Set(chosen.map((t) => t.plan.caseId));
  const { configGeneration } = before.pins;
  if (!configGeneration) throw new OrreryError("RUN_STATE", "the experiment does not say which configuration it ran");
  const { agents } = await app.generations.restore(configGeneration);
  const judges = judgesOf(before.suite, (selector) => agents.resolve(selector).agent.id)
    .filter((j) => j.caseId === undefined || cases.has(j.caseId))
    .map((j) => {
      const model = agents.resolve(j.agent).agent.defaultModel;
      return model === undefined ? j : { ...j, model };
    });
  if (judges.length) {
    printSummary({ ...ctx, out: ctx.err }, before.suite, judges, []);
    if (!(await agreed(ctx, deps, `Ask these judges again about ${counted(chosen.length, "trial")}?`))) {
      ctx.err("nothing was graded");
      return 1;
    }
  }
  const grading = guarded(opened, before.pins, deps);
  const { state, stopped } = await withSignals(
    ctx,
    deps,
    async () => {},
    async ({ cancel: cancelled, stop }) => {
      let latest = before;
      const signal = AbortSignal.any([cancelled, stop]);
      for (const { plan } of chosen) {
        if (signal.aborted) break;
        // Each time, for the question can have stood there for hours and judges take a while.
        await mayStart(opened, before.pins);
        latest = await regradeEvalTrial(grading, id, plan.trialId, { cancel: cancelled, stop });
      }
      return { state: latest, stopped: signal.aborted };
    },
  );
  await result(ctx, state, {}, (runId) => engine.orchestrator.getState(runId));
  if (!stopped) return 0;
  ctx.err("stopped before every trial was graded again");
  return 1;
}

async function caseFromRun(ctx: CommandContext, args: string[]): Promise<number> {
  const runId = one(args, "a run id");
  const wanted = ctx.flags.suite;
  const { app } = await open(ctx);
  let suite: EvalSuite | undefined;
  if (typeof wanted === "string") {
    const [file] = named(ctx, await loadEvalSuites(resolve(app.configDir)), wanted);
    if (!file || !("suite" in file)) return invalid(ctx, wanted, file ? fileIssues(file.error) : [], []);
    suite = file.suite;
  }
  const events = await app.orchestrator.events(runId);
  const created = events[0];
  if (created?.type !== "run.created") throw new OrreryError("RUN_NOT_FOUND", `run ${inertLine(runId, 80)} not found`);
  const { workflowId, workflowVersion, workflowStored } = created.payload;
  const definition = await app.orchestrator.definitionFor(workflowId, workflowVersion, workflowStored === true);
  const made = evalCaseFromRun({ events, definition, ...(suite ? { suite } : {}) });
  if (ctx.flags.json === true) ctx.out(inertJson(made));
  else ctx.out(made.text.trimEnd());
  return 0;
}
