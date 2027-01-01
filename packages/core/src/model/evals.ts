/**
 * Evals (#2463, incubating flag `evals`): test a workflow or a prompt template against a set of
 * cases, in several versions, and compare them.
 *
 * A **suite** is a file a person writes, `evals/<id>.yaml`. An **experiment** is one execution of
 * it: every case, with every variant, `repeats` times. Each of those is a **trial**, and a trial is
 * an ordinary run. A **grader** turns a finished trial into a **grade**.
 *
 * This file is the contract the parts share: the suite as written, the planned trials, the grades,
 * and the events of an experiment's journal. Everything in it is data (zod schemas) and node-free,
 * so `@orrery/core/schemas` re-exports it. Behaviour lives in `evals/*`.
 */
import { z } from "zod";
import { MutationActorSchema, type MutationActor } from "../events/events.js";
import { AgentSelectorSchema } from "./agent.js";
import { RunOverridesSchema } from "./run.js";

/** The flag every part of evals checks. */
export const EVALS_FLAG = "evals";

/** Bounds a suite is held to when it is read, so a typo cannot plan a million runs. */
export const EVAL_LIMITS = Object.freeze({
  cases: 200,
  variants: 10,
  repeats: 50,
  /** Graders on the suite, and again on one case. */
  graders: 30,
  concurrency: 16,
  /** The most trials any suite may ask for, whatever its `limits.maxTrials` says. */
  trials: 2_000,
  /** Artifacts one case gives a prompt template, and the characters of each. */
  artifacts: 20,
  artifactChars: 200_000,
  /** One grade's explanation, in characters. */
  reasonChars: 500,
  /** The attempts one trial may take: the first, and one more when that never ran properly. */
  attempts: 2,
});

/**
 * An id a suite's author chooses. It has no `.`, so `<case>.<variant>.<repeat>` names one trial
 * and only one.
 */
export const EvalIdSchema = z
  .string()
  .max(64)
  .regex(/^[a-z0-9][a-z0-9-]*$/, "ids are lower-case letters, digits and hyphens");

/** `exp_` and a ULID, as `newId("exp")` mints it. Also the journal's file name, so it has one spelling. */
export const ExperimentIdSchema = z.string().regex(/^exp_[0-9A-HJKMNP-TV-Z]{26}$/, "not an experiment id");

const oneLine = (max: number) =>
  z
    .string()
    .min(1)
    .max(max)
    .regex(/^\P{Cc}+$/u, "one line, no control characters");
const Digest = z.string().regex(/^sha256:[0-9a-f]{64}$/, "not a sha256 digest");
const Timestamp = z.iso.datetime();

// ------------------------------------------------------------------ graders

const graderBase = {
  id: EvalIdSchema,
  description: z.string().max(500).optional(),
  /** A trial passes when every required grader passes. `false` records the grade and decides nothing. */
  required: z.boolean().default(true),
};

/** An artifact a grader reads, by its name in the run, or by its kind when no name matches. */
const ArtifactName = z.string().min(1).max(200);
const Scalar = z.union([z.string(), z.number(), z.boolean(), z.null()]);

/**
 * How the run ended. A trial whose run did not end in `success` never passes unless a required
 * grader of this type says what was expected instead (`evalTrialVerdict`).
 */
export const OutcomeGraderSchema = z.strictObject({
  ...graderBase,
  type: z.literal("outcome"),
  expect: z.enum(["success", "failure", "cancelled"]).default("success"),
});

/** One field of an artifact, read as a decision's `field` is: an exact key first, then a dotted path. */
export const FieldGraderSchema = z
  .strictObject({
    ...graderBase,
    type: z.literal("field"),
    artifact: ArtifactName,
    field: z.string().min(1).max(500),
    equals: Scalar.optional(),
    oneOf: z.array(Scalar).min(1).max(50).optional(),
    min: z.number().optional(),
    max: z.number().optional(),
  })
  .superRefine((g, ctx) => {
    const ways = [g.equals !== undefined, g.oneOf !== undefined, g.min !== undefined || g.max !== undefined];
    if (ways.filter(Boolean).length !== 1)
      ctx.addIssue({ code: "custom", message: "give exactly one of equals, oneOf, or min and/or max" });
    if (g.min !== undefined && g.max !== undefined && g.min > g.max)
      ctx.addIssue({ code: "custom", path: ["min"], message: "min is greater than max" });
  });

const TextList = z.union([z.string().min(1).max(2_000), z.array(z.string().min(1).max(2_000)).min(1).max(50)]);

/** An artifact's text. Every condition given must hold; `contains` lists text that must all be there. */
export const TextGraderSchema = z
  .strictObject({
    ...graderBase,
    type: z.literal("text"),
    artifact: ArtifactName,
    contains: TextList.optional(),
    notContains: TextList.optional(),
    /** A JavaScript regular expression, without flags. */
    matches: z.string().min(1).max(1_000).optional(),
    /** Applies to `contains`, `notContains` and `matches`. */
    ignoreCase: z.boolean().default(false),
  })
  .superRefine((g, ctx) => {
    if (g.contains === undefined && g.notContains === undefined && g.matches === undefined)
      ctx.addIssue({ code: "custom", message: "give at least one of contains, notContains or matches" });
  });

/**
 * An Orrery expression over the finished run (`artifacts`, `steps`, `vars`, `run`), with the case as
 * `case` (`case.id`, `case.vars`, `case.expected`). True passes.
 */
export const ExpressionGraderSchema = z.strictObject({
  ...graderBase,
  type: z.literal("expression"),
  when: z.string().min(1).max(4_000),
});

/** What the trial used. A limit on something the agent did not report is `ungraded`, not a pass. */
export const UsageGraderSchema = z
  .strictObject({
    ...graderBase,
    type: z.literal("usage"),
    maxTurns: z.number().int().positive().optional(),
    maxDurationMs: z.number().int().positive().optional(),
    maxCostUsd: z.number().positive().optional(),
  })
  .superRefine((g, ctx) => {
    if (g.maxTurns === undefined && g.maxDurationMs === undefined && g.maxCostUsd === undefined)
      ctx.addIssue({ code: "custom", message: "give at least one of maxTurns, maxDurationMs or maxCostUsd" });
  });

/** A model reads the artifacts against a rubric. A judge that fails or is unsure leaves the trial `ungraded`. */
export const JudgeGraderSchema = z.strictObject({
  ...graderBase,
  type: z.literal("judge"),
  /** Which of the configuration's agents answers. */
  agent: AgentSelectorSchema,
  /** What a pass is, in the author's words. */
  rubric: z.string().min(1).max(20_000),
  artifacts: z.array(ArtifactName).min(1).max(20),
  /** Pass at this score or above, from 0 to 1. Without it the judge answers pass or fail itself. */
  passAt: z.number().min(0).max(1).optional(),
});

export const EvalGraderSchema = z.discriminatedUnion("type", [
  OutcomeGraderSchema,
  FieldGraderSchema,
  TextGraderSchema,
  ExpressionGraderSchema,
  UsageGraderSchema,
  JudgeGraderSchema,
]);
export type EvalGrader = z.infer<typeof EvalGraderSchema>;
export type EvalGraderType = EvalGrader["type"];

// -------------------------------------------------------------------- suite

/** What is tested. A template is tested through a one-step workflow Orrery makes for it (#2472). */
export const EvalTargetSchema = z.union(
  [
    z.strictObject({ workflow: z.string().min(1), version: z.string().min(1).optional() }),
    z.strictObject({ template: z.string().min(1), agent: AgentSelectorSchema }),
  ],
  { error: "a target is { workflow, version? } or { template, agent }" },
);
export type EvalTarget = z.infer<typeof EvalTargetSchema>;

/** One version to compare. With neither field it is the target as it stands. */
export const EvalVariantSchema = z.strictObject({
  id: EvalIdSchema,
  description: z.string().max(500).optional(),
  /** Another workflow, or another version of the target, in place of the target. */
  workflow: z.strictObject({ id: z.string().min(1), version: z.string().min(1).optional() }).optional(),
  /** The selection any run can be started with (#186): model, role to agent, template pack. */
  overrides: RunOverridesSchema.optional(),
});
export type EvalVariant = z.infer<typeof EvalVariantSchema>;

/**
 * Gate or human-decision node id to the id of the option to choose. An answer is given to every such
 * question of that id a trial meets, so it has to be an option of each. It answers the workflow's own
 * questions and nothing else: never a tool permission, an agent's question, a sign-in, or any other
 * ask that needs a person's authority. Those stop the trial as `needs-person`.
 */
export const EvalAnswersSchema = z.record(z.string().min(1), z.string().min(1));

export const EvalCaseSchema = z.strictObject({
  id: EvalIdSchema,
  description: z.string().max(500).optional(),
  /** Launch inputs, checked as a launch checks them. */
  vars: z.record(z.string(), z.unknown()).default({}),
  /**
   * Only when a prompt template is tested: artifacts it reads, name to text, as an earlier step would
   * have made them. The suite is a plain file, so none may hold a protected value.
   */
  artifacts: z
    .record(
      z
        .string()
        .max(64)
        .regex(/^[A-Za-z][A-Za-z0-9_-]*$/, "an artifact's name is letters, digits, '-' and '_'"),
      z.string().max(EVAL_LIMITS.artifactChars),
    )
    .refine((given) => Object.keys(given).length <= EVAL_LIMITS.artifacts, {
      message: `a case gives at most ${EVAL_LIMITS.artifacts} artifacts`,
    })
    .optional(),
  /** What a good result looks like, for an expression or a judge to read. Any JSON. */
  expected: z.unknown().optional(),
  /** Graders for this case only, besides the suite's. */
  graders: z.array(EvalGraderSchema).max(EVAL_LIMITS.graders).default([]),
  /** Answers for this case; one here replaces the suite's for the same node. */
  answers: EvalAnswersSchema.default({}),
  /** The branch or tag the trial's checkout starts from, fully qualified. The workspace must allow it. */
  gitRef: z
    .string()
    .max(500)
    .regex(/^refs\/(?:heads|tags)\/[^\s\p{Cc}]+$/u, "a fully qualified branch or tag (refs/heads/... or refs/tags/...)")
    .optional(),
});
export type EvalCase = z.infer<typeof EvalCaseSchema>;

export const EvalSuiteLimitsSchema = z.strictObject({
  /** The suite is refused when it plans more. */
  maxTrials: z.number().int().positive().max(EVAL_LIMITS.trials).default(200),
  /** Trials running at once. */
  concurrency: z.number().int().positive().max(EVAL_LIMITS.concurrency).default(1),
  /** A trial still running after this is stopped and fails. */
  trialTimeoutMs: z
    .number()
    .int()
    .positive()
    .max(24 * 60 * 60_000)
    .default(30 * 60_000),
  /** No new trial starts once the cost agents have reported reaches this. */
  maxCostUsd: z.number().positive().optional(),
});
export type EvalSuiteLimits = z.infer<typeof EvalSuiteLimitsSchema>;

export const EvalSuiteSchema = z.strictObject({
  id: EvalIdSchema,
  name: oneLine(120).optional(),
  description: z.string().max(2_000).optional(),
  target: EvalTargetSchema,
  cases: z.array(EvalCaseSchema).min(1).max(EVAL_LIMITS.cases),
  /** The first is the baseline the others are compared with. */
  variants: z
    .array(EvalVariantSchema)
    .min(1)
    .max(EVAL_LIMITS.variants)
    .default(() => [{ id: "baseline" }]),
  repeats: z.number().int().positive().max(EVAL_LIMITS.repeats).default(3),
  /** Applied to every case. */
  graders: z.array(EvalGraderSchema).max(EVAL_LIMITS.graders).default([]),
  /** What to answer when a trial reaches a gate. One without an answer stops the trial as `needs-person`. */
  answers: EvalAnswersSchema.default({}),
  /**
   * `isolated`: each trial has its own checkout, or the experiment is refused. `shared`: trials run
   * in the workspace itself, one at a time, and may see what an earlier one left there.
   */
  workspace: z.enum(["isolated", "shared"]).default("isolated"),
  limits: EvalSuiteLimitsSchema.default(() => EvalSuiteLimitsSchema.parse({})),
});
export type EvalSuite = z.infer<typeof EvalSuiteSchema>;

// ------------------------------------------------------------------- trials

export const EvalTrialIdSchema = z
  .string()
  .regex(/^[a-z0-9][a-z0-9-]*\.[a-z0-9][a-z0-9-]*\.[1-9][0-9]*$/, "not a trial id");

/** One planned trial. Its id is `<case>.<variant>.<repeat>`, stable for a suite. */
export const EvalTrialPlanSchema = z.strictObject({
  trialId: EvalTrialIdSchema,
  caseId: EvalIdSchema,
  variantId: EvalIdSchema,
  /** From 1. */
  repeat: z.number().int().positive(),
});
export type EvalTrialPlan = z.infer<typeof EvalTrialPlanSchema>;

/**
 * How a trial stopped.
 *
 * - `finished`: the run reached an end, whatever its outcome, or failed by its own doing.
 * - `timed-out`: stopped at `limits.trialTimeoutMs`.
 * - `needs-person`: it asked something the suite does not answer.
 * - `not-run`: it never ran properly, for a reason that is not the variant's (no sign-in, a provider
 *   that is down). The only status that may be tried again.
 * - `cancelled`: the experiment was stopped.
 * - `unknown`: Orrery stopped while starting it and cannot tell whether it ran.
 */
export const EvalTrialStatusSchema = z.enum([
  "finished",
  "timed-out",
  "needs-person",
  "not-run",
  "cancelled",
  "unknown",
]);
export type EvalTrialStatus = z.infer<typeof EvalTrialStatusSchema>;

/**
 * How a finished trial's run ended: its end step's outcome, or `failure` for a run that broke before
 * one. Kept apart from the status, so that a grader happy with an early step's artifact cannot hide
 * that the workflow failed after it.
 */
export const EvalTrialOutcomeSchema = z.enum(["success", "failure", "cancelled"]);
export type EvalTrialOutcome = z.infer<typeof EvalTrialOutcomeSchema>;

const Cost = z.strictObject({ currency: z.string().min(1).max(16), amount: z.number().nonnegative() });

export const EvalUsageSchema = z.strictObject({
  turns: z.number().int().nonnegative().optional(),
  /** What the agents said they spent: estimates, by currency. Empty when none reported. */
  costs: z.array(Cost).default([]),
  /** Every session that took a turn reported a cost, so `costs` is all of it. */
  costComplete: z.boolean(),
});
export type EvalUsage = z.infer<typeof EvalUsageSchema>;

// ------------------------------------------------------------------- grades

export const EvalGradeSchema = z.strictObject({
  graderId: EvalIdSchema,
  /** `ungraded`: the grader could not tell. It is never read as a pass. */
  verdict: z.enum(["pass", "fail", "ungraded"]),
  score: z.number().min(0).max(1).optional(),
  /** Why, in one line a person reads. Holds no protected value. */
  reason: oneLine(EVAL_LIMITS.reasonChars),
  /** For a `judge`: who answered, by which rubric, and what the asking cost. Not part of the trial's own cost. */
  judge: z
    .strictObject({
      agentId: z.string().min(1),
      model: z.string().min(1).optional(),
      rubricRevision: Digest,
      usage: EvalUsageSchema.optional(),
    })
    .optional(),
});
export type EvalGrade = z.infer<typeof EvalGradeSchema>;

/**
 * What a trial counts as in a report. `timed-out` is a fail: the variant had its time. The last
 * three are never a pass and never a fail, and a report says how many there were.
 */
export type EvalTrialVerdict = "pass" | "fail" | "ungraded" | "needs-person" | "not-run";

// --------------------------------------------------------------- experiment

/** What an experiment ran against, recorded before its first trial, so later edits change nothing. */
export const EvalPinsSchema = z.strictObject({
  suiteRevision: Digest,
  configGeneration: z.string().min(1).optional(),
  /** By variant id: exactly which definition its trials run. */
  workflows: z.record(
    EvalIdSchema,
    z.strictObject({ id: z.string().min(1), version: z.string().min(1), revision: Digest }),
  ),
  /** The commit trials without a `gitRef` start from, and by case id for those with one. */
  commits: z
    .strictObject({ base: z.string().min(1).optional(), cases: z.record(EvalIdSchema, z.string().min(1)).default({}) })
    .optional(),
});
export type EvalPins = z.infer<typeof EvalPinsSchema>;

const Attempt = z.number().int().positive().max(EVAL_LIMITS.attempts);
const envelope = {
  v: z.literal(1),
  experimentId: ExperimentIdSchema,
  /** From 0, without gaps. */
  seq: z.number().int().nonnegative(),
  at: Timestamp,
};

/** One line of an experiment's journal, `<store>/evals/<experimentId>.jsonl` (#2466). */
export const EvalEventSchema = z.discriminatedUnion("type", [
  /** Always first. The whole suite and plan, so the experiment is readable after the file is edited. */
  z.strictObject({
    ...envelope,
    type: z.literal("experiment.created"),
    actor: MutationActorSchema.optional(),
    suite: EvalSuiteSchema,
    pins: EvalPinsSchema,
    trials: z.array(EvalTrialPlanSchema).min(1).max(EVAL_LIMITS.trials),
  }),
  /** Written before the run exists, with the run id reserved for it, so a crash cannot start it twice. */
  z.strictObject({
    ...envelope,
    type: z.literal("trial.started"),
    trialId: EvalTrialIdSchema,
    attempt: Attempt,
    runId: z.string().min(1),
  }),
  z
    .strictObject({
      ...envelope,
      type: z.literal("trial.finished"),
      trialId: EvalTrialIdSchema,
      attempt: Attempt,
      status: EvalTrialStatusSchema,
      /** With status `finished`, always; with any other, never. */
      outcome: EvalTrialOutcomeSchema.optional(),
      durationMs: z.number().int().nonnegative().optional(),
      usage: EvalUsageSchema.optional(),
      /** Why, for any status but `finished`. Holds no protected value. */
      reason: oneLine(EVAL_LIMITS.reasonChars).optional(),
    })
    .superRefine((e, ctx) => {
      if ((e.status === "finished") !== (e.outcome !== undefined))
        ctx.addIssue({ code: "custom", path: ["outcome"], message: "is given exactly when the status is finished" });
    }),
  /** All of a finished trial's grades. Grading again adds another with the next `round`; the latest counts. */
  z.strictObject({
    ...envelope,
    type: z.literal("trial.graded"),
    trialId: EvalTrialIdSchema,
    attempt: Attempt,
    round: z.number().int().positive(),
    grades: z.array(EvalGradeSchema).max(EVAL_LIMITS.graders * 2),
  }),
  /**
   * Somebody asked for the experiment to stop. Recorded when they ask, so that it still holds after a
   * restart: no trial starts after it, and what is running is cancelled. Another changes nothing.
   */
  z.strictObject({
    ...envelope,
    type: z.literal("experiment.cancelling"),
    actor: MutationActorSchema,
  }),
  /**
   * `completed`: every trial was taken to its end. Otherwise trials may never have started. Only
   * `trial.graded` may follow, for grading a finished trial again.
   */
  z.strictObject({
    ...envelope,
    type: z.literal("experiment.ended"),
    outcome: z.enum(["completed", "cancelled", "cost-limit", "failed"]),
    actor: MutationActorSchema.optional(),
    reason: oneLine(EVAL_LIMITS.reasonChars).optional(),
  }),
]);
export type EvalEvent = z.infer<typeof EvalEventSchema>;
export type EvalEventType = EvalEvent["type"];

/** One trial as the journal leaves it: its latest attempt and that attempt's latest grades. */
export interface EvalTrialState {
  plan: EvalTrialPlan;
  /** 0 before it has started. */
  attempt: number;
  runId?: string;
  startedAt?: string;
  finishedAt?: string;
  /** Absent while it is waiting or running. */
  status?: EvalTrialStatus;
  /** Present exactly when `status` is `finished`. */
  outcome?: EvalTrialOutcome;
  durationMs?: number;
  usage?: EvalUsage;
  reason?: string;
  /** 0 before it was graded. */
  round: number;
  grades: EvalGrade[];
}

/** An experiment folded from its journal: what the runner continues from and a report is made of. */
export interface ExperimentState {
  experimentId: string;
  createdAt: string;
  suite: EvalSuite;
  pins: EvalPins;
  /** In plan order. */
  trials: EvalTrialState[];
  /** Somebody asked for it to stop. Stays when it has ended. */
  cancelling?: { at: string; actor: MutationActor };
  ended?: { at: string; outcome: Extract<EvalEvent, { type: "experiment.ended" }>["outcome"]; reason?: string };
  /**
   * Everything reported so far, by currency: each attempt of each trial and each round of judging,
   * so a retried or regraded trial's earlier spending still counts towards `limits.maxCostUsd`.
   */
  spent: { currency: string; amount: number }[];
  /** The journal's last sequence number. */
  seq: number;
}
