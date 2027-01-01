/**
 * Creating an experiment and running it (#2471, incubating flag `evals`; docs/adr/0017-evals.md).
 *
 * `prepareExperiment` checks everything that can be checked for free and pins what the trials run:
 * the configuration, each variant's workflow revision and the commit each case starts from. It
 * writes nothing, and says which agents its judges are, for a person to see before they agree.
 * `createExperiment` records exactly that, and starts nothing. `runEvalExperiment` takes an experiment
 * as far as it goes from what its journal holds, so the same call starts it and continues it after a
 * restart. One process at a time runs an experiment, under a lease.
 */
import {
  DAEMON_AGENT_TYPE,
  evalCaseVars,
  evalPromptWorkflow,
  evalSuiteRevision,
  isOrreryError,
  newId,
  OrreryError,
  planEvalTrials,
  validateEvalSuite,
  type EvalGrader,
  type EvalJudgeAsk,
  type EvalPins,
  type EvalSuite,
  type ExperimentState,
  type MutationActor,
  type WorkflowDefinition,
} from "@orrery/core";
import { keepLease, ownsLease, type ExperimentJournal } from "@orrery/store";
import { evalJudgeAsk } from "@orrery/agents/ask-agent";
import { agentInstructions } from "../capabilities.js";
import type { ConfigurationGenerations, GenerationMaterial } from "../configuration-generation.js";
import type { Orchestrator } from "../orchestrator.js";
import { evalGrading } from "./grading.js";
import { regradeTrial, runExperiment, type GradeTrial, type TrialJournal } from "./runner.js";
import { EvalTrialRuns } from "./trial-runs.js";

export interface EvalEngine {
  orchestrator: Orchestrator;
  generations: Pick<ConfigurationGenerations, "captureLaunch" | "captureUnlisted" | "restoreDirectLaunch" | "restore">;
  journal: ExperimentJournal;
  /** Asks a judge's agent. By default the agent itself, from the experiment's own configuration. */
  judge?: (material: GenerationMaterial) => EvalJudgeAsk;
  /**
   * Called with each trial's run once it exists and before any of it executes, for the host to
   * record who owns it, as it does for a run it admits itself. Called again when a trial is
   * continued. If it throws, the run is cancelled, and the trial is `not-run` when none of it had
   * executed: it may be tried once more. To have that wait, abort `stop` before throwing.
   */
  onTrialRun?: (runId: string) => Promise<void>;
}

const refuse = (message: string, issues?: { path: string; message: string }[]) =>
  new OrreryError("EVAL_INVALID", message, issues ? { issues } : {});

/** Who a judge grader asks, by the pinned configuration, and which artifacts it is sent. */
export interface PreparedJudge {
  graderId: string;
  /** The case whose own grader it is; absent for one of the suite's. */
  caseId?: string;
  agentId: string;
  /** The model the agent is configured with. Absent: the agent chooses. */
  model?: string;
  artifacts: string[];
}

export interface PreparedExperiment {
  suite: EvalSuite;
  /** The person starting it. Every trial is their run. */
  actor: MutationActor;
  pins: EvalPins;
  /**
   * Each judge there is. It is also sent its rubric and the case's description, inputs and expected
   * result. A person must have seen this list before the experiment is created: their start is what
   * allows the sending.
   */
  judges: PreparedJudge[];
  /** For a suite that tests a prompt template: the one-step workflow its trials run (#2472), not yet recorded. */
  promptWorkflow?: WorkflowDefinition;
}

/** Check `suite` against the configuration in use and pin it. Nothing is written. */
export async function prepareExperiment(
  { orchestrator, generations }: Pick<EvalEngine, "orchestrator" | "generations">,
  suite: EvalSuite,
  actor: MutationActor,
): Promise<PreparedExperiment> {
  const { target } = suite;
  // The first launch settles the configuration, and the others are held to it.
  let configGeneration: string | undefined;
  const pins: EvalPins = { suiteRevision: evalSuiteRevision(suite), workflows: {} };
  const launches = new Map<string, Awaited<ReturnType<typeof generations.captureUnlisted>>["launch"]>();
  let promptWorkflow: WorkflowDefinition | undefined;
  if ("template" in target) {
    // Its variants are overrides only, so one definition is every trial's.
    const { definition, launch } = await generations.captureUnlisted(({ templates }) =>
      evalPromptWorkflow(target, suite, templates),
    );
    promptWorkflow = definition;
    configGeneration = launch.generationId;
    for (const { id } of suite.variants) {
      launches.set(id, launch);
      pins.workflows[id] = { ...launch.workflow };
    }
  } else {
    for (const variant of suite.variants) {
      const chosen = variant.workflow ?? { id: target.workflow, version: target.version };
      const launch = await generations.captureLaunch({
        purpose: "workflow",
        workflowId: chosen.id,
        ...(chosen.version !== undefined ? { workflowVersion: chosen.version } : {}),
        ...(configGeneration !== undefined ? { expectedConfigGeneration: configGeneration } : {}),
      });
      configGeneration ??= launch.generationId;
      launches.set(variant.id, launch);
      pins.workflows[variant.id] = { ...launch.workflow };
    }
  }
  pins.configGeneration = configGeneration!;
  const material = await generations.restore(configGeneration!);

  const definitions = new Map<string, WorkflowDefinition>();
  for (const { id, version } of Object.values(pins.workflows)) {
    const stored = await orchestrator.stores.workflows.get(id, version);
    if (stored) definitions.set(`${id}@${version}`, stored);
  }
  const definitionOf = (id: string, version?: string) => {
    const live = material.workflows.has(id) ? material.workflows.get(id) : undefined;
    return version === undefined || live?.version === version ? live : definitions.get(`${id}@${version}`);
  };
  const { errors } = validateEvalSuite(suite, {
    workflow: definitionOf,
    templates: material.templates,
    hasAgent: (selector) => material.agents.canResolve(selector),
  });
  // Such a step is refused while a trial runs (#2465). Said here, it costs nobody a trial.
  for (const [i, variant] of suite.variants.entries()) {
    const { id, version } = pins.workflows[variant.id]!;
    const definition = promptWorkflow ?? definitionOf(id, version);
    const agents = material.agents.withOverrides(variant.overrides);
    for (const step of definition ? agentInstructions(definition) : [])
      if (agents.canResolve(step.agent) && agents.resolve(step.agent).agent.type === DAEMON_AGENT_TYPE)
        errors.push({
          path: `variants.${i}`,
          message: `step "${step.nodeId}" runs on another Orrery daemon, which a trial cannot use`,
        });
  }
  if (errors.length) throw refuse(`suite "${suite.id}" cannot run`, errors);

  if (suite.workspace === "isolated") pins.commits = { base: await isolatedBase(orchestrator, material), cases: {} };
  for (const [i, c] of suite.cases.entries())
    for (const variant of suite.variants) {
      // The ref is the case's, so it is looked up once and every variant starts from one object.
      const looked = pins.commits?.cases[c.id] !== undefined;
      try {
        const { gitRefObject } =
          (await launches.get(variant.id)!.validateStartRun({
            actor,
            vars: evalCaseVars(c),
            ...(variant.overrides ? { overrides: variant.overrides } : {}),
            ...(c.gitRef && !looked ? { gitRef: c.gitRef } : {}),
          })) ?? {};
        if (gitRefObject) pins.commits!.cases[c.id] = gitRefObject;
      } catch (error) {
        if (!(error instanceof OrreryError)) throw error;
        throw refuse(`case "${c.id}" cannot start with "${variant.id}"`, [
          { path: `cases.${i}`, message: error.message },
        ]);
      }
    }
  const judgesIn = (graders: readonly EvalGrader[], caseId?: string): PreparedJudge[] =>
    graders.flatMap((grader) => {
      if (grader.type !== "judge") return [];
      const { agent } = material.agents.resolve(grader.agent);
      return [
        {
          graderId: grader.id,
          ...(caseId !== undefined ? { caseId } : {}),
          agentId: agent.id,
          ...(agent.defaultModel !== undefined ? { model: agent.defaultModel } : {}),
          artifacts: [...grader.artifacts],
        },
      ];
    });
  const judges = [...judgesIn(suite.graders), ...suite.cases.flatMap((c) => judgesIn(c.graders, c.id))];
  return { suite, actor, pins, judges, ...(promptWorkflow ? { promptWorkflow } : {}) };
}

/**
 * Record a prepared experiment, as the person who saw it agreed to it. Nothing runs yet. A caller
 * that may ask twice chooses the id: the same experiment under it is recorded once, and another is
 * refused.
 */
export async function createExperiment(
  { journal, orchestrator }: Pick<EvalEngine, "journal" | "orchestrator">,
  { suite, actor, pins, promptWorkflow }: PreparedExperiment,
  experimentId: string = newId("exp"),
): Promise<ExperimentState> {
  // First, so an experiment never names a workflow that is nowhere. Alone it is inert.
  if (promptWorkflow) await orchestrator.stores.workflows.put(promptWorkflow);
  const trials = planEvalTrials(suite);
  return (await journal.append(experimentId, { type: "experiment.created", actor, suite, pins, trials })).state;
}

/** The commit trials start from, or why they cannot each have a checkout. */
async function isolatedBase(orchestrator: Orchestrator, material: GenerationMaterial): Promise<string> {
  const provider = orchestrator.generationWorkspaceProvider?.(material) ?? orchestrator.workspaceProvider;
  try {
    if (provider.baseCommit) return await provider.baseCommit();
  } catch {
    // Said below: whichever part is missing, the remedy is the same.
  }
  throw refuse("its trials cannot each have a checkout of their own", [
    {
      path: "workspace",
      message:
        "needs a `git-worktree` workspace on this computer with `isolateRoots: true`, which works on Linux only; " +
        "or say `workspace: shared` to run the trials one at a time in the workspace itself",
    },
  ]);
}

export interface RunEvalOptions {
  /** Aborted right after `cancelEvalExperiment`, by the process that runs the experiment. */
  cancel: AbortSignal;
  /** Aborted when Orrery stops: trials are left as they are, for the next call. */
  stop?: AbortSignal;
}

/**
 * Record that somebody wants the experiment to stop. From then on no trial starts, whichever process
 * runs it and also after a restart. Its runner notices at its next record; one in this process is
 * told at once through `RunEvalOptions.cancel`. The experiment ends when `runEvalExperiment` has
 * stopped what was running, so an experiment nobody runs is ended by calling that.
 */
export async function cancelEvalExperiment(
  engine: Pick<EvalEngine, "journal">,
  experimentId: string,
  actor: MutationActor,
): Promise<ExperimentState> {
  const { experiment, journal } = await open(engine, experimentId);
  if (experiment.ended || experiment.cancelling) return experiment;
  return (await journal.append({ type: "experiment.cancelling", actor })).state;
}

/**
 * Start or continue an experiment, until it ends or Orrery stops. Rejects with `RUN_LEASED` when
 * another process runs it, or took it over meanwhile: from then on this one sends and records nothing.
 */
export async function runEvalExperiment(
  engine: EvalEngine,
  experimentId: string,
  { cancel, stop }: RunEvalOptions,
): Promise<ExperimentState> {
  return owned(engine, experimentId, async (tenure) => {
    const { experiment, actor, journal } = await open(engine, experimentId, tenure);
    if (experiment.ended) return experiment;
    const state = await runExperiment({
      journal,
      runs: new EvalTrialRuns({ ...engine, experiment, actor }),
      grade: await grading(engine, experiment, tenure),
      cancel,
      stop: stop ? AbortSignal.any([stop, tenure.lost]) : tenure.lost,
    });
    if (!state.ended) await tenure.check();
    return state;
  });
}

/**
 * Grade a finished trial again (its latest attempt), as a further round. Runs nothing but judges.
 * One that is cancelled keeps the grades there were, and one that is stopped records nothing. Rejects
 * with `RUN_LEASED` as `runEvalExperiment` does.
 */
export async function regradeEvalTrial(
  engine: EvalEngine,
  experimentId: string,
  trialId: string,
  { cancel, stop }: RunEvalOptions,
): Promise<ExperimentState> {
  return owned(engine, experimentId, async (tenure) => {
    const { experiment, journal } = await open(engine, experimentId, tenure);
    const state = await regradeTrial(journal, trialId, await grading(engine, experiment, tenure), {
      cancel,
      stop: stop ? AbortSignal.any([stop, tenure.lost]) : tenure.lost,
    });
    if (state.seq === experiment.seq) await tenure.check();
    return state;
  });
}

/** With `tenure`, its appends are refused once this process no longer runs the experiment. */
async function open({ journal }: Pick<EvalEngine, "journal">, experimentId: string, tenure?: Tenure) {
  const [created] = await journal.read(experimentId);
  const experiment = await journal.state(experimentId);
  if (created?.type !== "experiment.created" || !experiment)
    throw new OrreryError("EXPERIMENT_INVALID", `there is no experiment ${experimentId}`, { reason: "missing" });
  if (!created.actor) throw new OrreryError("RUN_STATE", "the experiment does not say who started it");
  const own: TrialJournal = {
    state: async () => (await journal.state(experimentId))!,
    append: (event) => {
      const write = () => journal.append(experimentId, event);
      return tenure ? tenure.write(write) : write();
    },
  };
  return { experiment, actor: created.actor, journal: own };
}

async function grading(engine: EvalEngine, experiment: ExperimentState, tenure: Tenure): Promise<GradeTrial> {
  const { orchestrator, generations } = engine;
  const id = experiment.pins.configGeneration;
  if (!id) throw new OrreryError("RUN_STATE", "the experiment does not say which configuration it runs");
  const material = await generations.restore(id);
  // Every variant meets the same judge, so its role is the configuration's, never a variant's.
  const ask =
    engine.judge?.(material) ??
    evalJudgeAsk({ resolveAgent: (selector) => material.agents.resolve(selector).agent, logger: orchestrator.logger });
  return evalGrading({ orchestrator, suite: experiment.suite, ask, beforeSend: tenure.check });
}

/** This process's hold on an experiment. */
interface Tenure {
  /** Aborts once the hold is known to be gone. */
  lost: AbortSignal;
  /** Write while nobody can take the experiment over; `RUN_LEASED` when somebody has. */
  write: <T>(write: () => Promise<T>) => Promise<T>;
  /** Rejects with `RUN_LEASED` when the hold is gone, which the store knows before `lost` does. */
  check: () => Promise<void>;
}

/** Run `work` as the only process running this experiment. */
async function owned<T>(
  { orchestrator }: EvalEngine,
  experimentId: string,
  work: (tenure: Tenure) => Promise<T>,
): Promise<T> {
  const { leases } = orchestrator.stores;
  const holder = newId("orc");
  const lease = await leases.acquire({
    resource: `experiment:${experimentId}`,
    holder,
    ttlMs: EXPERIMENT_LEASE_MS,
    note: "eval experiment",
  });
  if (!ownsLease(lease, holder))
    throw new OrreryError("RUN_LEASED", `experiment ${experimentId} is being run by pid ${lease.pid} on ${lease.host}`);
  const lost = new AbortController();
  const keeper = keepLease(leases, lease, { onLost: () => lost.abort() });
  const write: Tenure["write"] = async (action) => {
    try {
      return await leases.withOwnership(lease, action);
    } catch (error) {
      // The other trials and judges stop now, not at the next heartbeat.
      if (isOrreryError(error, "RUN_LEASED")) lost.abort();
      throw error;
    }
  };
  try {
    return await work({ lost: lost.signal, write, check: () => write(async () => undefined) });
  } finally {
    await keeper.release();
  }
}

const EXPERIMENT_LEASE_MS = 60_000;
