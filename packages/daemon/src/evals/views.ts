/** What the `evals.*` methods answer (#2474), made from core's suites, states and report. */
import {
  describeEvalComparison,
  evalGradersFor,
  evalReport,
  evalSuiteRevision,
  evalTrialCount,
  evalTrialVerdict,
  passRateDifferenceInterval,
  type EvalSuite,
  type EvalSuiteFile,
  type EvalTrialState,
  type EvalTrialVerdict,
  type ExperimentState,
  type ValidationIssue,
  type ValidationResult,
} from "@orrery/core";
import {
  EVALS_PROBLEMS_MAX,
  type EvalCountsView,
  type EvalExperimentSummaryView,
  type EvalHeldReason,
  type EvalReportView,
  type EvalSuiteView,
  type EvalTrialView,
  type EvalsExperimentsGetResult,
} from "@orrery/protocol";
import { basename } from "node:path";

const problems = (issues: readonly ValidationIssue[]) =>
  issues.slice(0, EVALS_PROBLEMS_MAX).map(({ path, message }) => ({ path, message }));
const omitted = (issues: readonly ValidationIssue[]) => Math.max(0, issues.length - EVALS_PROBLEMS_MAX);

export function suiteView(found: EvalSuiteFile, check: (suite: EvalSuite) => ValidationResult): EvalSuiteView {
  const file = basename(found.file);
  if (!("suite" in found)) {
    const issues = found.error.details?.["issues"];
    const errors = Array.isArray(issues) ? (issues as ValidationIssue[]) : [{ path: "", message: found.error.message }];
    return { file, problems: problems(errors), warnings: [], omittedProblems: omitted(errors) };
  }
  const { suite } = found;
  const { errors, warnings } = check(suite);
  return {
    file,
    suite: {
      id: suite.id,
      ...(suite.name !== undefined ? { name: suite.name } : {}),
      ...(suite.description !== undefined ? { description: suite.description } : {}),
      revision: evalSuiteRevision(suite),
      target: suite.target,
      cases: suite.cases.length,
      variants: suite.variants.map((v) => v.id),
      repeats: suite.repeats,
      trials: evalTrialCount(suite),
      workspace: suite.workspace,
    },
    problems: problems(errors),
    warnings: problems(warnings),
    omittedProblems: omitted(errors) + omitted(warnings),
  };
}

const COUNT_OF: Record<EvalTrialVerdict, Exclude<keyof EvalCountsView, "planned" | "unfinished">> = {
  pass: "passed",
  fail: "failed",
  ungraded: "ungraded",
  "needs-person": "needsPerson",
  "not-run": "notRun",
};

type Verdicts = (trial: EvalTrialState) => EvalTrialVerdict | undefined;

export function verdictsOf({ suite }: ExperimentState): Verdicts {
  const graders = new Map(suite.cases.map((c) => [c.id, evalGradersFor(suite, c)]));
  return (trial) => evalTrialVerdict(trial, graders.get(trial.plan.caseId) ?? [], trial.grades);
}

/** The report's own counts, without the intervals a list has no use for. */
function countsOf(state: ExperimentState): EvalCountsView {
  const counts: EvalCountsView = {
    planned: state.trials.length,
    passed: 0,
    failed: 0,
    ungraded: 0,
    needsPerson: 0,
    notRun: 0,
    unfinished: 0,
  };
  const verdictOf = verdictsOf(state);
  for (const trial of state.trials) {
    const verdict = verdictOf(trial);
    counts[verdict === undefined ? "unfinished" : COUNT_OF[verdict]]++;
  }
  return counts;
}

/** What the daemon knows of an experiment besides its journal. */
export interface ExperimentActivity {
  held?: EvalHeldReason | undefined;
  cancelling?: boolean | undefined;
  regrading?: EvalExperimentSummaryView["regrading"];
}

export function summaryView(
  state: ExperimentState,
  startedBy: string | undefined,
  activity: ExperimentActivity,
): EvalExperimentSummaryView {
  const { suite, ended } = state;
  return {
    experimentId: state.experimentId,
    suiteId: suite.id,
    ...(suite.name !== undefined ? { suiteName: suite.name } : {}),
    suiteRevision: state.pins.suiteRevision,
    createdAt: state.createdAt,
    ...(startedBy !== undefined ? { startedBy } : {}),
    state: ended?.outcome ?? "running",
    ...(!ended && activity.held ? { held: activity.held } : {}),
    ...(!ended && activity.cancelling ? { cancelling: true as const } : {}),
    ...(ended ? { endedAt: ended.at } : {}),
    ...(ended?.reason !== undefined ? { reason: ended.reason } : {}),
    counts: countsOf(state),
    ...(activity.regrading ? { regrading: activity.regrading } : {}),
  };
}

export const variantViews = (
  suite: EvalSuite,
  workflows: ExperimentState["pins"]["workflows"],
): EvalsExperimentsGetResult["experiment"]["variants"] =>
  suite.variants.flatMap(({ id, description }) => {
    const workflow = workflows[id];
    return workflow
      ? [{ variantId: id, ...(description !== undefined ? { description } : {}), workflow: { ...workflow } }]
      : [];
  });

export function reportView(state: ExperimentState): EvalReportView {
  const report = evalReport(state);
  return { ...report, comparisons: report.comparisons.map((c) => ({ ...c, text: describeEvalComparison(c) })) };
}

export function trialView(
  { suite }: ExperimentState,
  trial: EvalTrialState,
  verdict: EvalTrialVerdict | undefined,
  /** Whether the caller may read artifacts, which a grade's reason may quote. */
  reasons: boolean,
): EvalTrialView {
  const { plan, grades, ...rest } = trial;
  const c = suite.cases.find((one) => one.id === plan.caseId);
  const required = new Map((c ? evalGradersFor(suite, c) : []).map((g) => [g.id, g.required]));
  return {
    ...plan,
    ...rest,
    ...(verdict !== undefined ? { verdict } : {}),
    grades: grades.map(({ reason, ...grade }) => ({
      ...grade,
      ...(reasons ? { reason } : {}),
      required: required.get(grade.graderId) ?? false,
    })),
  };
}

/** Whether the clearest result there could be, one variant always passing and one never, would be told apart. */
export function canCompare({ workspace, variants, cases, repeats }: EvalSuite): boolean {
  if (workspace === "shared" || variants.length < 2) return false;
  const clearest = cases.map(() => ({ passes: repeats, trials: repeats, basePasses: 0, baseTrials: repeats }));
  return passRateDifferenceInterval(clearest, variants.length - 1).low > 0;
}
