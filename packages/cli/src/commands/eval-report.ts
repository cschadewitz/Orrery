/**
 * An experiment's report as Markdown, and whether it meets what a CI job asked for (#2473). Both read
 * the report `@orrery/core` makes, so nothing here decides which variant did better.
 */
import {
  describeEvalComparison,
  evalGradersFor,
  evalTrialVerdict,
  type EvalCost,
  type EvalCounts,
  type EvalReport,
  type ExperimentState,
  type RunState,
} from "@orrery/core";
import { inertLine } from "./ui.js";

/** What a caller wants to hold. With neither, only that the experiment is complete. */
export interface EvalGate {
  /** From 0 to 1. */
  minPassRate?: number;
  notWorse?: boolean;
}

export interface EvalGateResult {
  outcome: "met" | "failed" | "not-clear" | "incomplete";
  reasons: string[];
}

/** The exit code of each outcome. 1 is an invalid suite or an error, and 3 a paused run elsewhere. */
export const EVAL_EXIT = { met: 0, failed: 2, "not-clear": 4, incomplete: 5 } as const;

const percent = (rate: number): string => `${Math.round(rate * 1000) / 10}%`;

/** A failure outweighs "not clear", and nothing is judged on an experiment that did not reach its end. */
export function evalGate(report: EvalReport, gate: EvalGate): EvalGateResult {
  if (!report.complete)
    return { outcome: "incomplete", reasons: [`the experiment is ${STATE[report.state]}, so not every trial counts`] };
  const reasons: string[] = [];
  let outcome: EvalGateResult["outcome"] = "met";
  const found = (worse: "failed" | "not-clear", reason: string) => {
    reasons.push(reason);
    if (outcome !== "failed") outcome = worse;
  };
  const { minPassRate } = gate;
  if (minPassRate !== undefined)
    for (const { variantId, counts } of report.variants.length > 1 ? report.variants.slice(1) : report.variants) {
      // Trials with no pass or fail, all going one way or all the other.
      const lowest = counts.passed / counts.planned;
      const highest = (counts.planned - counts.failed) / counts.planned;
      if (highest < minPassRate)
        found("failed", `${variantId} passed ${percent(lowest)} of its trials, under ${percent(minPassRate)}`);
      else if (lowest < minPassRate)
        found(
          "not-clear",
          `${variantId} passed between ${percent(lowest)} and ${percent(highest)}, depending on trials with no pass or fail`,
        );
    }
  if (gate.notWorse)
    for (const comparison of report.comparisons)
      if (comparison.verdict !== "better")
        found(comparison.verdict === "worse" ? "failed" : "not-clear", describeEvalComparison(comparison));
  return { outcome, reasons };
}

const STATE: Record<EvalReport["state"], string> = {
  running: "not finished",
  completed: "completed",
  cancelled: "cancelled",
  "cost-limit": "stopped at its cost limit",
  failed: "failed",
};

/** Text from a run or a file, as a code span: it can be no link, mention or markup where this is pasted. */
const code = (text: string, max = 300): string => `\`${inertLine(text, max).replaceAll("`", "'")}\``;

function table(head: string[], rows: string[][]): string[] {
  const widths = head.map((h, i) => Math.max(3, h.length, ...rows.map((row) => row[i]!.length)));
  const line = (cells: string[]) => `| ${cells.map((c, i) => c.padEnd(widths[i]!)).join(" | ")} |`;
  return [line(head), line(widths.map((w) => "-".repeat(w))), ...rows.map(line)];
}

/** A currency is the agent's own word, and here it stands in a table. */
const money = (costs: EvalCost["costs"]): string =>
  costs.map(({ currency, amount }) => `${amount.toFixed(2)} ${currency.replace(/[^A-Za-z0-9]/g, "?")}`).join(", ");

function costText({ costs, of, known }: EvalCost): string {
  if (of === 0) return "none";
  if (!costs.length) return "not reported";
  return `${known < of ? "at least " : ""}${money(costs)}`;
}

const time = (ms: number | undefined): string =>
  ms === undefined ? "" : ms < 60_000 ? `${Math.round(ms / 100) / 10}s` : `${Math.round(ms / 6000) / 10}m`;

/** The most trials listed one by one; `--json` has them all. */
const LISTED = 50;

const NO_PASS: Record<string, string> = {
  fail: "failed",
  ungraded: "ungraded",
  "needs-person": "needs a person",
  "not-run": "did not run",
};

/** The trials with a verdict other than a pass, in the experiment's order. */
function notPassed({ suite, trials }: ExperimentState) {
  const cases = new Map(suite.cases.map((c) => [c.id, evalGradersFor(suite, c)]));
  return trials.flatMap((trial) => {
    const graders = cases.get(trial.plan.caseId)!;
    const verdict = evalTrialVerdict(trial, graders, trial.grades);
    return verdict === undefined || verdict === "pass" ? [] : [{ trial, verdict, graders }];
  });
}

/** Why a trial's run failed: the step, and its error. */
export interface EvalRunFailure {
  step?: string;
  error: string;
}

/**
 * Why the runs of the trials the report lists failed, by trial. The journal does not say, so each run
 * is read, as anyone may see it. A run that is gone or cannot be read has no entry.
 */
export async function evalRunFailures(
  state: ExperimentState,
  readRun: (runId: string) => Promise<RunState>,
): Promise<Map<string, EvalRunFailure>> {
  const failures = new Map<string, EvalRunFailure>();
  for (const { trial } of notPassed(state).slice(0, LISTED)) {
    const run = trial.runId === undefined ? undefined : await readRun(trial.runId).catch(() => undefined);
    if (run?.run.status !== "failed") continue;
    const step = Object.values(run.steps).findLast((s) => s.status === "failed" && s.error);
    const error = step?.error ?? run.run.error;
    if (error) failures.set(trial.plan.trialId, { ...(step ? { step: step.nodeId } : {}), error: error.message });
  }
  return failures;
}

export function evalMarkdown(
  state: ExperimentState,
  report: EvalReport,
  failures: ReadonlyMap<string, EvalRunFailure> = new Map(),
): string[] {
  const { suite } = state;
  const counts: [string, keyof EvalCounts][] = [
    ["Passed", "passed"],
    ["Failed", "failed"],
    ["Ungraded", "ungraded"],
    ["Needs a person", "needsPerson"],
    ["Did not run", "notRun"],
    ["Unfinished", "unfinished"],
  ];
  const lines = [
    `# Eval: ${suite.id}`,
    "",
    ...(suite.name === undefined ? [] : [code(suite.name, 120), ""]),
    `Experiment \`${state.experimentId}\`, ${STATE[report.state]}${state.ended?.reason ? `: ${code(state.ended.reason)}` : ""}.`,
    ...(report.complete ? [] : ["", "**Incomplete: these numbers cover only the trials that ran.**"]),
    ...(report.workspace === "shared"
      ? ["", "Trials shared one workspace and may have affected each other, so no variant is called better or worse."]
      : []),
    "",
    ...table(
      ["Variant", "Pass rate", "95% interval", ...counts.map(([name]) => name), "Median time", "Reported cost"],
      report.variants.map((v) => [
        v.variantId + (v.baseline && report.variants.length > 1 ? " (baseline)" : ""),
        v.passRate === undefined ? "none" : percent(v.passRate),
        v.passRateInterval ? `${percent(v.passRateInterval.low)} to ${percent(v.passRateInterval.high)}` : "none",
        ...counts.map(([, key]) => String(v.counts[key])),
        time(v.medianDurationMs) || "none",
        costText(v.cost),
      ]),
    ),
    "",
    ...report.comparisons.flatMap((c) => [`- ${describeEvalComparison(c)}`]),
    ...(report.comparisons.length ? [""] : []),
    "## Cases",
    "",
    "Trials passed, of those planned.",
    "",
    ...table(
      ["Case", ...report.variants.map((v) => v.variantId)],
      report.cases.map((c) => [c.caseId, ...c.variants.map((v) => `${v.counts.passed}/${v.counts.planned}`)]),
    ),
    "",
    `Judges' reported cost: ${costText(report.judging)}. Reported in all, repeated attempts and grading included: ${money(report.spent) || "nothing"}. These are the agents' own estimates.`,
  ];
  const open = notPassed(state);
  if (!open.length) return lines;
  lines.push("", "## Trials that did not pass", "");
  for (const { trial, verdict, graders } of open.slice(0, LISTED)) {
    const required = new Set(graders.flatMap((g) => (g.required ? [g.id] : [])));
    const failure = failures.get(trial.plan.trialId);
    const why = [
      ...(trial.reason ? [code(trial.reason)] : []),
      ...(trial.outcome !== undefined && trial.outcome !== "success" ? [`its run ended in ${trial.outcome}`] : []),
      ...(failure
        ? [`${failure.step === undefined ? "" : `step ${code(failure.step, 80)}: `}${code(failure.error)}`]
        : []),
      ...trial.grades
        .filter((g) => required.has(g.graderId) && g.verdict !== "pass")
        .map(
          (g) =>
            `${g.graderId} ${g.verdict === "fail" ? "failed" : "could not tell"}${g.reason ? `: ${code(g.reason)}` : ""}`,
        ),
    ];
    lines.push(
      `- ${trial.plan.trialId} ${NO_PASS[verdict]}${trial.runId ? ` (run \`${trial.runId}\`)` : ""}${why.length ? `: ${why.join("; ")}` : ""}`,
    );
  }
  if (open.length > LISTED) lines.push(`- and ${open.length - LISTED} more, in \`orrery eval show --json\``);
  return lines;
}
