/** A two-trial experiment, for the tests of its journal (#2466) and of what a backup holds. */
import { EvalSuiteSchema, planEvalTrials, type EvalEventInput, type FeatureContext } from "@orrery/core";

export const EVALS_ON: FeatureContext = { env: { ORRERY_INCUBATING: "evals" } };
export const EXPERIMENT = "exp_01JF0000000000000000000000";
export const TRIALS = ["one.baseline.1", "one.baseline.2"] as const;

const digest = `sha256:${"a".repeat(64)}`;
const suite = EvalSuiteSchema.parse({
  id: "greets",
  name: "Grüße",
  target: { workflow: "hello" },
  cases: [{ id: "one", vars: { to: "Zoë" } }],
  repeats: 2,
  graders: [{ id: "done", type: "outcome" }],
});

export const created: EvalEventInput = {
  type: "experiment.created",
  suite,
  pins: { suiteRevision: digest, workflows: { baseline: { id: "hello", version: "1", revision: digest } } },
  trials: planEvalTrials(suite),
};
export const started = (trialId: string, runId: string): EvalEventInput => ({
  type: "trial.started",
  trialId,
  attempt: 1,
  runId,
});
export const finished = (trialId: string): EvalEventInput => ({
  type: "trial.finished",
  trialId,
  attempt: 1,
  status: "finished",
  outcome: "success",
  usage: { turns: 2, costs: [{ currency: "USD", amount: 0.25 }], costComplete: true },
});
export const graded = (trialId: string, round = 1): EvalEventInput => ({
  type: "trial.graded",
  trialId,
  attempt: 1,
  round,
  grades: [{ graderId: "done", verdict: "pass", reason: "the run succeeded" }],
});
