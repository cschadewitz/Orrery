/** What one trial counts as (#2464): the one rule the runner, the report and every screen share. */
import type { EvalGrade, EvalGrader, EvalTrialState, EvalTrialVerdict } from "../model/evals.js";

/**
 * A finished trial fails when any required grader fails, whatever the others could not tell. It
 * passes only when every required grader passed: one that is `ungraded`, or has no grade at all,
 * leaves the trial `ungraded`. So does having no required grader, since nothing then said it passed.
 *
 * A run that did not end in `success` fails the trial too, whatever the grades say, unless a required
 * `outcome` grader is there: then the suite has said what it expected, and that grade decides.
 *
 * An `undefined` status is a trial still waiting or running, which has no verdict.
 */
export function evalTrialVerdict(
  trial: Pick<EvalTrialState, "status" | "outcome">,
  graders: readonly Pick<EvalGrader, "id" | "type" | "required">[],
  grades: readonly Pick<EvalGrade, "graderId" | "verdict">[],
): EvalTrialVerdict | undefined {
  switch (trial.status) {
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
      const expected = graders.some((grader) => grader.required && grader.type === "outcome");
      if (!expected && trial.outcome !== "success") return "fail";
      const given = new Map(grades.map((grade) => [grade.graderId, grade.verdict]));
      const required = graders.filter((grader) => grader.required).map((grader) => given.get(grader.id));
      if (required.includes("fail")) return "fail";
      return required.length > 0 && required.every((verdict) => verdict === "pass") ? "pass" : "ungraded";
    }
  }
}
