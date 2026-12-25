/**
 * Runs an experiment's trials (#2471): which starts next, when to stop, and what to do with one that
 * was under way when Orrery last stopped. It decides nothing about how a run is launched, stored or
 * graded; those are its ports, so each rule here is tested without an agent.
 *
 * What it holds to:
 *
 * - A trial's start is in the journal, with its reserved run id, before the run can exist. After a
 *   crash the run id says whether it does: a trial is continued, started, or recorded `unknown`, and
 *   never started a second time on a guess.
 * - Only `not-run` is tried again, once. A trial that ran and did badly is a result.
 * - A limit stops new trials. The ones running finish, so what was paid for is kept.
 */
import {
  EVAL_LIMITS,
  describeError,
  experimentRefusal,
  type EvalEvent,
  type EvalEventInput,
  type EvalGrade,
  type EvalTrialOutcome,
  type EvalTrialPlan,
  type EvalTrialState,
  type EvalTrialStatus,
  type EvalUsage,
  type ExperimentState,
} from "@orrery/core";

/** One experiment's journal. An append is on disk when it returns, and answers the state after it. */
export interface TrialJournal {
  state(): Promise<ExperimentState>;
  /** `fresh` is false for an event the journal already held, which says nothing about its run. */
  append(event: EvalEventInput): Promise<{ state: ExperimentState; fresh: boolean }>;
}

/** How a run stopped: `finished` says how it ended, anything else says why it did not. */
export type TrialEnd = (
  | { status: "finished"; outcome: EvalTrialOutcome }
  | { status: Extract<EvalTrialStatus, "needs-person" | "not-run" | "unknown">; reason?: string }
) & {
  durationMs?: number;
  usage?: EvalUsage;
};

/**
 * The trial's run could not be taken on or stopped, as when another process holds it: it may still
 * be going, so the trial has no end to record.
 */
export interface TrialHeld {
  status: "held";
  error: unknown;
}

/** The runs behind trials. */
export interface TrialRuns {
  /** A run id nothing has used. Nothing is created. */
  reserve(): string;
  /** What is left of a reserved run: nothing, a run, or a start that was cut off part way. */
  find(runId: string): Promise<"absent" | "present" | "partial">;
  /**
   * Start the run, or continue the one there is, answering its gates from the suite, until it ends or
   * needs a person. It looks for the run first: a recorded start never means that there is none.
   * Aborting `cancel` cancels the run, and the promise settles once it has stopped, with whatever it
   * had used. Aborting `stop` leaves the run as it is, for the next start, and settles at once.
   * `not-run` is only for a trial that did no work, since it is started again; a rejection says
   * nothing about that, so it is recorded `unknown`. `held` records nothing: the experiment stops
   * with that error, still open, and its next start looks at the same run again.
   */
  drive(
    trial: EvalTrialPlan,
    runId: string,
    signals: { cancel: AbortSignal; stop?: AbortSignal },
  ): Promise<TrialEnd | TrialHeld>;
}

/**
 * Grades a finished trial. Aborting `cancel` still answers a grade for every grader, with what its
 * judge had cost. Aborting `stop` answers nothing unless grading was already done: whoever continues
 * the experiment grades the trial.
 */
export type GradeTrial = (
  trial: EvalTrialState,
  signals: { cancel: AbortSignal; stop?: AbortSignal },
) => Promise<EvalGrade[] | undefined>;

export interface ExperimentRunnerOptions {
  journal: TrialJournal;
  runs: TrialRuns;
  grade: GradeTrial;
  /**
   * Aborted once the journal says `experiment.cancelling`, so that what is running stops at once. The
   * journal decides: read there first, it does the same. Orrery shutting down is `stop`, which ends
   * nothing.
   */
  cancel: AbortSignal;
  /**
   * Orrery is stopping, or another process runs the experiment now: start and ask nothing more, and
   * leave the journal so that `runExperiment` continues it.
   */
  stop?: AbortSignal;
}

type Ended = Extract<EvalEvent, { type: "experiment.ended" }>["outcome"];

const oneLine = (text: string): string =>
  text
    .replace(/[\p{Cc}\s]+/gu, " ")
    .trim()
    .slice(0, EVAL_LIMITS.reasonChars) || "no reason was given";

const usd = (state: ExperimentState): number =>
  state.spent.filter((c) => c.currency === "USD").reduce((sum, c) => sum + c.amount, 0);

/** Take an experiment as far as it goes, from wherever its journal left it. */
export async function runExperiment(options: ExperimentRunnerOptions): Promise<ExperimentState> {
  const { journal, runs, stop } = options;
  let state = await journal.state();
  if (state.ended) return state;
  const asked = new AbortController();
  const cancel = AbortSignal.any([options.cancel, asked.signal]);
  const take = (next: ExperimentState) => {
    // Trials append at the same time, and an earlier answer may arrive last.
    if (next.seq > state.seq) state = next;
    if (next.cancelling) asked.abort();
  };
  take(state);
  const { concurrency, trialTimeoutMs, maxCostUsd } = state.suite.limits;
  const append = async (event: EvalEventInput) => {
    take((await journal.append(event)).state);
  };
  const current = (trialId: string) => state.trials.find((t) => t.plan.trialId === trialId)!;
  const stopping = () => stop?.aborted === true;
  const overCost = () => maxCostUsd !== undefined && usd(state) >= maxCostUsd;

  /** Drive a started attempt to its end and record that. False when Orrery stopped first. */
  const drive = async (trial: EvalTrialPlan, attempt: number, runId: string): Promise<boolean> => {
    // The whole time again after a restart: the time Orrery was down is not the trial's.
    const timeout = new AbortController();
    const timer = setTimeout(() => timeout.abort(), trialTimeoutMs);
    let end: TrialEnd | TrialHeld;
    try {
      const signal = AbortSignal.any([cancel, timeout.signal]);
      end = await runs.drive(trial, runId, { cancel: signal, ...(stop ? { stop } : {}) });
    } catch (e) {
      end = { status: "unknown", reason: describeError(e).message };
    } finally {
      clearTimeout(timer);
    }
    if (end.status === "held") throw end.error;
    // A trial that reached its end in time keeps it, whatever was aborted while it did.
    let status: EvalTrialStatus = end.status;
    let reason = end.status === "finished" ? undefined : end.reason;
    if (end.status !== "finished") {
      if (cancel.aborted) [status, reason] = ["cancelled", "the experiment was cancelled"];
      else if (timeout.signal.aborted) [status, reason] = ["timed-out", `still running after ${trialTimeoutMs} ms`];
      // A run that never ran is over, so it says so. Its next attempt waits for the next start.
      else if (stopping() && status !== "not-run") return false;
    }
    await append({
      type: "trial.finished",
      trialId: trial.trialId,
      attempt,
      status,
      ...(end.durationMs !== undefined ? { durationMs: end.durationMs } : {}),
      ...(end.usage ? { usage: end.usage } : {}),
      ...(end.status === "finished" ? { outcome: end.outcome } : { reason: oneLine(reason ?? "") }),
    });
    return true;
  };

  const grade = async (trialId: string): Promise<void> => {
    const trial = current(trialId);
    if (trial.status !== "finished" || trial.round > 0) return;
    const grades = await options.grade(trial, { cancel, ...(stop ? { stop } : {}) });
    if (!grades) return;
    await append({ type: "trial.graded", trialId, attempt: trial.attempt, round: 1, grades });
  };

  /** One trial, from wherever it is to graded. */
  const settle = async ({ trialId }: EvalTrialPlan): Promise<void> => {
    let trial = current(trialId);
    if (trial.attempt > 0 && trial.status === undefined) {
      // Started before Orrery last stopped.
      const runId = trial.runId!;
      if ((await runs.find(runId)) === "partial")
        await append({
          type: "trial.finished",
          trialId,
          attempt: trial.attempt,
          status: "unknown",
          reason: "Orrery stopped while starting this trial and cannot tell what it did",
        });
      else if (!(await drive(trial.plan, trial.attempt, runId))) return;
      trial = current(trialId);
    }
    while (trial.attempt === 0 || (trial.status === "not-run" && trial.attempt < EVAL_LIMITS.attempts)) {
      if (cancel.aborted || stopping() || overCost()) return;
      const attempt = trial.attempt + 1;
      const runId = runs.reserve();
      try {
        await append({ type: "trial.started", trialId, attempt, runId });
      } catch (error) {
        // Cancelled since the last append, by this process or another.
        if (experimentRefusal(error) !== "cancelling") throw error;
        return take(await journal.state());
      }
      if (!(await drive(trial.plan, attempt, runId))) return;
      trial = current(trialId);
    }
    await grade(trialId);
  };

  // What was under way goes first: it is already paid for, and holds a checkout.
  const underway = state.trials.filter((t) => t.attempt > 0);
  const queue = [...underway, ...state.trials.filter((t) => t.attempt === 0)].map((t) => t.plan);
  let failure: { error: unknown } | undefined;
  const worker = async () => {
    for (let next = queue.shift(); next && !failure; next = queue.shift())
      try {
        await settle(next);
      } catch (error) {
        // The journal or the grading itself broke. Every worker stops; nothing is guessed.
        failure ??= { error };
      }
  };
  await Promise.all(Array.from({ length: concurrency }, worker));
  if (failure) throw failure.error;

  // Stopped before its judges had answered: graded at the next start.
  if (state.trials.some((t) => t.status === "finished" && t.round === 0)) return state;
  const open = state.trials.some(
    (t) => t.status === undefined || (t.status === "not-run" && t.attempt < EVAL_LIMITS.attempts),
  );
  let outcome: Ended = "completed";
  if (cancel.aborted && (open || state.trials.some((t) => t.status === "cancelled"))) outcome = "cancelled";
  else if (open) {
    if (!overCost()) return state; // Stopping: continued at the next start.
    outcome = "cost-limit";
  }
  const by = outcome === "cancelled" ? (await journal.state()).cancelling?.actor : undefined;
  await append({
    type: "experiment.ended",
    outcome,
    ...(by ? { actor: by } : {}),
    ...(outcome === "cost-limit"
      ? { reason: `agents reported ${usd(state).toFixed(2)} USD, at or over the limit of ${maxCostUsd}` }
      : {}),
  });
  return state;
}

/**
 * Grade a finished trial again, keeping its earlier grades in the journal. Runs nothing. Cancelled
 * part way, the earlier grades stand: a round is added only when judges had cost something by then.
 * Stopped part way, nothing is recorded.
 */
export async function regradeTrial(
  journal: TrialJournal,
  trialId: string,
  grade: GradeTrial,
  signals: { cancel: AbortSignal; stop?: AbortSignal },
): Promise<ExperimentState> {
  const state = await journal.state();
  const trial = state.trials.find((t) => t.plan.trialId === trialId);
  if (trial?.status !== "finished") return state;
  let grades = await grade(trial, signals);
  if (!grades) return state;
  if (signals.cancel.aborted && trial.round > 0) {
    if (!grades.some((g) => g.judge?.usage)) return state;
    const stopped = grades;
    grades = trial.grades.map((earlier) => sameGrade(earlier, stopped));
  }
  const round = trial.round + 1;
  return (await journal.append({ type: "trial.graded", trialId, attempt: trial.attempt, round, grades })).state;
}

/** An earlier grade as it stood, with what asking its judge once more has cost since. */
function sameGrade(earlier: EvalGrade, stopped: readonly EvalGrade[]): EvalGrade {
  const asked = stopped.find((g) => g.graderId === earlier.graderId)?.judge;
  const judge = earlier.judge ?? asked;
  if (!judge) return earlier;
  const { usage: _counted, ...who } = judge;
  return { ...earlier, judge: { ...who, ...(asked?.usage ? { usage: asked.usage } : {}) } };
}
