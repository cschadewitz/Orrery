/**
 * The eval methods (#2474, #2476, protocol 2.174, 2.175 and 2.177): the reads whenever the daemon has the `evals`
 * flag and a source, the writes only on one that may write. Who is calling is what the guard
 * verified, never a parameter.
 */
import type { z } from "zod";
import type { MutationActor } from "@orrery/core";
import {
  EVALS_CANCEL_METHOD,
  EVALS_CASES_FROM_RUN_METHOD,
  EVALS_EXPERIMENTS_GET_METHOD,
  EVALS_EXPERIMENTS_LIST_METHOD,
  EVALS_PLAN_METHOD,
  EVALS_REGRADE_METHOD,
  EVALS_START_METHOD,
  EVALS_SUITES_CHECK_METHOD,
  EVALS_SUITES_CHOICES_METHOD,
  EVALS_SUITES_GET_METHOD,
  EVALS_SUITES_LIST_METHOD,
  EVALS_SUITES_SAVE_METHOD,
  EVALS_TRIALS_LIST_METHOD,
  EvalsCancelParamsSchema,
  EvalsCasesFromRunParamsSchema,
  EvalsExperimentsGetParamsSchema,
  EvalsExperimentsListParamsSchema,
  EvalsPlanParamsSchema,
  EvalsRegradeParamsSchema,
  EvalsStartParamsSchema,
  EvalsSuitesCheckParamsSchema,
  EvalsSuitesChoicesParamsSchema,
  EvalsSuitesGetParamsSchema,
  EvalsSuitesListParamsSchema,
  EvalsSuitesSaveParamsSchema,
  EvalsTrialsListParamsSchema,
} from "@orrery/protocol";
import type { Principal } from "../auth/principal.js";
import type { MethodTable } from "../methods.js";
import { evalsCaller } from "./access.js";
import type { EvalsService } from "./service.js";
import type { EvalSuitesService } from "./suites.js";

export interface EvalsMethodsSource {
  service: EvalsService;
  /** Writing suites (#2476): only where the daemon has the configuration's files. */
  suites?: EvalSuitesService | undefined;
  /** The principal an actor's credential gives now. */
  current: (actor: MutationActor) => Principal | undefined;
}

export function evalsMethods({ service, suites, current }: EvalsMethodsSource): MethodTable {
  const table: MethodTable = {
    [EVALS_SUITES_LIST_METHOD]: {
      params: EvalsSuitesListParamsSchema,
      handle: (p: z.infer<typeof EvalsSuitesListParamsSchema>, call) => service.suites(p, evalsCaller(call, current)),
    },
    [EVALS_EXPERIMENTS_LIST_METHOD]: {
      params: EvalsExperimentsListParamsSchema,
      handle: (p: z.infer<typeof EvalsExperimentsListParamsSchema>, call) =>
        service.experiments(p, evalsCaller(call, current)),
    },
    [EVALS_EXPERIMENTS_GET_METHOD]: {
      params: EvalsExperimentsGetParamsSchema,
      handle: (p: z.infer<typeof EvalsExperimentsGetParamsSchema>, call) =>
        service.experiment(p.experimentId, evalsCaller(call, current)),
    },
    [EVALS_TRIALS_LIST_METHOD]: {
      params: EvalsTrialsListParamsSchema,
      handle: (p: z.infer<typeof EvalsTrialsListParamsSchema>, call) => service.trials(p, evalsCaller(call, current)),
    },
  };
  if (!service.writable) return table;
  return {
    ...table,
    [EVALS_PLAN_METHOD]: {
      params: EvalsPlanParamsSchema,
      handle: (p: z.infer<typeof EvalsPlanParamsSchema>, call) => service.plan(p.suiteId, evalsCaller(call, current)),
    },
    [EVALS_START_METHOD]: {
      params: EvalsStartParamsSchema,
      handle: (p: z.infer<typeof EvalsStartParamsSchema>, call) => service.begin(p, evalsCaller(call, current)),
    },
    [EVALS_CANCEL_METHOD]: {
      params: EvalsCancelParamsSchema,
      handle: (p: z.infer<typeof EvalsCancelParamsSchema>, call) =>
        service.cancel(p.experimentId, evalsCaller(call, current)),
    },
    [EVALS_REGRADE_METHOD]: {
      params: EvalsRegradeParamsSchema,
      handle: (p: z.infer<typeof EvalsRegradeParamsSchema>, call) => service.regrade(p, evalsCaller(call, current)),
    },
    ...(suites ? editMethods(suites, current) : {}),
  };
}

function editMethods(suites: EvalSuitesService, current: EvalsMethodsSource["current"]): MethodTable {
  return {
    [EVALS_SUITES_GET_METHOD]: {
      params: EvalsSuitesGetParamsSchema,
      handle: (p: z.infer<typeof EvalsSuitesGetParamsSchema>, call) => suites.get(p.file, evalsCaller(call, current)),
    },
    [EVALS_SUITES_CHOICES_METHOD]: {
      params: EvalsSuitesChoicesParamsSchema,
      handle: (_: z.infer<typeof EvalsSuitesChoicesParamsSchema>, call) => suites.choices(evalsCaller(call, current)),
    },
    [EVALS_SUITES_CHECK_METHOD]: {
      params: EvalsSuitesCheckParamsSchema,
      handle: (p: z.infer<typeof EvalsSuitesCheckParamsSchema>, call) => suites.check(p, evalsCaller(call, current)),
    },
    [EVALS_SUITES_SAVE_METHOD]: {
      params: EvalsSuitesSaveParamsSchema,
      handle: (p: z.infer<typeof EvalsSuitesSaveParamsSchema>, call) => suites.save(p, evalsCaller(call, current)),
    },
    [EVALS_CASES_FROM_RUN_METHOD]: {
      params: EvalsCasesFromRunParamsSchema,
      handle: (p: z.infer<typeof EvalsCasesFromRunParamsSchema>, call) =>
        suites.caseFromRun(p, evalsCaller(call, current)),
    },
  };
}
