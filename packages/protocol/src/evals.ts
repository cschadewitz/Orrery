/**
 * Evals over the daemon (#2474, protocol 2.174 to 2.176; incubating flag `evals`). Design:
 * docs/adr/0017-evals.md.
 *
 * Reads (2.174, `runs.read`):
 * - `evals.suites.list`: the suites in the workspace's `evals/`, each with what is wrong with it.
 * - `evals.experiments.list`: experiments, newest first. `evals.experiments.get`: one, with its
 *   report. `evals.trials.list`: its trials, in the order they were planned.
 *
 * Writes (2.175), absent on a `--read-only` daemon. `evals.cancel` needs `runs.control` and the
 * others `runs.start`. They are a person's: a coordinator, a hook, or a credential that sees only
 * the runs it started (a bot, a trigger, another daemon) is refused whatever it holds.
 * - `evals.plan`: check a suite and say exactly what starting it would run, and which model judges
 *   would be sent what. It also names the experiment the start would make.
 * - `evals.start`: start that, or nothing. It repeats what the person was shown, and is refused with
 *   `REVISION_STALE` if any of it has changed. Sent again, it answers the experiment it already made.
 * - `evals.cancel`, `evals.regrade`.
 *
 * Notification (2.176): `evals.changed` (subscriptions.ts).
 *
 * The daemon runs experiments, not the connection: they go on when the app closes, and are picked up
 * when the daemon starts again. One it cannot continue just now is `held`, with the reason.
 *
 * A caller sees a suite or an experiment only when its scope has every workflow it runs. One it may
 * not see answers as one that does not exist.
 */
import { z } from "zod";
// The node-free subpath, not the package root: the renderer bundles this package. See runs.ts.
import {
  EVAL_LIMITS,
  EvalGradeSchema,
  EvalIdSchema,
  EvalSuiteLimitsSchema,
  EvalTargetSchema,
  EvalTrialIdSchema,
  EvalTrialOutcomeSchema,
  EvalTrialPlanSchema,
  EvalTrialStatusSchema,
  EvalUsageSchema,
  ExperimentIdSchema,
} from "@orrery/core/schemas";

export const EVALS_SUITES_LIST_METHOD = "evals.suites.list";
export const EVALS_EXPERIMENTS_LIST_METHOD = "evals.experiments.list";
export const EVALS_EXPERIMENTS_GET_METHOD = "evals.experiments.get";
export const EVALS_TRIALS_LIST_METHOD = "evals.trials.list";
export const EVALS_READ_METHODS = [
  EVALS_SUITES_LIST_METHOD,
  EVALS_EXPERIMENTS_LIST_METHOD,
  EVALS_EXPERIMENTS_GET_METHOD,
  EVALS_TRIALS_LIST_METHOD,
] as const;

export const EVALS_PLAN_METHOD = "evals.plan";
export const EVALS_START_METHOD = "evals.start";
export const EVALS_CANCEL_METHOD = "evals.cancel";
export const EVALS_REGRADE_METHOD = "evals.regrade";
export const EVALS_WRITE_METHODS = [
  EVALS_PLAN_METHOD,
  EVALS_START_METHOD,
  EVALS_CANCEL_METHOD,
  EVALS_REGRADE_METHOD,
] as const;

/** The most a page of suites or trials encodes to, as UTF-8 JSON. A page always has one row at least. */
export const EVALS_PAGE_MAX_BYTES = 256 * 1024;
export const EVALS_SUITES_LIMIT_DEFAULT = 50;
export const EVALS_SUITES_LIMIT_MAX = 100;
export const EVALS_EXPERIMENTS_LIMIT_DEFAULT = 20;
export const EVALS_EXPERIMENTS_LIMIT_MAX = 50;
export const EVALS_TRIALS_LIMIT_DEFAULT = 50;
export const EVALS_TRIALS_LIMIT_MAX = 200;
/** Problems, and again warnings, shown for one suite. `omittedProblems` counts the rest. */
export const EVALS_PROBLEMS_MAX = 50;

const Count = z.number().int().nonnegative();
const Digest = z.string().regex(/^sha256:[0-9a-f]{64}$/);
const Cursor = z.string().min(1).max(500);
const limit = (most: number) => z.number().int().positive().max(most).optional();

// ------------------------------------------------------------------- suites

/** One thing wrong with a suite: where in the file, and what. */
export const EvalProblemViewSchema = z.object({ path: z.string(), message: z.string() }).strict();
export type EvalProblemView = z.infer<typeof EvalProblemViewSchema>;

export const EvalSuiteViewSchema = z
  .object({
    /** The file's name in `evals/`. */
    file: z.string().min(1),
    /** What is in the file. Absent when it cannot be read as a suite; `problems` says why. */
    suite: z
      .object({
        id: EvalIdSchema,
        name: z.string().optional(),
        description: z.string().optional(),
        /** The same for a file whose comments or layout changed. */
        revision: Digest,
        target: EvalTargetSchema,
        cases: Count,
        /** In suite order: the first is the baseline. */
        variants: z.array(EvalIdSchema),
        repeats: Count,
        trials: Count,
        workspace: z.enum(["isolated", "shared"]),
      })
      .strict()
      .optional(),
    /** It cannot run while there is one of these. `evals.plan` checks more than this list does. */
    problems: z.array(EvalProblemViewSchema),
    warnings: z.array(EvalProblemViewSchema),
    omittedProblems: Count,
  })
  .strict();
export type EvalSuiteView = z.infer<typeof EvalSuiteViewSchema>;

export const EvalsSuitesListParamsSchema = z
  .object({ cursor: Cursor.optional(), limit: limit(EVALS_SUITES_LIMIT_MAX) })
  .strict();
export type EvalsSuitesListParams = z.infer<typeof EvalsSuitesListParamsSchema>;

export const EvalsSuitesListResultSchema = z
  .object({
    /** In file order. A file that is no suite is listed only for a caller who may see every workflow. */
    suites: z.array(EvalSuiteViewSchema),
    nextCursor: Cursor.optional(),
  })
  .strict();
export type EvalsSuitesListResult = z.infer<typeof EvalsSuitesListResultSchema>;

// -------------------------------------------------------------- experiments

/** Where the planned trials went. The counts after `planned` add up to it. */
export const EvalCountsViewSchema = z
  .object({
    planned: Count,
    passed: Count,
    failed: Count,
    ungraded: Count,
    needsPerson: Count,
    notRun: Count,
    unfinished: Count,
  })
  .strict();
export type EvalCountsView = z.infer<typeof EvalCountsViewSchema>;

/**
 * Why this daemon is not running an experiment that has not ended. It looks again by itself every
 * few seconds, except when it says `stopped`.
 *
 * - `starter-credential`: the credential it was started with has ended, or no longer allows it. An
 *   experiment the command line started has none, so this daemon leaves it to the command line.
 * - `another-process`: another Orrery process is running it, or still has a run of one of its trials.
 * - `maintenance`: the daemon is taking no new work, because an update is waiting for it.
 * - `read-only`: this daemon only reads the workspace.
 * - `stopped`: running it failed, as the daemon's log says, or this daemon was started without
 *   picking up earlier work. It goes on when the person sends `evals.start` again. Also one whose
 *   record does not name the workflows it runs, which can only be read and cancelled.
 */
export const EvalHeldReasonSchema = z.enum([
  "starter-credential",
  "another-process",
  "maintenance",
  "read-only",
  "stopped",
]);
export type EvalHeldReason = z.infer<typeof EvalHeldReasonSchema>;

export const EvalExperimentSummaryViewSchema = z
  .object({
    experimentId: ExperimentIdSchema,
    suiteId: EvalIdSchema,
    suiteName: z.string().optional(),
    suiteRevision: Digest,
    createdAt: z.string(),
    /** The principal who started it. */
    startedBy: z.string().optional(),
    state: z.enum(["running", "completed", "cancelled", "cost-limit", "failed"]),
    /** With `state` `running` only: this daemon is not running it now, and why. */
    held: EvalHeldReasonSchema.optional(),
    /** It was cancelled, and its last trials are being stopped. */
    cancelling: z.literal(true).optional(),
    endedAt: z.string().optional(),
    /** Why it ended, when it did not complete. */
    reason: z.string().optional(),
    counts: EvalCountsViewSchema,
    /** Trials being graded again. `failed`: grading stopped with `left` still to do. */
    regrading: z
      .object({ state: z.enum(["running", "failed"]), left: Count })
      .strict()
      .optional(),
  })
  .strict();
export type EvalExperimentSummaryView = z.infer<typeof EvalExperimentSummaryViewSchema>;

export const EvalsExperimentsListParamsSchema = z
  .object({
    suiteId: EvalIdSchema.optional(),
    cursor: ExperimentIdSchema.optional(),
    limit: limit(EVALS_EXPERIMENTS_LIMIT_MAX),
  })
  .strict();
export type EvalsExperimentsListParams = z.infer<typeof EvalsExperimentsListParamsSchema>;

export const EvalsExperimentsListResultSchema = z
  .object({
    /** Newest first. */
    experiments: z.array(EvalExperimentSummaryViewSchema),
    /**
     * Experiments among these whose journal is damaged. Nothing of them can be read, so whose they
     * are is not known, and only a caller who may see everything is told.
     */
    unreadable: z.array(ExperimentIdSchema),
    /** There may be older ones. A page can be short, or empty, and still have this. */
    nextCursor: ExperimentIdSchema.optional(),
  })
  .strict();
export type EvalsExperimentsListResult = z.infer<typeof EvalsExperimentsListResultSchema>;

const CostsSchema = z.array(z.object({ currency: z.string(), amount: z.number() }).strict());
const EvalCostViewSchema = z.object({ costs: CostsSchema, of: Count, known: Count }).strict();
const IntervalSchema = z.object({ low: z.number(), high: z.number() }).strict();

/** `evalReport`'s answer (#2469), with each comparison also in words, so every screen says the same. */
export const EvalReportViewSchema = z
  .object({
    experimentId: ExperimentIdSchema,
    suiteId: EvalIdSchema,
    /** Every planned trial was taken to its end. When false, whatever shows this report says so. */
    complete: z.boolean(),
    state: z.enum(["running", "completed", "cancelled", "cost-limit", "failed"]),
    workspace: z.enum(["isolated", "shared"]),
    repeats: Count,
    counts: EvalCountsViewSchema,
    variants: z.array(
      z
        .object({
          variantId: EvalIdSchema,
          baseline: z.boolean(),
          complete: z.boolean(),
          counts: EvalCountsViewSchema,
          passRate: z.number().optional(),
          passRateInterval: IntervalSchema.optional(),
          medianDurationMs: z.number().optional(),
          cost: EvalCostViewSchema,
        })
        .strict(),
    ),
    comparisons: z.array(
      z
        .object({
          variantId: EvalIdSchema,
          baselineId: EvalIdSchema,
          complete: z.boolean(),
          verdict: z.enum(["better", "worse", "not-clear"]),
          notClear: z
            .enum([
              "running",
              "incomplete",
              "shared-workspace",
              "nothing-to-compare",
              "undecided-trials",
              "within-chance",
            ])
            .optional(),
          difference: z.number().optional(),
          interval: IntervalSchema.optional(),
          cases: Count,
          betterCases: z.array(EvalIdSchema),
          worseCases: z.array(EvalIdSchema),
          notCompared: z.array(EvalIdSchema),
          text: z.string(),
        })
        .strict(),
    ),
    cases: z.array(
      z
        .object({
          caseId: EvalIdSchema,
          variants: z.array(z.object({ variantId: EvalIdSchema, counts: EvalCountsViewSchema }).strict()),
        })
        .strict(),
    ),
    judging: EvalCostViewSchema,
    /**
     * What agents and judges reported and the journal recorded. Not a bill: a judge's reply lost when
     * the daemon stopped can have been charged without being here, and is asked for again.
     */
    spent: CostsSchema,
  })
  .strict();
export type EvalReportView = z.infer<typeof EvalReportViewSchema>;

const ExperimentRef = { experimentId: ExperimentIdSchema };

export const EvalsExperimentsGetParamsSchema = z.object(ExperimentRef).strict();
export type EvalsExperimentsGetParams = z.infer<typeof EvalsExperimentsGetParamsSchema>;

export const EvalsExperimentsGetResultSchema = z
  .object({
    experiment: EvalExperimentSummaryViewSchema.extend({
      target: EvalTargetSchema,
      /** What each variant's trials run, pinned when it started. In suite order: the first is the baseline. */
      variants: z.array(
        z
          .object({
            variantId: EvalIdSchema,
            description: z.string().optional(),
            workflow: z.object({ id: z.string(), version: z.string(), revision: Digest }).strict(),
          })
          .strict(),
      ),
      limits: EvalSuiteLimitsSchema,
    }).strict(),
    report: EvalReportViewSchema,
  })
  .strict();
export type EvalsExperimentsGetResult = z.infer<typeof EvalsExperimentsGetResultSchema>;

// ------------------------------------------------------------------- trials

export const EvalTrialVerdictViewSchema = z.enum(["pass", "fail", "ungraded", "needs-person", "not-run"]);
export type EvalTrialVerdictView = z.infer<typeof EvalTrialVerdictViewSchema>;

export const EvalTrialViewSchema = EvalTrialPlanSchema.extend({
  /** 0 before it has started. */
  attempt: Count,
  /** Its latest attempt's run, which is an ordinary run. */
  runId: z.string().optional(),
  startedAt: z.string().optional(),
  finishedAt: z.string().optional(),
  /** Absent while it waits or runs. */
  status: EvalTrialStatusSchema.optional(),
  outcome: EvalTrialOutcomeSchema.optional(),
  /** What it counts as in the report. Absent while it waits or runs. */
  verdict: EvalTrialVerdictViewSchema.optional(),
  durationMs: Count.optional(),
  usage: EvalUsageSchema.optional(),
  reason: z.string().optional(),
  /** How many times it was graded. `evals.regrade` repeats this. */
  round: Count,
  /** `reason` is withheld from a caller without `artifacts.read`, since it may quote one. */
  grades: z.array(EvalGradeSchema.partial({ reason: true }).extend({ required: z.boolean() })),
});
export type EvalTrialView = z.infer<typeof EvalTrialViewSchema>;

export const EvalsTrialsListParamsSchema = z
  .object({
    ...ExperimentRef,
    caseId: EvalIdSchema.optional(),
    variantId: EvalIdSchema.optional(),
    /** `unfinished`: those with no verdict yet. */
    verdict: z.union([EvalTrialVerdictViewSchema, z.literal("unfinished")]).optional(),
    cursor: EvalTrialIdSchema.optional(),
    limit: limit(EVALS_TRIALS_LIMIT_MAX),
  })
  .strict();
export type EvalsTrialsListParams = z.infer<typeof EvalsTrialsListParamsSchema>;

export const EvalsTrialsListResultSchema = z
  .object({
    /** In the order they were planned, which never changes. */
    trials: z.array(EvalTrialViewSchema),
    /** How many match the filters, on every page together. */
    total: Count,
    nextCursor: EvalTrialIdSchema.optional(),
  })
  .strict();
export type EvalsTrialsListResult = z.infer<typeof EvalsTrialsListResultSchema>;

// ------------------------------------------------------------------- writes

/** A model that grades trials, as the configuration has it now. */
export const EvalJudgeViewSchema = z
  .object({
    graderId: EvalIdSchema,
    /** The case whose own grader it is; absent for one of the suite's. */
    caseId: EvalIdSchema.optional(),
    agentId: z.string().min(1),
    /** Absent: the agent chooses. */
    model: z.string().min(1).optional(),
    /** The artifacts of each trial it is sent, with its rubric and the case's description, inputs and expected result. */
    artifacts: z.array(z.string().min(1)),
  })
  .strict();
export type EvalJudgeView = z.infer<typeof EvalJudgeViewSchema>;

export const EvalsPlanParamsSchema = z.object({ suiteId: EvalIdSchema }).strict();
export type EvalsPlanParams = z.infer<typeof EvalsPlanParamsSchema>;

/** What `evals.start` repeats, so that a person starts what they were shown or nothing. */
const Shown = {
  suiteId: EvalIdSchema,
  /** Of the suite's text. */
  suiteRevision: Digest,
  /** How many trials it plans. */
  trials: z.number().int().positive().max(EVAL_LIMITS.trials),
  /**
   * Of the rest: the workflow versions, the judges with their agents and models, and the
   * configuration they all come from. Any configuration applied since, or a daemon started since,
   * makes it stale, also when nothing the person was shown looks different.
   */
  planRevision: Digest,
};

export const EvalsPlanResultSchema = z
  .object({
    /** The experiment `evals.start` would make. Nothing has it yet. */
    ...ExperimentRef,
    ...Shown,
    suiteName: z.string().optional(),
    target: EvalTargetSchema,
    cases: Count,
    repeats: Count,
    /** In suite order: the first is the baseline. */
    variants: z.array(
      z
        .object({
          variantId: EvalIdSchema,
          description: z.string().optional(),
          workflow: z.object({ id: z.string(), version: z.string(), revision: Digest }).strict(),
        })
        .strict(),
    ),
    workspace: z.enum(["isolated", "shared"]),
    limits: EvalSuiteLimitsSchema,
    /** Whoever starts the experiment allows this sending, so it is shown before they do. */
    judges: z.array(EvalJudgeViewSchema),
    /**
     * Whether a report could call any variant better or worse. False when even a variant that always
     * passed could not be told from one that never did: too few trials, or a shared workspace.
     */
    canCompare: z.boolean(),
    warnings: z.array(EvalProblemViewSchema),
  })
  .strict();
export type EvalsPlanResult = z.infer<typeof EvalsPlanResultSchema>;

export const EvalsStartParamsSchema = z.object({ ...ExperimentRef, ...Shown }).strict();
export type EvalsStartParams = z.infer<typeof EvalsStartParamsSchema>;

/** The experiment as it is after the call. It goes on in the daemon. */
const ExperimentResultSchema = z.object({ experiment: EvalExperimentSummaryViewSchema }).strict();

export const EvalsStartResultSchema = ExperimentResultSchema;
export type EvalsStartResult = z.infer<typeof EvalsStartResultSchema>;

export const EvalsCancelParamsSchema = z.object(ExperimentRef).strict();
export type EvalsCancelParams = z.infer<typeof EvalsCancelParamsSchema>;
/** Still `running` with `cancelling` when its trials take a while to stop. One that had ended is as it was. */
export const EvalsCancelResultSchema = ExperimentResultSchema;
export type EvalsCancelResult = z.infer<typeof EvalsCancelResultSchema>;

export const EvalsRegradeParamsSchema = z
  .object({
    ...ExperimentRef,
    /**
     * Finished trials of an experiment that has ended, each with the `round` it was read at. If one
     * was graded since, nothing is graded, so a repeated request never pays its judges twice.
     */
    trials: z
      .array(z.object({ trialId: EvalTrialIdSchema, round: Count }).strict())
      .min(1)
      .max(EVAL_LIMITS.trials),
  })
  .strict();
export type EvalsRegradeParams = z.infer<typeof EvalsRegradeParamsSchema>;
export const EvalsRegradeResultSchema = ExperimentResultSchema;
export type EvalsRegradeResult = z.infer<typeof EvalsRegradeResultSchema>;
