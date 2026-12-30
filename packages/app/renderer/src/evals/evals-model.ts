/**
 * The Evals surface's words and arithmetic (#2475): what an experiment's state is called, how a
 * cell of cases by versions reads, what a cost line may claim, and what a refused call says. Plain
 * functions over the protocol's own shapes, so each has a plain test.
 *
 * Two rules hold everywhere here. A number is one the daemon counted: nothing is estimated, and
 * there is no time remaining. And a count that is neither a pass nor a fail is said beside the
 * passes, never folded into either. Whether one version is better than another is the report's
 * sentence (`comparisons[].text`), drawn as it came and never worked out again here.
 */
import type { EvalComparisonMark, EvalExperimentMark, EvalVerdictMark } from "@orrery/design";
import type {
  EvalCountsView,
  EvalExperimentSummaryView,
  EvalHeldReason,
  EvalReportView,
  EvalSuiteView,
  EvalTrialView,
  EvalsPlanResult,
  ProtocolError,
} from "@orrery/protocol";
import { costText } from "../runs/board/board-model.js";
import { NBSP, counted, formatDuration, unit } from "../ui/index.js";

export type EvalCost = EvalReportView["judging"];
export type EvalTarget = EvalsPlanResult["target"];

/** What a person calls the suite: its name, or its id where it gives none. */
export const suiteTitle = (suite: { suiteId: string; suiteName?: string | undefined }): string =>
  suite.suiteName ?? suite.suiteId;

/** What a suite tests, in a line: a workflow, or a prompt given to an agent. */
export function targetWords(target: EvalTarget): string {
  if ("workflow" in target) {
    return `Tests workflow ${target.workflow}${target.version === undefined ? "" : ` at version ${target.version}`}`;
  }
  const { template, agent } = target;
  const given = typeof agent === "string" ? agent : "role" in agent ? `the ${agent.role} role` : agent.id;
  return `Tests prompt ${template}, given to ${given}`;
}

/** Whether the versions run a workflow a person knows. A prompt is run in one Orrery makes for it,
    under an id that says nothing. */
export const namesWorkflows = (target: EvalTarget): boolean => "workflow" in target;

/** Whether a suite can be started as it stands. `evals.plan` still checks more than the list does. */
export const canStart = (view: EvalSuiteView): boolean => view.suite !== undefined && view.problems.length === 0;

// ------------------------------------------------------------- an experiment

/** The mark an experiment wears. One nobody is running says held, not running. */
export const experimentMark = (experiment: Pick<EvalExperimentSummaryView, "state" | "held">): EvalExperimentMark =>
  experiment.state === "running" && experiment.held !== undefined ? "held" : experiment.state;

const HELD: Readonly<Record<EvalHeldReason, string>> = {
  "starter-credential":
    "It is waiting because this daemon can no longer act for the person who started it. If it was started from the command line, continue it there.",
  "another-process": "Another Orrery process is running it. Its results appear here as they are recorded.",
  maintenance: "It is waiting because the daemon takes no new work until its update is done.",
  "read-only": "It is waiting because this daemon only reads the workspace.",
  stopped: "It has stopped, and goes on only when someone continues it.",
};

/** What stands under an experiment's state: why it is not running, or what is happening to it. */
export function experimentNotes(experiment: EvalExperimentSummaryView): readonly string[] {
  const { regrading } = experiment;
  return [
    ...(experiment.cancelling ? ["It is being cancelled. Trials still running are being stopped."] : []),
    ...(experiment.held === undefined ? [] : [HELD[experiment.held]]),
    ...(experiment.reason === undefined ? [] : [experiment.reason]),
    ...(regrading === undefined
      ? []
      : [
          regrading.state === "running"
            ? `Grading again: ${counted(regrading.left, "trial")} left. The results change as it goes.`
            : `Grading again stopped with ${counted(regrading.left, "trial")} left. Those keep their earlier grades.`,
        ]),
  ];
}

/** How far it has got, from the trials recorded. Never a time: nobody knows one. */
export function progressWords(counts: EvalCountsView): string {
  const done = counts.planned - counts.unfinished;
  return `${unit(done, "of")}${NBSP}${counted(counts.planned, "trial")} finished`;
}

// -------------------------------------------------------------------- counts

/** The counts that are not passes, each with its word, in a fixed order. Zeroes are left out. */
export function otherCounts(counts: EvalCountsView): readonly string[] {
  return [
    ...(counts.failed > 0 ? [unit(counts.failed, "failed")] : []),
    ...undecidedCounts(counts),
    ...(counts.unfinished > 0 ? [unit(counts.unfinished, "not finished")] : []),
  ];
}

/** The trials that ended with neither a pass nor a fail. */
export function undecidedCounts(counts: EvalCountsView): readonly string[] {
  return [
    ...(counts.ungraded > 0 ? [unit(counts.ungraded, "ungraded")] : []),
    ...(counts.needsPerson > 0 ? [unit(counts.needsPerson, "needed a person")] : []),
    ...(counts.notRun > 0 ? [unit(counts.notRun, "did not run")] : []),
  ];
}

export const passedWords = (counts: EvalCountsView): string =>
  `${unit(counts.passed, "of")}${NBSP}${unit(counts.planned, "passed")}`;

/**
 * The mark on a cell: the verdict every one of its trials shares, and none where they differ. A
 * cell with three passes of five is not a pass and not a fail, so it wears neither mark.
 */
export function cellMark(counts: EvalCountsView): EvalVerdictMark | undefined {
  const marks: readonly (readonly [EvalVerdictMark, number])[] = [
    ["pass", counts.passed],
    ["fail", counts.failed],
    ["ungraded", counts.ungraded],
    ["needs-person", counts.needsPerson],
    ["not-run", counts.notRun],
    ["unfinished", counts.unfinished],
  ];
  return marks.find(([, count]) => count > 0 && count === counts.planned)?.[0];
}

/** A cell as a screen reader hears it: which case, which version, then every count in words. */
export const cellWords = (caseId: string, variantId: string, counts: EvalCountsView): string =>
  [`${caseId}, ${variantId}: ${passedWords(counts)}`, ...otherCounts(counts)].join(", ");

const percent = (rate: number): string => `${Math.round(rate * 100)}%`;

/** `60% (23% to 88%)`: the rate and its 95% interval, or nothing where no trial decided. */
export function passRateWords(variant: EvalReportView["variants"][number]): string | undefined {
  if (variant.passRate === undefined) return undefined;
  const range = variant.passRateInterval;
  return range === undefined
    ? percent(variant.passRate)
    : `${percent(variant.passRate)} (${percent(range.low)} to ${percent(range.high)})`;
}

// --------------------------------------------------------------------- costs

/**
 * What agents said they spent. "Not reported" is not zero, and a sum that leaves something out
 * says so: `known` of the `of` that ran gave a whole cost.
 */
export function costWords(cost: EvalCost, noun = "trial"): string | undefined {
  if (cost.of === 0) return undefined;
  const missing = cost.of - cost.known;
  if (cost.costs.length === 0) return missing === 0 ? "nothing" : "not reported";
  const sum = cost.costs.map(costText).join(" + ");
  return missing === 0 ? sum : `${sum}, not known for ${missing} of ${counted(cost.of, noun)}`;
}

/** What the whole experiment's agents reported. Silence is said to be silence, never nothing spent. */
export function spentWords(report: Pick<EvalReportView, "spent" | "variants">): string {
  const of = report.variants.reduce((sum, { cost }) => sum + cost.of, 0);
  const missing = report.variants.reduce((sum, { cost }) => sum + cost.of - cost.known, 0);
  if (report.spent.length === 0) {
    if (of === 0) return "no cost reported yet";
    return missing === 0 ? "agents reported no cost" : "cost not reported, which does not mean zero";
  }
  const sum = report.spent.map(costText).join(" + ");
  return `agents reported spending ${sum}${missing > 0 ? `, not known for ${counted(missing, "trial")}` : ""}`;
}

/** One trial's own cost, by the same rule. */
export function trialCostWords(usage: EvalTrialView["usage"]): string {
  if (usage === undefined || (usage.costs.length === 0 && !usage.costComplete)) return "Cost not reported";
  if (usage.costs.length === 0) return "No cost";
  const sum = usage.costs.map(costText).join(" + ");
  return usage.costComplete ? `${sum} reported` : `${sum} reported, not all of it known`;
}

// -------------------------------------------------------------------- trials

export const trialMark = (trial: Pick<EvalTrialView, "verdict">): EvalVerdictMark => trial.verdict ?? "unfinished";

const ENDED: Readonly<Record<NonNullable<EvalTrialView["status"]>, string>> = {
  finished: "Finished",
  "timed-out": "Stopped at its time limit",
  "needs-person": "Stopped at a question the suite does not answer",
  "not-run": "Never ran properly",
  cancelled: "Stopped with the experiment",
  unknown: "Orrery stopped while starting it, so nobody knows whether it ran",
};

/** How a trial stopped, which is apart from what it was graded. */
export function trialEndWords(trial: EvalTrialView): string {
  if (trial.status === undefined) return trial.startedAt === undefined ? "Not started" : "Running";
  if (trial.status === "finished" && trial.outcome !== undefined && trial.outcome !== "success") {
    return trial.outcome === "failure" ? "Its run ended in failure" : "Its run was cancelled";
  }
  return ENDED[trial.status];
}

/** The grader ids both sides have, then those only one has: the rows of a comparison. */
export function graderRows(left: EvalTrialView | undefined, right: EvalTrialView | undefined): readonly string[] {
  return [...new Set([...(left?.grades ?? []), ...(right?.grades ?? [])].map((grade) => grade.graderId))];
}

/** Which trial to put beside this one first: the same repeat of the next version, or another repeat. */
export function besideTrial(variants: readonly string[], repeats: number, trial: TrialRef): TrialRef | undefined {
  const other = variants.find((id) => id !== trial.variantId);
  if (other !== undefined) return { variantId: other, repeat: trial.repeat };
  if (repeats < 2) return undefined;
  return { variantId: trial.variantId, repeat: trial.repeat === 1 ? 2 : 1 };
}

/** One trial of a case the reader already has: its version and its repeat, from 1. */
export interface TrialRef {
  variantId: string;
  repeat: number;
}

// --------------------------------------------------------------------- plans

/** `24 trials: 4 cases × 2 versions × 3 repeats`. */
export const trialsWords = (of: { cases: number; variants: number; repeats: number; trials: number }): string =>
  `${counted(of.trials, "trial")}: ${counted(of.cases, "case")} × ${counted(of.variants, "version")} × ${counted(of.repeats, "repeat")}`;

export interface LimitLine {
  name: string;
  value: string;
}

/** What bounds an experiment, each limit with what it does not do. */
export function limitLines(limits: EvalsPlanResult["limits"], workspace: "isolated" | "shared"): readonly LimitLine[] {
  return [
    {
      name: "At once",
      value: workspace === "shared" ? "1 trial, because they share a workspace" : counted(limits.concurrency, "trial"),
    },
    {
      name: "Time for each trial",
      value: `${formatDuration(limits.trialTimeoutMs)}. One still running then is stopped and counts as failed.`,
    },
    {
      name: "Cost",
      value:
        limits.maxCostUsd === undefined
          ? "No limit. Nothing stops this experiment for what it spends."
          : `No new trial starts once agents have reported $${limits.maxCostUsd.toFixed(2)}. Trials already running go on, and an agent that reports no cost is not counted.`,
    },
    {
      name: "Workspace",
      value: workspace === "isolated" ? "Each trial has its own checkout." : "All trials share this workspace.",
    },
  ];
}

/** Why no version could come out better, said before anything is spent on finding out. */
export function cannotCompare(
  plan: Pick<EvalsPlanResult, "canCompare" | "variants" | "workspace">,
): string | undefined {
  if (plan.canCompare) return undefined;
  if (plan.variants.length < 2)
    return "There is one version, so this shows how often it passes and compares it with nothing.";
  if (plan.workspace === "shared") {
    return "This cannot show that one version is better: the trials share a workspace, so one may affect the next.";
  }
  return "This cannot show that one version is better: there are too few trials to tell a difference from chance.";
}

// ----------------------------------------------------------------- comparisons

export const COMPARISON_MARK: Readonly<Record<EvalReportView["comparisons"][number]["verdict"], EvalComparisonMark>> = {
  better: "better",
  worse: "worse",
  "not-clear": "not-clear",
};

// ------------------------------------------------------------------ refusals

/** The daemon has no such experiment, rather than failing to read one. */
export const isMissingExperiment = (error: ProtocolError): boolean =>
  error.code === "EXPERIMENT_INVALID" && (error.details as { reason?: unknown } | undefined)?.reason === "missing";

/**
 * The answers that prove an act did nothing: the app's own fence and credential checks, and the
 * refusals the daemon makes before it writes anything. Any other error is no proof. The answer may
 * have been lost after the daemon acted, or the daemon may have failed after it wrote, and a code
 * this app does not know is read the same way, because saying "nothing happened" is the costly mistake.
 */
const SETTLES: ReadonlySet<string> = new Set([
  "CONNECTION_STALE",
  "AUTH_REQUIRED",
  "AUTH_INVALID",
  "AUTH_FORBIDDEN",
  "METHOD_NOT_FOUND",
  "EVAL_INVALID",
  "REVISION_STALE",
  "RUN_LEASED_ELSEWHERE",
]);
export const settlesAct = (error: ProtocolError): boolean => SETTLES.has(error.code) || isMissingExperiment(error);

/** What an act that did not answer with success says: that it was not done, or that nobody knows. */
export const failedActWords = (words: { not: string; unknown: string }, error: ProtocolError): string =>
  settlesAct(error) ? refusalWords(words.not, error) : `${words.unknown}: ${error.message}`;

/** What a refused start, continue or cancel says, led by what did not happen. */
export function refusalWords(lead: string, error: ProtocolError): string {
  if (error.code === "CONNECTION_STALE") {
    return `${lead}: the connection to the daemon changed since this was shown. Look again and repeat it if it still applies.`;
  }
  if (error.code === "AUTH_FORBIDDEN") return `${lead}: your access to this daemon does not include it.`;
  return `${lead}: ${error.message}`;
}

/** The problems a refusal carries, for the list under its sentence. */
export function refusalIssues(error: ProtocolError): readonly { path: string; message: string }[] {
  const issues = (error.details as { issues?: unknown } | undefined)?.issues;
  if (!Array.isArray(issues)) return [];
  return issues.flatMap((issue: unknown) => {
    const { path, message } = (issue ?? {}) as { path?: unknown; message?: unknown };
    return typeof message === "string" ? [{ path: typeof path === "string" ? path : "", message }] : [];
  });
}
