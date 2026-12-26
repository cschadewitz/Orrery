/**
 * Fold an experiment's journal (#2466) into its state. The one place that decides which event may
 * follow which: the store checks an event this way before it writes it, so a journal on disk always
 * replays, and a journal that does not is damaged. Pure and node-free.
 *
 * An event that does not apply is refused with `EXPERIMENT_INVALID`, whose `details.reason` is an
 * `ExperimentRefusal`.
 */
import { OrreryError } from "../errors.js";
import type { EvalEvent, EvalTrialState, EvalUsage, ExperimentState } from "../model/evals.js";
import { evalGradersFor, evalTrialCount, evalTrialId } from "./plan.js";

/** Why an experiment's journal refused: `details.reason` of an `EXPERIMENT_INVALID`. */
export const EXPERIMENT_REFUSALS = [
  /** Not an experiment event, or it contradicts itself, the plan or the journal it is for. */
  "event",
  /** Created twice. */
  "exists",
  /** Anything before `experiment.created`. */
  "missing",
  /** The trial is not where this event needs it: already started, not running, already graded. */
  "trial",
  /** A trial's start after `experiment.cancelling`. */
  "cancelling",
  /** After `experiment.ended`. */
  "ended",
  /** What is stored is not a valid journal. Only a read of the store says this. */
  "damaged",
] as const;
export type ExperimentRefusal = (typeof EXPERIMENT_REFUSALS)[number];

/** The refusal in `error`, or `undefined` when it is anything else. */
export function experimentRefusal(error: unknown): ExperimentRefusal | undefined {
  if (!(error instanceof OrreryError) || error.code !== "EXPERIMENT_INVALID") return undefined;
  return EXPERIMENT_REFUSALS.find((reason) => reason === error.details?.["reason"]);
}

type EnvelopeKey = "v" | "experimentId" | "seq" | "at";
type WithoutEnvelope<E> = E extends unknown ? Omit<E, EnvelopeKey> : never;
/** An event as a caller gives it: the store adds the version, the experiment, `seq` and `at`. */
export type EvalEventInput = WithoutEnvelope<EvalEvent>;

type EventOf<T extends EvalEvent["type"]> = Extract<EvalEvent, { type: T }>;

/**
 * A journal being replayed. `apply` checks an event completely before it changes anything, so an
 * event it refuses leaves the state as it was. The state is the fold's own object: it moves with
 * the next `apply`.
 */
export class ExperimentFold {
  private current: ExperimentState | undefined;
  private readonly trials = new Map<string, EvalTrialState>();
  /** Every run id ever reserved: a retried trial's state keeps only its latest. */
  private readonly runIds = new Set<string>();

  constructor(readonly experimentId: string) {}

  /** `undefined` until the experiment is created. */
  get state(): ExperimentState | undefined {
    return this.current;
  }

  /** The `seq` the next event must have. */
  get nextSeq(): number {
    return this.current ? this.current.seq + 1 : 0;
  }

  apply(event: EvalEvent): void {
    if (event.experimentId !== this.experimentId)
      throw this.refuse(event, "event", `it belongs to ${event.experimentId}`);
    if (event.seq !== this.nextSeq) throw this.refuse(event, "event", `expected seq ${this.nextSeq}`);
    if (event.type === "experiment.created") {
      if (this.current) throw this.refuse(event, "exists", "the experiment is already created");
      this.create(event);
      return;
    }
    const state = this.current;
    if (!state) throw this.refuse(event, "missing", "the experiment is not created");
    if (state.ended && event.type !== "trial.graded") throw this.refuse(event, "ended", "the experiment has ended");
    switch (event.type) {
      case "trial.started":
        if (state.cancelling) throw this.refuse(event, "cancelling", "the experiment is being cancelled");
        this.start(event);
        break;
      case "trial.finished":
        this.finish(event, state);
        break;
      case "trial.graded":
        this.grade(event, state);
        break;
      case "experiment.cancelling":
        state.cancelling ??= { at: event.at, actor: event.actor };
        break;
      case "experiment.ended":
        this.end(event, state);
        break;
    }
    state.seq = event.seq;
  }

  private create(event: EventOf<"experiment.created">): void {
    const { suite, trials } = event;
    const cases = new Set(suite.cases.map((c) => c.id));
    const variants = new Set(suite.variants.map((v) => v.id));
    const planned = new Set<string>();
    for (const plan of trials) {
      if (plan.trialId !== evalTrialId(plan.caseId, plan.variantId, plan.repeat))
        throw this.refuse(event, "event", `trial ${plan.trialId} is not named after its case, variant and repeat`);
      if (!cases.has(plan.caseId) || !variants.has(plan.variantId) || plan.repeat > suite.repeats)
        throw this.refuse(event, "event", `trial ${plan.trialId} is not one of the suite's`);
      if (planned.has(plan.trialId)) throw this.refuse(event, "event", `trial ${plan.trialId} is planned twice`);
      planned.add(plan.trialId);
    }
    // Each is one of the suite's and none is there twice, so the count says whether all are. A trial
    // left out would otherwise look like one nobody asked for. Their order is the planner's to choose.
    if (planned.size !== evalTrialCount(suite))
      throw this.refuse(event, "event", `it plans ${planned.size} of the suite's ${evalTrialCount(suite)} trials`);
    this.current = {
      experimentId: event.experimentId,
      createdAt: event.at,
      suite,
      pins: event.pins,
      trials: trials.map((plan) => ({ plan, attempt: 0, round: 0, grades: [] })),
      spent: [],
      seq: event.seq,
    };
    for (const trial of this.current.trials) this.trials.set(trial.plan.trialId, trial);
  }

  private start(event: EventOf<"trial.started">): void {
    const trial = this.trial(event);
    // Only a trial that never ran properly is tried again; anything else would replace a result.
    if (trial.attempt > 0 && trial.status !== "not-run")
      throw this.refuse(event, "trial", `trial ${event.trialId} has already started`);
    if (event.attempt !== trial.attempt + 1)
      throw this.refuse(event, "trial", `the next attempt of trial ${event.trialId} is ${trial.attempt + 1}`);
    if (this.runIds.has(event.runId))
      throw this.refuse(event, "event", `run ${event.runId} already belongs to a trial of this experiment`);
    this.runIds.add(event.runId);
    trial.attempt = event.attempt;
    trial.runId = event.runId;
    trial.startedAt = event.at;
    // What the last attempt left does not describe this one.
    delete trial.finishedAt;
    delete trial.status;
    delete trial.outcome;
    delete trial.durationMs;
    delete trial.usage;
    delete trial.reason;
  }

  private finish(event: EventOf<"trial.finished">, state: ExperimentState): void {
    const trial = this.trial(event);
    if (trial.attempt === 0 || trial.attempt !== event.attempt || trial.status !== undefined)
      throw this.refuse(event, "trial", `attempt ${event.attempt} of trial ${event.trialId} is not running`);
    trial.status = event.status;
    trial.finishedAt = event.at;
    if (event.outcome !== undefined) trial.outcome = event.outcome;
    if (event.durationMs !== undefined) trial.durationMs = event.durationMs;
    if (event.usage !== undefined) trial.usage = event.usage;
    if (event.reason !== undefined) trial.reason = event.reason;
    spend(state, event.usage);
  }

  private grade(event: EventOf<"trial.graded">, state: ExperimentState): void {
    const trial = this.trial(event);
    if (trial.attempt !== event.attempt || trial.status !== "finished")
      throw this.refuse(event, "trial", `attempt ${event.attempt} of trial ${event.trialId} is not finished`);
    if (event.round !== trial.round + 1)
      throw this.refuse(event, "trial", `the next grading of trial ${event.trialId} is round ${trial.round + 1}`);
    const testCase = state.suite.cases.find((c) => c.id === trial.plan.caseId)!;
    const ungiven = new Set(evalGradersFor(state.suite, testCase).map((grader) => grader.id));
    for (const { graderId } of event.grades)
      if (!ungiven.delete(graderId))
        throw this.refuse(event, "event", `grader ${graderId} is not one of the trial's, or graded it twice`);
    trial.round = event.round;
    trial.grades = event.grades;
    for (const grade of event.grades) spend(state, grade.judge?.usage);
  }

  private end(event: EventOf<"experiment.ended">, state: ExperimentState): void {
    // A trial still running at the end would never be accounted for: it is finished first, as
    // `cancelled` or `unknown` when nothing better is known.
    const open = state.trials.find((t) => t.status === undefined && (t.attempt > 0 || event.outcome === "completed"));
    if (open)
      throw this.refuse(
        event,
        "trial",
        `trial ${open.plan.trialId} ${open.attempt > 0 ? "is still running" : "never started, so it is not completed"}`,
      );
    state.ended = { at: event.at, outcome: event.outcome };
    if (event.reason !== undefined) state.ended.reason = event.reason;
  }

  private trial(event: EventOf<"trial.started" | "trial.finished" | "trial.graded">): EvalTrialState {
    const trial = this.trials.get(event.trialId);
    if (!trial) throw this.refuse(event, "event", `trial ${event.trialId} is not in the plan`);
    return trial;
  }

  private refuse(event: EvalEvent, reason: ExperimentRefusal, message: string): OrreryError {
    return new OrreryError("EXPERIMENT_INVALID", `experiment ${this.experimentId}, ${event.type}: ${message}`, {
      reason,
      experimentId: this.experimentId,
      seq: event.seq,
      type: event.type,
      ...("trialId" in event ? { trialId: event.trialId } : {}),
    });
  }
}

function spend(state: ExperimentState, usage: EvalUsage | undefined): void {
  for (const { currency, amount } of usage?.costs ?? []) {
    const total = state.spent.find((s) => s.currency === currency);
    if (total) total.amount += amount;
    else state.spent.push({ currency, amount });
  }
}

/** A whole journal folded; `undefined` for one with no events. Throws `EXPERIMENT_INVALID`. */
export function reduceExperiment(events: readonly EvalEvent[]): ExperimentState | undefined {
  if (!events[0]) return undefined;
  const fold = new ExperimentFold(events[0].experimentId);
  for (const event of events) fold.apply(event);
  return fold.state;
}
