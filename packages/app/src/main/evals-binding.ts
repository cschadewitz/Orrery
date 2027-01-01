/**
 * Evals (#2475, incubating flag `evals`) bound to the connection they were shown under
 * (`bound-calls.ts`). Starting and cancelling an experiment are a person's acts and cost money, so
 * each carries the binding of the plan or the experiment it was shown on: one from a screen read
 * under another daemon or an earlier grant is refused before any client is touched.
 */
import type {
  EvalsCancelParams,
  EvalsCancelResult,
  EvalsExperimentsGetParams,
  EvalsExperimentsGetResult,
  EvalsExperimentsListParams,
  EvalsExperimentsListResult,
  EvalsPlanParams,
  EvalsPlanResult,
  EvalsStartParams,
  EvalsStartResult,
  EvalsSuitesListParams,
  EvalsSuitesListResult,
  EvalsTrialsListParams,
  EvalsTrialsListResult,
} from "@orrery/protocol";
import type { DaemonClient } from "../client/daemon-client.js";
import { boundCalls, type BoundCallsDeps } from "./bound-calls.js";

export type EvalsClient = Pick<
  DaemonClient,
  | "evalsSuitesList"
  | "evalsExperimentsList"
  | "evalsExperimentsGet"
  | "evalsTrialsList"
  | "evalsPlan"
  | "evalsStart"
  | "evalsCancel"
>;

export function evalsBindingHandlers(deps: BoundCallsDeps<EvalsClient>) {
  const { read, act } = boundCalls(deps);
  return {
    suites: read<EvalsSuitesListParams, EvalsSuitesListResult>((client, params) => client.evalsSuitesList(params)),
    experiments: read<EvalsExperimentsListParams, EvalsExperimentsListResult>((client, params) =>
      client.evalsExperimentsList(params),
    ),
    experiment: read<EvalsExperimentsGetParams, EvalsExperimentsGetResult>((client, params) =>
      client.evalsExperimentsGet(params),
    ),
    trials: read<EvalsTrialsListParams, EvalsTrialsListResult>((client, params) => client.evalsTrialsList(params)),
    /** Changes nothing: it says what a start would run, with the binding the start sends back. */
    plan: read<EvalsPlanParams, EvalsPlanResult>((client, params) => client.evalsPlan(params)),
    start: act<EvalsStartParams, EvalsStartResult>((client, params) => client.evalsStart(params)),
    cancel: act<EvalsCancelParams, EvalsCancelResult>((client, params) => client.evalsCancel(params)),
  };
}
