/**
 * What an experiment found (#2469): pure, so the CLI, the daemon and the app show one answer.
 *
 * The report has to be able to say that it cannot tell. Pass rates and differences come with an
 * interval, and a verdict other than `not-clear` needs the whole interval on one side of zero. Every
 * planned trial is in exactly one count, so nothing leaves the total unseen.
 */
import type { EvalSuite, EvalTrialState, EvalTrialVerdict, EvalUsage, ExperimentState } from "../model/evals.js";
import { evalGradersFor } from "./plan.js";
import {
  passRateDifference,
  passRateDifferenceInterval,
  passRateInterval,
  type CasePair,
  type Interval,
} from "./statistics.js";
import { evalTrialVerdict } from "./verdict.js";

/** Where the planned trials went. The counts below `planned` add up to it. */
export interface EvalCounts {
  planned: number;
  passed: number;
  failed: number;
  ungraded: number;
  needsPerson: number;
  notRun: number;
  /** No result yet, or never: waiting, running, or not reached before the experiment stopped. */
  unfinished: number;
}

/** What agents reported spending. Estimates; the provider's bill is what counts. */
export interface EvalCost {
  /** Totals by currency, in currency order. Empty when nothing was reported, which is not zero. */
  costs: { currency: string; amount: number }[];
  /** How many trials (or judge answers) spent something. */
  of: number;
  /** How many of those are known to be in `costs` in full. Below `of`, the totals are a lower bound. */
  known: number;
}

export interface EvalVariantReport {
  variantId: string;
  baseline: boolean;
  /** As the report's own. */
  complete: boolean;
  counts: EvalCounts;
  /** Passes over passes and fails. Absent when no trial was either. */
  passRate?: number;
  /** 95%. Wide enough for the ungraded and needs-person trials to have gone either way. */
  passRateInterval: Interval;
  /** Of the trials that ran to their end or their time limit. */
  medianDurationMs?: number;
  cost: EvalCost;
}

/**
 * Why a comparison is not clear.
 *
 * - `running`: the experiment has not ended. Looking again and again would find a difference sooner or later.
 * - `nothing-to-compare`: no case has a pass or fail from both.
 * - `undecided-trials`: there is a difference, unless the ungraded and needs-person trials hide the opposite.
 * - `within-chance`: identical variants could well have come out like this.
 */
export type EvalNotClearReason = "running" | "nothing-to-compare" | "undecided-trials" | "within-chance";

export interface EvalComparison {
  variantId: string;
  baselineId: string;
  /** As the report's own. */
  complete: boolean;
  verdict: "better" | "worse" | "not-clear";
  /** Present exactly when the verdict is `not-clear`. */
  notClear?: EvalNotClearReason;
  /**
   * Pass rate minus the baseline's, from -1 to 1, over `cases`. It is compared inside each case, so
   * in an incomplete experiment it can differ from subtracting the two pass rates.
   */
  difference?: number;
  /** 95% for all the report's comparisons together, about these cases. As wide for undecided trials as a rate's. */
  interval: Interval;
  /** Cases with a pass or fail from both. */
  cases: number;
  /** Case ids, in suite order. One case has few trials: read these as where to look, not as findings. */
  betterCases: string[];
  worseCases: string[];
  /** Cases left out of `difference`, because one of the two has no pass or fail there. */
  notCompared: string[];
}

export interface EvalCaseReport {
  caseId: string;
  /** In suite order. */
  variants: { variantId: string; counts: EvalCounts }[];
}

export interface EvalReport {
  experimentId: string;
  suiteId: string;
  /** Every planned trial was taken to its end. When false, anything that shows this report says so. */
  complete: boolean;
  /** `running` until it ends. */
  state: "running" | "completed" | "cancelled" | "cost-limit" | "failed";
  /** Trials in a `shared` workspace may have seen what earlier ones left there. */
  workspace: EvalSuite["workspace"];
  repeats: number;
  counts: EvalCounts;
  /** In suite order, the baseline first. */
  variants: EvalVariantReport[];
  /** One for each variant but the baseline. */
  comparisons: EvalComparison[];
  cases: EvalCaseReport[];
  /** What model judges spent on the grades that count, which is in no variant's cost. */
  judging: EvalCost;
  /** Everything reported, by currency: also tries and rounds of grading that were since replaced. */
  spent: EvalCost["costs"];
}

const COUNT_OF: Record<EvalTrialVerdict, Exclude<keyof EvalCounts, "planned" | "unfinished">> = {
  pass: "passed",
  fail: "failed",
  ungraded: "ungraded",
  "needs-person": "needsPerson",
  "not-run": "notRun",
};

const noTrials = (): EvalCounts => ({
  planned: 0,
  passed: 0,
  failed: 0,
  ungraded: 0,
  needsPerson: 0,
  notRun: 0,
  unfinished: 0,
});

const addCounts = (all: readonly EvalCounts[]): EvalCounts => {
  const sum = noTrials();
  for (const counts of all) for (const key of Object.keys(sum) as (keyof EvalCounts)[]) sum[key] += counts[key];
  return sum;
};

const decided = (c: EvalCounts): number => c.passed + c.failed;
/** Trials that ran and gave no answer. `notRun` is not here: its reason is by definition not the variant's. */
const undecided = (c: EvalCounts): number => c.ungraded + c.needsPerson;

function median(values: readonly number[]): number | undefined {
  if (values.length === 0) return undefined;
  const sorted = [...values].sort((a, b) => a - b);
  const middle = sorted.length >> 1;
  return sorted.length % 2 === 1 ? sorted[middle] : (sorted[middle - 1]! + sorted[middle]!) / 2;
}

const inOrder = (costs: EvalCost["costs"]): EvalCost["costs"] =>
  [...costs].sort((a, b) => (a.currency < b.currency ? -1 : 1));

function addCosts(spent: readonly { usage: EvalUsage | undefined; whole: boolean }[]): EvalCost {
  const totals = new Map<string, number>();
  for (const { usage } of spent)
    for (const { currency, amount } of usage?.costs ?? []) totals.set(currency, (totals.get(currency) ?? 0) + amount);
  return {
    costs: inOrder([...totals].map(([currency, amount]) => ({ currency, amount }))),
    of: spent.length,
    known: spent.filter(({ usage, whole }) => whole && usage?.costComplete === true).length,
  };
}

/** The state keeps the last attempt's usage only, so what an earlier attempt spent is not known. */
const trialCosts = (trials: readonly EvalTrialState[]): EvalCost =>
  addCosts(trials.filter((t) => t.attempt > 0).map((t) => ({ usage: t.usage, whole: t.attempt === 1 })));

/** Likewise the last round of grades only. */
const judgeCosts = (trials: readonly EvalTrialState[]): EvalCost =>
  addCosts(
    trials.flatMap((t) =>
      t.grades.flatMap((g) => (g.judge ? [{ usage: g.judge.usage, whole: t.round === 1 && t.attempt === 1 }] : [])),
    ),
  );

function variantReport(
  variantId: string,
  baseline: boolean,
  complete: boolean,
  counts: EvalCounts,
  trials: readonly EvalTrialState[],
): EvalVariantReport {
  const n = decided(counts);
  const open = undecided(counts);
  const medianDurationMs = median(
    trials.flatMap((t) =>
      (t.status === "finished" || t.status === "timed-out") && t.durationMs !== undefined ? [t.durationMs] : [],
    ),
  );
  return {
    variantId,
    baseline,
    complete,
    counts,
    ...(n > 0 ? { passRate: counts.passed / n } : {}),
    // More trials narrow an interval, so the plain one is kept in as well.
    passRateInterval: around([
      passRateInterval(counts.passed, n),
      passRateInterval(counts.passed, n + open),
      passRateInterval(counts.passed + open, n + open),
    ]),
    ...(medianDurationMs === undefined ? {} : { medianDurationMs }),
    cost: trialCosts(trials),
  };
}

const around = (all: readonly Interval[]): Interval => ({
  low: Math.min(...all.map((i) => i.low)),
  high: Math.max(...all.map((i) => i.high)),
});

const pair = (passes: number, trials: number, basePasses: number, baseTrials: number): CasePair[] =>
  trials > 0 && baseTrials > 0 ? [{ passes, trials, basePasses, baseTrials }] : [];

function compare(
  ids: { variantId: string; baselineId: string },
  cases: readonly { caseId: string; own: EvalCounts; base: EvalCounts }[],
  comparisons: number,
  state: EvalReport["state"],
  complete: boolean,
): EvalComparison {
  const betterCases: string[] = [];
  const worseCases: string[] = [];
  const notCompared: string[] = [];
  for (const { caseId, own, base } of cases) {
    if (decided(own) === 0 || decided(base) === 0) {
      notCompared.push(caseId);
      continue;
    }
    // Whole numbers, so equal rates are equal.
    const moved = own.passed * decided(base) - base.passed * decided(own);
    if (moved > 0) betterCases.push(caseId);
    else if (moved < 0) worseCases.push(caseId);
  }

  const pairs = cases.flatMap(({ own, base }) => pair(own.passed, decided(own), base.passed, decided(base)));
  // The undecided trials all going against the variant, and all going for it.
  const against = cases.flatMap(({ own, base }) =>
    pair(own.passed, decided(own) + undecided(own), base.passed + undecided(base), decided(base) + undecided(base)),
  );
  const inFavour = cases.flatMap(({ own, base }) =>
    pair(own.passed + undecided(own), decided(own) + undecided(own), base.passed, decided(base) + undecided(base)),
  );
  const plain = passRateDifferenceInterval(pairs, comparisons);
  const interval = around([
    plain,
    passRateDifferenceInterval(against, comparisons),
    passRateDifferenceInterval(inFavour, comparisons),
  ]);
  const difference = passRateDifference(pairs);
  const clear = (i: Interval): boolean => i.low > 0 || i.high < 0;

  const notClear: EvalNotClearReason | undefined =
    difference === undefined
      ? "nothing-to-compare"
      : state === "running"
        ? "running"
        : clear(interval)
          ? undefined
          : clear(plain)
            ? "undecided-trials"
            : "within-chance";
  return {
    ...ids,
    complete,
    verdict: notClear !== undefined ? "not-clear" : interval.low > 0 ? "better" : "worse",
    ...(notClear === undefined ? {} : { notClear }),
    ...(difference === undefined ? {} : { difference }),
    interval,
    cases: pairs.length,
    betterCases,
    worseCases,
    notCompared,
  };
}

/** The report of an experiment as its journal stands, whether it ended, was stopped or is still running. */
export function evalReport(experiment: ExperimentState): EvalReport {
  const { suite, trials, ended } = experiment;
  const graders = new Map(suite.cases.map((c) => [c.id, evalGradersFor(suite, c)]));
  const variantIds = suite.variants.map((v) => v.id);
  const baselineId = variantIds[0]!;

  // Every cell of case x variant exists, so a count is never missing, only zero.
  const cells = new Map(suite.cases.map((c) => [c.id, new Map(variantIds.map((id) => [id, noTrials()]))]));
  for (const trial of trials) {
    const { plan, grades } = trial;
    const counts = cells.get(plan.caseId)?.get(plan.variantId);
    if (counts === undefined) throw new Error(`trial ${plan.trialId} is of no case or variant in the suite`);
    const verdict = evalTrialVerdict(trial, graders.get(plan.caseId)!, grades);
    counts.planned++;
    counts[verdict === undefined ? "unfinished" : COUNT_OF[verdict]]++;
  }
  const cell = (caseId: string, variantId: string): EvalCounts => cells.get(caseId)!.get(variantId)!;

  const ofVariant = (id: string): EvalCounts => addCounts(suite.cases.map((c) => cell(c.id, id)));
  const counts = addCounts(variantIds.map(ofVariant));
  const state = ended?.outcome ?? "running";
  const complete = state === "completed" && counts.unfinished === 0;

  return {
    experimentId: experiment.experimentId,
    suiteId: suite.id,
    complete,
    state,
    workspace: suite.workspace,
    repeats: suite.repeats,
    counts,
    variants: variantIds.map((id) =>
      variantReport(
        id,
        id === baselineId,
        complete,
        ofVariant(id),
        trials.filter((t) => t.plan.variantId === id),
      ),
    ),
    comparisons: variantIds.slice(1).map((variantId) =>
      compare(
        { variantId, baselineId },
        suite.cases.map((c) => ({ caseId: c.id, own: cell(c.id, variantId), base: cell(c.id, baselineId) })),
        variantIds.length - 1,
        state,
        complete,
      ),
    ),
    cases: suite.cases.map((c) => ({
      caseId: c.id,
      variants: variantIds.map((variantId) => ({ variantId, counts: cell(c.id, variantId) })),
    })),
    judging: judgeCosts(trials),
    spent: inOrder(experiment.spent),
  };
}

const points = (difference: number): string => {
  const rounded = Math.round(difference * 100);
  return `${rounded > 0 ? "+" : ""}${rounded === 0 ? 0 : rounded}`;
};

/** A comparison in words, the same ones wherever it is shown. It leads with being incomplete when it is. */
export function describeEvalComparison(c: EvalComparison): string {
  const size =
    c.difference === undefined
      ? ""
      : ` Difference ${points(c.difference)} points, 95% interval ${points(c.interval.low)} to ${points(c.interval.high)}, over ${c.cases} ${c.cases === 1 ? "case" : "cases"}.`;
  const answer = {
    better: `${c.variantId} is better than ${c.baselineId} on these cases.`,
    worse: `${c.variantId} is worse than ${c.baselineId} on these cases.`,
    "not-clear": `Not clear whether ${c.variantId} is better or worse than ${c.baselineId}: ${
      {
        running: "the experiment is still running.",
        "nothing-to-compare": "no case has a pass or fail from both.",
        "undecided-trials": "too many trials were not graded or needed a person.",
        "within-chance": "a difference like this could be chance.",
      }[c.notClear ?? "within-chance"]
    }`,
  }[c.verdict];
  return `${c.complete ? "" : "Incomplete experiment. "}${answer}${size}`;
}
