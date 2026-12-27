/** What an experiment will run (#2464): pure, so what a person is shown and what is run are one list. */
import type { EvalCase, EvalGrader, EvalSuite, EvalTrialPlan } from "../model/evals.js";

export const evalTrialId = (caseId: string, variantId: string, repeat: number): string =>
  `${caseId}.${variantId}.${repeat}`;

/** How many trials a suite plans, without planning them. */
export const evalTrialCount = (suite: Pick<EvalSuite, "cases" | "variants" | "repeats">): number =>
  suite.cases.length * suite.variants.length * suite.repeats;

/**
 * Every trial, in the order they start. One repeat of everything comes before the next, so an
 * experiment that is stopped early has compared the variants evenly. Within a case the variants
 * run side by side, and which goes first rotates, so none always meets a fresher provider.
 */
export function planEvalTrials(suite: Pick<EvalSuite, "cases" | "variants" | "repeats">): EvalTrialPlan[] {
  const trials: EvalTrialPlan[] = [];
  const { cases, variants } = suite;
  for (let repeat = 1; repeat <= suite.repeats; repeat++)
    cases.forEach((c, caseIndex) => {
      for (let i = 0; i < variants.length; i++) {
        const variant = variants[(i + caseIndex + repeat - 1) % variants.length]!;
        trials.push({ trialId: evalTrialId(c.id, variant.id, repeat), caseId: c.id, variantId: variant.id, repeat });
      }
    });
  return trials;
}

/** The graders a case's trials get: the suite's, then its own. */
export const evalGradersFor = (suite: Pick<EvalSuite, "graders">, c: Pick<EvalCase, "graders">): EvalGrader[] => [
  ...suite.graders,
  ...c.graders,
];

/** The gate answers a case's trials get: its own replace the suite's for the same node. */
export const evalAnswersFor = (
  suite: Pick<EvalSuite, "answers">,
  c: Pick<EvalCase, "answers">,
): Record<string, string> => ({ ...suite.answers, ...c.answers });
