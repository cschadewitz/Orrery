/**
 * The real runs behind an experiment's trials (#2471): the runner's `TrialRuns`, over the
 * orchestrator. A trial is started through the same captured launch as any other run, from the
 * configuration, the workflow revision and the commit the experiment pinned.
 *
 * A trial has nobody to ask. Its questions never reach a person, a phone or the live inbox: they go
 * to a port of its own, which answers only the workflow's own gates and human decisions, and only
 * with an answer the suite gives and the question offers. Anything else stops the trial as
 * `needs-person`: a tool permission, an agent's question, a usage hold, a gate the suite left out.
 */
import { randomUUID } from "node:crypto";
import { setTimeout as delay } from "node:timers/promises";
import { AGENT_UNAVAILABLE_REASONS } from "@orrery/agents/ask-agent";
import {
  describeError,
  evalAnswersFor,
  evalCaseVars,
  isOrreryError,
  latestStepForNode,
  OrreryError,
  RunUsageFold,
  USAGE_EVENT_TYPES,
  type EvalTrialPlan,
  type EvalUsage,
  type ExperimentState,
  type MutationActor,
  type OrreryEvent,
  type RunState,
  type StepRun,
} from "@orrery/core";
import type { ConfigurationGenerations } from "../configuration-generation.js";
import { humanInputCancelled, type HumanInputPort, type HumanInputQuery } from "../human-input.js";
import { isTerminal, type Orchestrator } from "../orchestrator.js";
import type { TrialEnd, TrialHeld, TrialRuns } from "./runner.js";

export interface EvalTrialRunsOptions {
  orchestrator: Orchestrator;
  generations: Pick<ConfigurationGenerations, "restoreDirectLaunch">;
  /** The experiment as its journal has it. Only what was pinned at its creation is read. */
  experiment: Pick<ExperimentState, "experimentId" | "suite" | "pins">;
  /** The person who started the experiment: its trials are their runs. */
  actor: MutationActor;
  /** See `EvalEngine.onTrialRun`. */
  onTrialRun?: (runId: string) => Promise<void>;
}

const ATTACHING_MS = 20;

export class EvalTrialRuns implements TrialRuns {
  constructor(private readonly o: EvalTrialRunsOptions) {}

  reserve(): string {
    return `run_${randomUUID()}`;
  }

  async find(runId: string): Promise<"absent" | "present" | "partial"> {
    const { events, execution } = this.o.orchestrator.stores;
    if ((await events.readRange(runId, { limit: 1 })).length) return "present";
    // The private inputs are written first, and a checkout may have been made after them.
    return (await execution.getInputs(runId)) ? "partial" : "absent";
  }

  async drive(
    trial: EvalTrialPlan,
    runId: string,
    { cancel, stop }: { cancel: AbortSignal; stop?: AbortSignal },
  ): Promise<TrialEnd | TrialHeld> {
    const { orchestrator } = this.o;
    let needs: string | undefined;
    /** While this process has handed the run to its interpreter, and only then. */
    let driving = false;
    /** Answers why the run could not be cancelled, or nothing. */
    const cancelRun = async (why: string): Promise<unknown> => {
      for (;;)
        try {
          await orchestrator.cancel(runId, why, this.o.actor);
          return undefined;
        } catch (error) {
          // Between taking its lease and being live, a run handed over just now refuses. If another
          // process has the lease instead, the hand-over fails with that, which ends this too.
          if (driving && isOrreryError(error, "RUN_LEASED")) {
            await delay(ATTACHING_MS);
            continue;
          }
          orchestrator.logger.warn("an eval trial's run could not be cancelled", {
            runId,
            error: describeError(error),
          });
          return error;
        }
    };
    const onCancel = () => void cancelRun("the eval trial was stopped");

    const found = await this.find(runId);
    if (found === "partial") return { status: "unknown", reason: "its start was cut off part way" };
    if (cancel.aborted && found === "absent") return { status: "unknown", reason: "it was stopped before it started" };
    if (found === "absent") {
      const refused = await this.start(trial, runId);
      if (refused) return refused;
    }
    if (this.o.onTrialRun) {
      const executed = (await orchestrator.getState(runId)).run.status !== "created";
      try {
        await this.o.onTrialRun(runId);
      } catch (error) {
        const refused = await cancelRun("the eval trial's run was refused before it went on");
        if (refused !== undefined) return { status: "held", error: refused };
        if (executed) throw error;
        return { status: "not-run", reason: describeError(error).message };
      }
    }

    orchestrator.treeHumanInput.set(
      runId,
      this.answers(trial, (reason) => {
        needs ??= reason;
        void cancelRun("the eval trial needs a person");
      }),
    );
    // Cancelled or stopping while the run was made: nothing of it may execute.
    const begin = async (): Promise<boolean> => {
      if (cancel.aborted) await cancelRun("the eval trial was stopped");
      if (cancel.aborted || stop?.aborted) return false;
      driving = true;
      return true;
    };
    cancel.addEventListener("abort", onCancel, { once: true });
    // The port and the listener stay for as long as the run is driven, a stop included.
    const settled = this.attach(runId, found === "present", begin).finally(() => {
      driving = false;
      cancel.removeEventListener("abort", onCancel);
      orchestrator.treeHumanInput.delete(runId);
    });
    if (stop) {
      settled.catch(() => undefined);
      if (!(await firstOf(settled, stop))) return { status: "unknown", reason: "Orrery is stopping" };
    }
    let state: RunState;
    try {
      state = await settled;
    } catch (error) {
      if (isOrreryError(error, "RUN_LEASED")) return { status: "held", error };
      throw error;
    }
    if (!isTerminal(state)) {
      if (stop?.aborted && !cancel.aborted) return { status: "unknown", reason: "Orrery is stopping" };
      // Parked: by something no port was asked about, or before a restart.
      needs ??= "it paused, and nothing in the suite continues it";
      const refused = await cancelRun("the eval trial needs a person");
      state = await orchestrator.getState(runId);
      if (!isTerminal(state))
        return { status: "held", error: refused ?? new OrreryError("RUN_STATE", `run ${runId} did not stop`) };
    }
    return this.end(state, needs);
  }

  /** Create the run. Answers how the trial ended when it could not be. */
  private async start(trial: EvalTrialPlan, runId: string): Promise<TrialEnd | undefined> {
    const { suite, pins, experimentId } = this.o.experiment;
    const workflow = pins.workflows[trial.variantId];
    const c = suite.cases.find((one) => one.id === trial.caseId);
    const variant = suite.variants.find((one) => one.id === trial.variantId);
    const refObject = pins.commits?.cases[trial.caseId];
    if (!workflow || !pins.configGeneration || !c || !variant || (c.gitRef && !refObject))
      throw new OrreryError("RUN_STATE", "the experiment does not say what this trial runs");
    try {
      const launch = await this.o.generations.restoreDirectLaunch({
        generationId: pins.configGeneration,
        workflow,
      });
      await launch.startRun({
        admissionRunId: runId,
        actor: this.o.actor,
        vars: evalCaseVars(c),
        ...(variant.overrides ? { overrides: variant.overrides } : {}),
        ...(c.gitRef && refObject
          ? { gitRef: c.gitRef, gitRefObject: refObject }
          : pins.commits?.base
            ? { baseCommit: pins.commits.base }
            : {}),
        evalTrial: { experimentId, ...trial },
      });
      return undefined;
    } catch (error) {
      const reason = `it could not be started: ${describeError(error).message}`;
      // The last write creates the run, so a refusal left none; an append in doubt may have.
      switch (await this.find(runId)) {
        case "present":
          return undefined;
        case "partial":
          // Something of it was made and nobody can say how much, so no second run is tried.
          return { status: "unknown", reason };
        case "absent":
          return { status: "not-run", reason };
      }
    }
  }

  private async attach(runId: string, existed: boolean, begin: () => Promise<boolean>): Promise<RunState> {
    const { orchestrator } = this.o;
    const state = await orchestrator.getState(runId);
    if (isTerminal(state)) return state;
    if (!(await begin())) return orchestrator.getState(runId);
    if (!existed || state.run.status === "created") return orchestrator.run(runId);
    try {
      return await orchestrator.resume(runId);
    } catch (error) {
      if (!isOrreryError(error, "EFFECT_REVIEW_REQUIRED")) throw error;
      // Running the step again would measure a trial that did part of its work twice.
      await orchestrator.cancel(runId, "the eval trial was interrupted in the middle of a step", this.o.actor);
      throw new OrreryError("RUN_STATE", "Orrery stopped in the middle of one of its steps", {}, { cause: error });
    }
  }

  /** The port a trial's questions go to. */
  private answers(trial: EvalTrialPlan, needsPerson: (reason: string) => void): HumanInputPort {
    const { suite } = this.o.experiment;
    const c = suite.cases.find((one) => one.id === trial.caseId)!;
    const answers = new Map(Object.entries(evalAnswersFor(suite, c)));
    return {
      ask: async (query) => {
        const own = await this.ownQuestion(query);
        const answer = own === undefined ? undefined : answers.get(own);
        if (answer !== undefined && query.options.some((option) => option.id === answer)) return answer;
        needsPerson(whatItAsked(query, own, answer !== undefined));
        // The run is being cancelled. Settling first would let the step go on without an answer.
        return new Promise((_, reject) => {
          const stopped = () => reject(humanInputCancelled(query.signal));
          if (query.signal?.aborted) stopped();
          else query.signal?.addEventListener("abort", stopped, { once: true });
        });
      },
    };
  }

  /** The node that asks, when the question is a gate's or a decision's own. */
  private async ownQuestion(query: HumanInputQuery): Promise<string | undefined> {
    if (query.kind === "permission" || query.elicitation || query.context["usageHold"] !== undefined) return undefined;
    const step = (await this.o.orchestrator.getState(query.runId)).steps[query.stepRunId];
    return step && (step.nodeType === "gate" || step.nodeType === "decision") ? step.nodeId : undefined;
  }

  private async end(state: RunState, needs: string | undefined): Promise<TrialEnd> {
    const { run } = state;
    const tree = await runTree(this.o.orchestrator, state);
    const { usage, used } = await this.used(tree);
    const spent = {
      usage,
      ...(run.completedAt
        ? { durationMs: Math.max(0, Date.parse(run.completedAt) - Date.parse(run.startedAt ?? run.createdAt)) }
        : {}),
    };
    // Asking is what stopped it, unless it had ended all the same.
    if (needs !== undefined && run.status === "cancelled") return { status: "needs-person", reason: needs, ...spent };
    const outcome = run.status === "failed" ? "failure" : (run.outcome ?? "cancelled");
    if (outcome === "cancelled" && run.status === "cancelled")
      return { status: "unknown", reason: "its run was cancelled", ...spent };
    const down = outcome === "success" ? undefined : unavailable(tree, used);
    return down ? { ...down, ...spent } : { status: "finished", outcome, ...spent };
  }

  /** What the tree's agents reported spending, and the steps whose agent took a turn. */
  private async used(tree: readonly RunState[]): Promise<{ usage: EvalUsage; used: ReadonlySet<string> }> {
    const costs = new Map<string, number>();
    const used = new Set<string>();
    let [turns, sessions, counted] = [0, 0, 0];
    for (const { run } of tree) {
      const fold = new RunUsageFold();
      const events: OrreryEvent[] = await this.o.orchestrator.stores.events.readTypes(run.id, USAGE_EVENT_TYPES);
      for (const event of events) {
        fold.add(event);
        if (event.type === "agent.turn.started") {
          turns++;
          used.add(event.payload.stepRunId);
        }
      }
      const spend = fold.spend();
      sessions += spend.sessions;
      counted += spend.counted;
      for (const { currency, amount } of spend.costs) costs.set(currency, (costs.get(currency) ?? 0) + amount);
    }
    return {
      usage: {
        turns,
        costs: [...costs].map(([currency, amount]) => ({ currency, amount })),
        costComplete: counted === sessions,
      },
      used,
    };
  }
}

/** The run and every run below it, as they are now. */
export async function runTree(orchestrator: Orchestrator, root: RunState): Promise<RunState[]> {
  const tree = [root];
  for (const state of tree)
    for (const step of Object.values(state.steps))
      for (const child of step.childRunIds) tree.push(await orchestrator.getState(child));
  return tree;
}

/**
 * Whether a run that did not succeed was stopped by an agent that could not be used, which says
 * nothing about the variant. Before any agent took a turn the trial did no work, so it may be tried
 * again. After one did it may not, and only a limit or a sign-in is told apart from a failure of the
 * trial's own.
 */
function unavailable(
  tree: readonly RunState[],
  used: ReadonlySet<string>,
): { status: "not-run" | "unknown"; reason: string } | undefined {
  const failed = tree
    .flatMap((state) => Object.values(state.steps).filter((step) => latestStepForNode(state, step.nodeId) === step))
    .filter((step) => step.status === "failed" && step.error?.code !== "CANCELLED");
  // A template or an input that is wrong is the workflow's own doing, so only an agent's error counts.
  const agentless = (step: StepRun) =>
    step.nodeType === "agent" && step.error?.code.startsWith("AGENT_") === true && !used.has(step.id);
  for (const step of failed) {
    const code = step.error?.details?.["reason"];
    const known = typeof code === "string" && AGENT_UNAVAILABLE_REASONS.has(code);
    if (!known && !agentless(step)) continue;
    const others = [...used].some((id) => id !== step.id);
    if (!others) return { status: "not-run", reason: `its agent could not be used: ${step.error!.message}` };
    if (known) return { status: "unknown", reason: `its agent stopped being usable part way: ${step.error!.message}` };
  }
  return undefined;
}

/** Why a question stops the trial, in words that quote nothing from it. */
function whatItAsked(query: HumanInputQuery, node: string | undefined, answered: boolean): string {
  if (query.kind === "permission") return "an agent asked for permission to use a tool";
  if (query.elicitation) return "an agent asked a question";
  if (query.context["usageHold"] !== undefined) return "a step was held because its agent's usage limit is close";
  if (node === undefined) return "a step asked something only a person can answer";
  return answered
    ? `"${node}" does not offer the answer the suite gives`
    : `"${node}" asked a question the suite has no answer for`;
}

/** Whether `promise` settled before `signal` aborted. */
function firstOf(promise: Promise<unknown>, signal: AbortSignal): Promise<boolean> {
  if (signal.aborted) return Promise.resolve(false);
  return new Promise((resolve) => {
    const stopped = () => resolve(false);
    signal.addEventListener("abort", stopped, { once: true });
    const done = () => {
      signal.removeEventListener("abort", stopped);
      resolve(true);
    };
    promise.then(done, done);
  });
}
