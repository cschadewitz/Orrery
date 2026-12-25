/** What one trial counts as (#2464): the one rule the runner, the report and every screen share. */
import type { EvalGrade, EvalGrader, EvalTrialStatus, EvalTrialVerdict } from "../model/evals.js";

/**
 * A finished trial fails when any required grader fails, whatever the others could not tell. It
 * passes only when every required grader passed: one that is `ungraded`, or has no grade at all,
 * leaves the trial `ungraded`. So does having no required grader, since nothing then said it passed.
 *
 * `undefined` status is a trial still waiting or running, which has no verdict.
 */
export function evalTrialVerdict(
  status: EvalTrialStatus | undefined,
  graders: readonly Pick<EvalGrader, "id" | "required">[],
  grades: readonly Pick<EvalGrade, "graderId" | "verdict">[],
): EvalTrialVerdict | undefined {
  switch (status) {
    case undefined:
      return undefined;
    case "timed-out":
      return "fail";
    case "needs-person":
      return "needs-person";
    case "not-run":
    case "cancelled":
    case "unknown":
      return "not-run";
    case "finished": {
      const given = new Map(grades.map((grade) => [grade.graderId, grade.verdict]));
      const required = graders.filter((grader) => grader.required).map((grader) => given.get(grader.id));
      if (required.includes("fail")) return "fail";
      return required.length > 0 && required.every((verdict) => verdict === "pass") ? "pass" : "ungraded";
    }
  }
}
