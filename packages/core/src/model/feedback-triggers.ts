/**
 * Feedback-triggered workflows (#1852, experimental flag `feedback-triggers`): the records the
 * intake journal, lanes, dispatcher and publisher keep. Design: docs/feedback-triggers.md.
 *
 * Everything here is data (zod schemas). Nothing reads or writes these records yet; the
 * journal, lane and outbox stores, the router, the dispatcher and the publisher arrive later,
 * each behind the flag.
 *
 * Rules every schema here follows:
 * - Decisions bind to provider identity: numeric repository, user, review and comment ids, and
 *   git object ids. A login or a repository name is kept for display and never used to grant or
 *   select anything; the one comparison is fail-closed (a repository name that no longer matches
 *   the fetch remote suspends the binding).
 * - Reviewer prose is never in these records. It lives in protected storage, named by
 *   `payloadRef`; a record carries ids, digests, counts and reason codes.
 * - Records are strict: an unknown field is refused, not carried along.
 */
import { z } from "zod";

/** The version of every record in this module. A record with any other `v` is refused. */
export const FEEDBACK_RECORD_VERSION = 1;
const v = z.literal(FEEDBACK_RECORD_VERSION);

/** The providers feedback can come from. GitHub only in v1. */
export const FeedbackProviderSchema = z.enum(["github"]);
export type FeedbackProvider = z.infer<typeof FeedbackProviderSchema>;

/**
 * A provider's numeric id (repository, user, review, comment, label). A value JavaScript cannot
 * hold exactly is refused rather than rounded onto someone else's id.
 */
export const GitHubNumericIdSchema = z.number().int().positive().max(Number.MAX_SAFE_INTEGER);
export type GitHubNumericId = z.infer<typeof GitHubNumericIdSchema>;

/** A full git object id, lowercase hex: SHA-1 (40) or SHA-256 (64). Never an abbreviation. */
export const GitObjectIdSchema = z.string().regex(/^(?:[0-9a-f]{40}|[0-9a-f]{64})$/, "a full lowercase git object id");
export type GitObjectId = z.infer<typeof GitObjectIdSchema>;

/** A content digest: `sha256:<64 hex>`. */
export const FeedbackDigestSchema = z.string().regex(/^sha256:[0-9a-f]{64}$/, "a digest is sha256:<64 hex digits>");
export type FeedbackDigest = z.infer<typeof FeedbackDigestSchema>;

/**
 * A branch as a full ref. Only `refs/heads/`; a tag or any other namespace is refused. The
 * characters git itself forbids in a ref name are refused too.
 */
export const FeedbackBranchRefSchema = z
  .string()
  // eslint-disable-next-line no-control-regex -- refusing control characters is the point
  .regex(/^refs\/heads\/[^\s~^:?*[\\\x00-\x1f\x7f]+$/, "a branch as refs/heads/<name>")
  .refine((ref) => !/\.\.|@\{|\/\/|\/$|\.lock(?:\/|$)|\/\./.test(ref) && !ref.endsWith("."), "not a valid ref name");

const Id = z.string().min(1).max(200);
/** "a held lane", "an idle lane": the article for a state word in a message. */
const a = (word: string) => (/^[aeiou]/.test(word) ? `an ${word}` : `a ${word}`);
const Timestamp = z.string().datetime({ offset: true });
const Count = z.number().int().nonnegative();

/**
 * Stable reason codes. Shown to operators, recorded on events, lanes, bindings and effects, and
 * matched by tests; never renamed once released. A new code is added at the end of its group.
 */
export const FEEDBACK_REASON_CODES = [
  // Routing: why an observation is not dispatched. `baseline` is the router's verdict for an
  // observation from before enrollment; the event record itself says so by its `baseline` state.
  "baseline",
  "binding-disabled",
  "binding-suspended",
  "pr-not-open",
  "pr-draft",
  "pr-fork",
  "pr-default-branch",
  "pr-protected-branch",
  "pr-opt-out-label",
  "actor-not-enrolled",
  "kind-unsupported",
  "review-state-unsupported",
  "own-effect",
  // An earlier observation replaced, or an event gone at the provider.
  "event-edited",
  "review-dismissed",
  "event-deleted",
  // Bounds and quotas: visible states, events retained.
  "scan-saturated",
  "batch-too-large",
  "repository-run-limit",
  "daily-batch-limit",
  "round-limit",
  // Binding: suspended or refused, until a person acts.
  "profile-changed",
  "profile-unsupported",
  "repository-mismatch",
  "source-secret-unavailable",
  "publisher-secret-unavailable",
  "principal-revoked",
  "baseline-incomplete",
  // Dispatch.
  "head-moved",
  "admission-refused",
  "admission-uncertain",
  "retry-conflict",
  "run-interrupted",
  // Publication gates and effects.
  "no-candidate",
  "verify-failed",
  "candidate-mismatch",
  "protected-path",
  "protected-ref",
  "diff-too-large",
  "secret-in-diff",
  "binding-not-current",
  "effect-uncertain",
  "provider-refused",
  // The run's verify receipts and candidate are provisional (not independently bound inputs), so
  // they are not publication authority: the push is held.
  "verify-provisional",
  // A person stopped an open effect (`triggers.settleEffect`). It is `failed` and never sent again;
  // whether an earlier attempt reached the provider is not known.
  "settled-by-person",
] as const;
export const FeedbackReasonCodeSchema = z.enum(FEEDBACK_REASON_CODES);
export type FeedbackReasonCode = z.infer<typeof FeedbackReasonCodeSchema>;

// ---------------------------------------------------------------------------------------------
// Event envelope (intake journal)

/**
 * What was observed. `review` is a submitted pull request review; `review_comment` an inline
 * comment on one; `issue_comment` a conversation comment on the pull request. Only reviews (with
 * their inline comments) can trigger in v1; conversation comments are observed so that Orrery's
 * own summary comments are recognised.
 */
export const FeedbackEventKindSchema = z.enum(["review", "review_comment", "issue_comment"]);
export type FeedbackEventKind = z.infer<typeof FeedbackEventKindSchema>;

/** A review's state as the provider reports it. Only `CHANGES_REQUESTED` and `COMMENTED` trigger in v1. */
export const FeedbackReviewStateSchema = z.enum(["CHANGES_REQUESTED", "COMMENTED", "APPROVED", "DISMISSED", "PENDING"]);
export type FeedbackReviewState = z.infer<typeof FeedbackReviewStateSchema>;

/**
 * The journal state of one observation.
 * - `baseline`: present when the repository was enrolled; never dispatched.
 * - `accepted`: the router let it through; it joins a lane's accumulator.
 * - `suppressed`: observed and kept, not dispatched (the reason says why).
 * - `superseded`: a later observation of the same event replaced it (an edit), or its batch's
 *   head moved before admission.
 * - `tombstoned`: gone at the provider. The dedupe identity is kept forever; the payload may go.
 */
export const FeedbackEventStateSchema = z.enum(["baseline", "accepted", "suppressed", "superseded", "tombstoned"]);
export type FeedbackEventState = z.infer<typeof FeedbackEventStateSchema>;

/**
 * Who wrote it. `id` is what every decision binds to; `login` is for display only, because a
 * login can be renamed and reused.
 */
export const FeedbackActorSchema = z.strictObject({
  id: GitHubNumericIdSchema,
  login: z.string().min(1).max(100),
  type: z.enum(["user", "bot", "other"]),
});
export type FeedbackActor = z.infer<typeof FeedbackActorSchema>;

/**
 * One observation of one provider event, as the intake journal stores it. The event's identity is
 * `(source.repositoryId, kind, nativeId)`; the journal appends a new observation only when
 * `contentDigest` differs from the last one.
 */
export const FeedbackEventSchema = z
  .strictObject({
    v,
    /** Orrery's id for this observation. */
    eventId: Id,
    source: z.strictObject({
      provider: FeedbackProviderSchema,
      bindingId: Id,
      repositoryId: GitHubNumericIdSchema,
    }),
    subject: z.strictObject({
      prNumber: GitHubNumericIdSchema,
      /** The provider's global node id for the pull request, checked with the number. */
      prNodeId: z.string().min(1).max(200),
    }),
    kind: FeedbackEventKindSchema,
    /** The provider's numeric id for the review or comment. */
    nativeId: GitHubNumericIdSchema,
    /** For a `review_comment`: the review it belongs to, which is its batch root. */
    reviewId: GitHubNumericIdSchema.optional(),
    /** For a `review`: its state when observed. */
    reviewState: FeedbackReviewStateSchema.optional(),
    actor: FeedbackActorSchema,
    /** When Orrery observed it, by Orrery's clock. Never used to decide whether it is new. */
    observedAt: Timestamp,
    /** Orrery's local, monotonic observation order within the source. */
    observationSeq: Count,
    /** The pull request's head commit when observed. Evidence, not authority. */
    headSha: GitObjectIdSchema,
    /** Over the canonical content (body, state, path and position for inline comments). */
    contentDigest: FeedbackDigestSchema,
    /** Where the protected payload is. Required while the event can still be dispatched. */
    payloadRef: z.string().min(1).max(500).optional(),
    state: FeedbackEventStateSchema,
    reason: FeedbackReasonCodeSchema.optional(),
  })
  .superRefine((event, ctx) => {
    const issue = (message: string, path: string) => ctx.addIssue({ code: "custom", message, path: [path] });
    if (event.kind === "review" && event.reviewState === undefined) issue("a review needs its state", "reviewState");
    if (event.kind !== "review" && event.reviewState !== undefined) issue("only a review has a state", "reviewState");
    if (event.kind === "review_comment" && event.reviewId === undefined)
      issue("an inline comment names its review", "reviewId");
    if (event.kind !== "review_comment" && event.reviewId !== undefined)
      issue("only an inline comment names a review", "reviewId");
    if (event.state === "accepted" && event.payloadRef === undefined)
      issue("an accepted event needs its payload", "payloadRef");
    const needsReason = event.state === "suppressed" || event.state === "superseded" || event.state === "tombstoned";
    if (needsReason && event.reason === undefined) issue(`${a(event.state)} event says why`, "reason");
    if (!needsReason && event.reason !== undefined) issue(`${a(event.state)} event carries no reason`, "reason");
  });
export type FeedbackEvent = z.infer<typeof FeedbackEventSchema>;

// ---------------------------------------------------------------------------------------------
// Lane and batch

/** One lane per pull request per workspace. One binding per repository per workspace, so no trigger id. */
export const FeedbackLaneKeySchema = z.strictObject({
  workspaceId: Id,
  repositoryId: GitHubNumericIdSchema,
  prNumber: GitHubNumericIdSchema,
});
export type FeedbackLaneKey = z.infer<typeof FeedbackLaneKeySchema>;

/** One event in a sealed batch: its observation, identity and the digest it was sealed with. */
export const FeedbackBatchEventSchema = z.strictObject({
  eventId: Id,
  kind: FeedbackEventKindSchema,
  nativeId: GitHubNumericIdSchema,
  contentDigest: FeedbackDigestSchema,
});
export type FeedbackBatchEvent = z.infer<typeof FeedbackBatchEventSchema>;

/**
 * A sealed batch: immutable. Its id is the digest of its canonical content, so the same events
 * against the same head under the same binding revision, profile and rules are the same batch.
 */
export const FeedbackBatchSchema = z
  .strictObject({
    v,
    batchId: FeedbackDigestSchema,
    lane: FeedbackLaneKeySchema,
    /** The lane's batch sequence, from 1. */
    sequence: z.number().int().positive(),
    /** The pull request head the events were revalidated against before sealing. */
    headSha: GitObjectIdSchema,
    bindingId: Id,
    bindingRevision: z.number().int().positive(),
    profileDigest: FeedbackDigestSchema,
    /** The router's rule version. */
    ruleVersion: z.number().int().positive(),
    /** In order. At least one; each event at most once. */
    events: z.array(FeedbackBatchEventSchema).min(1),
    sealedAt: Timestamp,
  })
  .superRefine((batch, ctx) => {
    const seen = new Set<string>();
    batch.events.forEach((event, index) => {
      // By provider identity and by observation: neither may appear twice.
      for (const key of [`${event.kind}:${event.nativeId}`, `event:${event.eventId}`]) {
        if (seen.has(key))
          ctx.addIssue({ code: "custom", message: `${key} is in the batch twice`, path: ["events", index] });
        seen.add(key);
      }
    });
  });
export type FeedbackBatch = z.infer<typeof FeedbackBatchSchema>;

/**
 * Where a lane is.
 * - `idle`: nothing pending, nothing running.
 * - `accumulating`: accepted events waiting for the debounce to seal them.
 * - `sealed`: a batch is sealed and not yet dispatched.
 * - `dispatched`: the dispatch intent is durable; the admission is in flight or being reconciled.
 * - `running`: the batch's run was admitted.
 * - `publishing`: the run is terminal and its effects are not all decided. With a reason, an effect
 *   was left open that will not settle on its own (`effect-uncertain`, or why its push is blocked):
 *   a person is asked to look. The lane stays occupied and is still published each sweep.
 * - `held`: a quota or a gate stopped it (the reason says which). Events are kept.
 * - `uncertain`: an admission or effect outcome is unknown; the lane stays occupied until it is
 *   reconciled. No timeout frees it.
 */
export const FeedbackLaneStateSchema = z.enum([
  "idle",
  "accumulating",
  "sealed",
  "dispatched",
  "running",
  "publishing",
  "held",
  "uncertain",
]);
export type FeedbackLaneState = z.infer<typeof FeedbackLaneStateSchema>;

/** States that hold a batch. `uncertain` too: an unknown outcome keeps its batch until it is reconciled. */
const LANE_STATES_WITH_BATCH: readonly FeedbackLaneState[] = [
  "sealed",
  "dispatched",
  "running",
  "publishing",
  "uncertain",
];

/** A calendar day, `YYYY-MM-DD`, that exists (no `2026-02-30`). */
const CalendarDay = z
  .string()
  .regex(/^\d{4}-\d{2}-\d{2}$/)
  .refine((day) => {
    const date = new Date(`${day}T00:00:00Z`);
    return !Number.isNaN(date.getTime()) && date.toISOString().slice(0, 10) === day;
  }, "a calendar day");

/** One pull request's lane. Written only by compare-and-swap on `generation`, under `fence`. */
export const FeedbackLaneSchema = z
  .strictObject({
    v,
    key: FeedbackLaneKeySchema,
    /** Increases by one on every write; a write names the generation it read. */
    generation: Count,
    /** The dispatcher lease's fence token at the last write. A lower token cannot write. */
    fence: Count,
    state: FeedbackLaneStateSchema,
    reason: FeedbackReasonCodeSchema.optional(),
    /** The batch the lane is working on, at most one. */
    activeBatchId: FeedbackDigestSchema.optional(),
    /** The last sequence sealed on this lane; 0 before the first. */
    lastSequence: Count,
    /** Accepted events not yet in a batch, in order. */
    pending: z.array(Id),
    /** When the first and the last pending event were accepted: the debounce reads these. */
    pendingFirstAt: Timestamp.optional(),
    pendingLastAt: Timestamp.optional(),
    /** Consecutive rounds without an approval or a human-authored commit. */
    rounds: Count,
    /** Batches sealed on `day` (UTC, YYYY-MM-DD). */
    quota: z.strictObject({ day: CalendarDay, batches: Count }),
    updatedAt: Timestamp,
  })
  .superRefine((lane, ctx) => {
    const issue = (message: string, path: string) => ctx.addIssue({ code: "custom", message, path: [path] });
    if (LANE_STATES_WITH_BATCH.includes(lane.state) && lane.activeBatchId === undefined)
      issue(`${a(lane.state)} lane names its batch`, "activeBatchId");
    if ((lane.state === "idle" || lane.state === "accumulating") && lane.activeBatchId !== undefined)
      issue(`${a(lane.state)} lane has no active batch`, "activeBatchId");
    const needsReason = lane.state === "held" || lane.state === "uncertain";
    const mayHaveReason = needsReason || lane.state === "publishing";
    if (needsReason && lane.reason === undefined) issue(`${a(lane.state)} lane says why`, "reason");
    if (!mayHaveReason && lane.reason !== undefined) issue(`${a(lane.state)} lane carries no reason`, "reason");
    if (lane.state === "accumulating" && lane.pending.length === 0) issue("nothing is pending", "pending");
    if (lane.state === "idle" && lane.pending.length > 0) issue("an idle lane has nothing pending", "pending");
    // All or none: with events pending both times are set, with none neither is.
    const pending = lane.pending.length > 0;
    for (const field of ["pendingFirstAt", "pendingLastAt"] as const)
      if ((lane[field] !== undefined) !== pending)
        issue(pending ? "pending events have their times" : "nothing pending has no times", field);
    if (
      lane.pendingFirstAt !== undefined &&
      lane.pendingLastAt !== undefined &&
      Date.parse(lane.pendingLastAt) < Date.parse(lane.pendingFirstAt)
    )
      issue("the last pending event is not before the first", "pendingLastAt");
    if (new Set(lane.pending).size !== lane.pending.length) issue("an event is pending twice", "pending");
  });
export type FeedbackLane = z.infer<typeof FeedbackLaneSchema>;

// ---------------------------------------------------------------------------------------------
// Binding

/**
 * The agreed limits (#1852). One run per pull request is structural: a lane holds at most one
 * active batch, so it is not a setting.
 */
export const FEEDBACK_LIMIT_DEFAULTS = {
  runsPerPr: 1,
  runsPerRepository: 2,
  batchesPerPrPerDay: 6,
  rounds: 3,
} as const;

export const FeedbackLimitsSchema = z.strictObject({
  runsPerPr: z.literal(1).default(FEEDBACK_LIMIT_DEFAULTS.runsPerPr),
  runsPerRepository: z.number().int().positive().default(FEEDBACK_LIMIT_DEFAULTS.runsPerRepository),
  batchesPerPrPerDay: z.number().int().positive().default(FEEDBACK_LIMIT_DEFAULTS.batchesPerPrPerDay),
  /** Consecutive rounds without an approval or a human-authored commit before the lane holds. */
  rounds: z.number().int().positive().default(FEEDBACK_LIMIT_DEFAULTS.rounds),
});
export type FeedbackLimits = z.infer<typeof FeedbackLimitsSchema>;

/** A fixed command vector, run without a shell. Never built from feedback. */
export const FeedbackArgvSchema = z
  .array(z.string().refine((arg) => !arg.includes("\0"), "an argument holds no NUL"))
  .min(1)
  .refine((argv) => argv[0] !== "", "the command is named");
export type FeedbackArgv = z.infer<typeof FeedbackArgvSchema>;

const SecretId = z.string().regex(/^[A-Za-z0-9][A-Za-z0-9._-]*$/, "a secret id");

/**
 * - `enrolling`: the baseline is being taken; nothing is dispatched.
 * - `enabled`: intake, dispatch and publication run. Only an enabled binding needs its baseline.
 * - `disabled`: a person turned it off, possibly before its baseline was complete.
 * - `suspended`: Orrery stopped it, failing closed (the reason says why), until a person acts;
 *   also during enrollment (a token revoked, `baseline-incomplete`), so with no baseline.
 */
export const FeedbackBindingStateSchema = z.enum(["enrolling", "enabled", "disabled", "suspended"]);
export type FeedbackBindingState = z.infer<typeof FeedbackBindingStateSchema>;

/** One enrolled repository in one workspace. The unique key is `(workspaceId, repositoryId)`. */
export const FeedbackBindingSchema = z
  .strictObject({
    v,
    bindingId: Id,
    /** Increases on every change to the binding. */
    revision: z.number().int().positive(),
    provider: FeedbackProviderSchema,
    repositoryId: GitHubNumericIdSchema,
    /** `owner/name` when enrolled. Display only; a mismatch with the fetch remote suspends. */
    repositoryName: z.string().min(1).max(200),
    workspaceId: Id,
    state: FeedbackBindingStateSchema,
    reason: FeedbackReasonCodeSchema.optional(),
    /** Enrolled reviewers, by numeric id. Logins are display only. */
    reviewers: z.array(z.strictObject({ id: GitHubNumericIdSchema, login: z.string().min(1).max(100) })).min(1),
    /** The source token's own account, from the authenticated-user endpoint. */
    tokenAccountId: GitHubNumericIdSchema,
    sourceSecret: SecretId,
    publishSecret: SecretId,
    workflowId: Id,
    agentId: Id,
    prepare: FeedbackArgvSchema.optional(),
    verify: z.array(FeedbackArgvSchema).min(1),
    /** Over the security-relevant execution profile (docs/feedback-triggers.md). */
    profileDigest: FeedbackDigestSchema,
    /** Branch patterns never pushed to, besides the default branch. */
    protectedBranches: z.array(z.string().min(1)).default(() => ["main", "release/*"]),
    /** Path patterns a published diff may not touch, besides the built-in list. */
    protectedPaths: z.array(z.string().min(1)).default(() => []),
    /** The opt-out label, by id. */
    optOutLabelId: GitHubNumericIdSchema.optional(),
    limits: FeedbackLimitsSchema.default(() => ({ ...FEEDBACK_LIMIT_DEFAULTS })),
    /** Set once the baseline is complete; a binding cannot be enabled without it. */
    baseline: z.strictObject({ maxPrNumber: Count, completedAt: Timestamp }).optional(),
    /**
     * The restricted trigger principal enrollment issued for this binding: its name and the
     * credential that holds its grants. Admission runs as it only while that credential is
     * current, so revoking it fails admission closed. Absent: nothing is admitted.
     */
    principal: z.strictObject({ id: Id, credentialId: Id }).optional(),
  })
  .superRefine((binding, ctx) => {
    const issue = (message: string, path: string) => ctx.addIssue({ code: "custom", message, path: [path] });
    const ids = binding.reviewers.map((reviewer) => reviewer.id);
    if (new Set(ids).size !== ids.length) issue("a reviewer is enrolled twice", "reviewers");
    if (binding.state === "enabled" && binding.baseline === undefined)
      issue("an enabled binding needs a complete baseline", "baseline");
    if (binding.sourceSecret === binding.publishSecret)
      issue("reading and publishing use two different secrets", "publishSecret");
    if (binding.state === "suspended" && binding.reason === undefined) issue("a suspended binding says why", "reason");
    if (binding.state !== "suspended" && binding.reason !== undefined)
      issue(`${a(binding.state)} binding carries no reason`, "reason");
  });
export type FeedbackBinding = z.infer<typeof FeedbackBindingSchema>;
export type FeedbackBindingInput = z.input<typeof FeedbackBindingSchema>;

// ---------------------------------------------------------------------------------------------
// Dispatch intent

/**
 * Persisted on the lane before the admission call: the exact command and the idempotency key,
 * so a lost response, contention or a restart replays the same admission. Launch vars carry only
 * the batch id and provider ids: never text, paths, commands or secret names from feedback.
 */
export const FeedbackDispatchIntentSchema = z
  .strictObject({
    v,
    batchId: FeedbackDigestSchema,
    lane: FeedbackLaneKeySchema,
    /** Derived from the batch id. */
    idempotencyKey: z.string().min(1).max(200),
    /** The trigger principal the admission runs as. */
    principalId: Id,
    command: z.strictObject({
      workflowId: Id,
      expectedWorkflowRevision: Id,
      /** The pull request's head branch. */
      gitRef: FeedbackBranchRefSchema,
      /** The head the batch was verified against; admission refuses if the ref moved. */
      expectedGitRefObject: GitObjectIdSchema,
      vars: z.strictObject({
        batchId: FeedbackDigestSchema,
        repositoryId: GitHubNumericIdSchema,
        prNumber: GitHubNumericIdSchema,
      }),
    }),
    createdAt: Timestamp,
    /** Filled from the admission's answer, once known. */
    receipt: z.strictObject({ operationId: Id, admissionId: Id.optional(), runId: Id.optional() }).optional(),
  })
  .superRefine((intent, ctx) => {
    // The launch vars name the very batch and pull request the intent is for, never another.
    const { vars } = intent.command;
    const issue = (message: string, field: string) =>
      ctx.addIssue({ code: "custom", message, path: ["command", "vars", field] });
    if (vars.batchId !== intent.batchId) issue("the launch vars name the intent's batch", "batchId");
    if (vars.repositoryId !== intent.lane.repositoryId)
      issue("the launch vars name the lane's repository", "repositoryId");
    if (vars.prNumber !== intent.lane.prNumber) issue("the launch vars name the lane's pull request", "prNumber");
  });
export type FeedbackDispatchIntent = z.infer<typeof FeedbackDispatchIntentSchema>;

// ---------------------------------------------------------------------------------------------
// Effect intent and outcome (effect outbox)

const effectBase = {
  v,
  effectId: Id,
  batchId: FeedbackDigestSchema,
  runId: Id,
  lane: FeedbackLaneKeySchema,
  createdAt: Timestamp,
};

/**
 * One external write, persisted and synced before it is made. Immutable.
 * - `push`: `candidate` to `ref` with an exact lease on `expectedHead`; never forced.
 * - `comment`: one summary comment; `bodyDigest` is over the exact body, hidden tag included.
 */
export const FeedbackEffectIntentSchema = z
  .discriminatedUnion("kind", [
    z.strictObject({
      ...effectBase,
      kind: z.literal("push"),
      ref: FeedbackBranchRefSchema,
      expectedHead: GitObjectIdSchema,
      candidate: GitObjectIdSchema,
    }),
    z.strictObject({
      ...effectBase,
      kind: z.literal("comment"),
      bodyDigest: FeedbackDigestSchema,
    }),
  ])
  .superRefine((intent, ctx) => {
    if (intent.kind === "push" && intent.candidate === intent.expectedHead)
      ctx.addIssue({ code: "custom", message: "a push moves the ref", path: ["candidate"] });
  });
export type FeedbackEffectIntent = z.infer<typeof FeedbackEffectIntentSchema>;
export type FeedbackEffectKind = FeedbackEffectIntent["kind"];

/**
 * - `success`: applied, decided by object identity (push) or by the hidden tag (comment).
 * - `failed`: not applied, and will not be retried under this intent. With `settled-by-person`, a
 *   person stopped it while its outcome was unknown: never retried, and not known to be unapplied.
 * - `uncertain`: unknown; reconciled by reading the provider before any retry. Never success.
 * - `held`: a gate refused it before the call; nothing was sent.
 */
export const FeedbackEffectOutcomeKindSchema = z.enum(["success", "failed", "uncertain", "held"]);
export type FeedbackEffectOutcomeKind = z.infer<typeof FeedbackEffectOutcomeKindSchema>;

const outcomeBase = {
  v,
  effectId: Id,
  outcome: FeedbackEffectOutcomeKindSchema,
  reason: FeedbackReasonCodeSchema.optional(),
  at: Timestamp,
};

/** The single outcome of one effect intent. */
export const FeedbackEffectOutcomeSchema = z
  .discriminatedUnion("kind", [
    z.strictObject({
      ...outcomeBase,
      kind: z.literal("push"),
      /** The remote ref as read when deciding. Required for `success`. */
      remoteHead: GitObjectIdSchema.optional(),
    }),
    z.strictObject({
      ...outcomeBase,
      kind: z.literal("comment"),
      /** The comment's id. Required for `success`; intake suppresses it by this id. */
      commentId: GitHubNumericIdSchema.optional(),
    }),
  ])
  .superRefine((outcome, ctx) => {
    const issue = (message: string, path: string) => ctx.addIssue({ code: "custom", message, path: [path] });
    if (outcome.outcome === "success" && outcome.reason !== undefined) issue("a success carries no reason", "reason");
    if (outcome.outcome !== "success" && outcome.reason === undefined)
      issue(`${a(outcome.outcome)} effect says why`, "reason");
    if (outcome.outcome === "success" && outcome.kind === "push" && outcome.remoteHead === undefined)
      issue("a pushed effect records the remote head", "remoteHead");
    if (outcome.outcome === "success" && outcome.kind === "comment" && outcome.commentId === undefined)
      issue("a posted comment records its id", "commentId");
  });
export type FeedbackEffectOutcome = z.infer<typeof FeedbackEffectOutcomeSchema>;

// ---------------------------------------------------------------------------------------------
// Daemon settings (`feedbackTriggers:` in the configuration)

/**
 * Never a verify toolchain directory, nor above or inside one of these (a home, `/etc`, `/var`,
 * ...). The daemon's own home and temporary directory are refused as well, where it runs
 * (`feedbackToolchainProblem` in `@orrery/engine`, which uses these lists).
 */
export const FEEDBACK_TOOLCHAIN_PRIVATE_ROOTS: readonly string[] = Object.freeze([
  "/etc",
  "/home",
  "/root",
  "/var",
  "/tmp",
  "/run",
  "/srv",
  "/mnt",
  "/media",
  "/usr/local/etc",
]);
/** Never a verify toolchain directory, nor above one of these (inside is fine: `/opt/node`). */
export const FEEDBACK_TOOLCHAIN_WHOLE_ROOTS: readonly string[] = Object.freeze([
  "/opt",
  "/usr/local",
  "/usr",
  "/proc",
  "/sys",
  "/dev",
]);

const isAbove = (path: string, root: string) => path === "/" || root === path || root.startsWith(`${path}/`);
const isInside = (path: string, root: string) => path.startsWith(`${root}/`);

/**
 * Why `path` may not be named as a verify toolchain directory, from its spelling alone, or
 * undefined: an absolute, normal path (no `.`, `..`, empty segment or trailing `/`) that is not,
 * holds or is inside a private root, and is not and does not hold a whole root. Only part of the
 * check: the daemon checks each directory again where it runs (a real directory, no link on the
 * way, not its own home or temporary directory) before it offers sealed verify.
 */
export function feedbackToolchainPathIssue(path: string): string | undefined {
  const segments = path.split("/").slice(1);
  if (!path.startsWith("/") || segments.some((s) => s === "" || s === "." || s === ".."))
    return `${path} is not an absolute, normal path`;
  if (FEEDBACK_TOOLCHAIN_PRIVATE_ROOTS.some((root) => isAbove(path, root) || isInside(path, root)))
    return `${path} is, holds or is inside a directory a verify command may not read`;
  if (FEEDBACK_TOOLCHAIN_WHOLE_ROOTS.some((root) => isAbove(path, root)))
    return `${path} is, or holds, ${FEEDBACK_TOOLCHAIN_WHOLE_ROOTS.join(", ")} whole`;
  return undefined;
}

const SCRATCH_SEGMENT = /^[A-Za-z0-9_@+.-]+$/;

/**
 * Why `path` may not be named as a verify scratch directory, from its spelling alone, or
 * undefined: relative to the work directory, normal (no `.`, `..`, empty segment, leading or
 * trailing `/`), of letters, digits and `_ @ + . -`, and with no `.git` segment. The verify step
 * checks each again on the work directory it runs in (`prepareFeedbackScratch` in `@orrery/engine`).
 */
export function feedbackScratchPathIssue(path: string): string | undefined {
  const segments = path.split("/");
  if (segments.some((s) => s === "." || s === ".." || !SCRATCH_SEGMENT.test(s)))
    return `${path} is not a normal path relative to the work directory`;
  if (segments.some((s) => s.toLowerCase() === ".git")) return `${path} names .git`;
  return undefined;
}

/**
 * `feedbackTriggers:` (#1852, experimental flag `feedback-triggers`): settings of the daemon that
 * runs feedback triggers, read only with the flag on, when `orrery serve` starts.
 *
 * `verifyIsolation` turns on sealed verify: `serve` asks the host once, at its start, for a
 * bubblewrap namespace that binds the verify step's inputs (Linux, the system's bubblewrap, a
 * probe that passes), with `toolchain` the directories beyond the system's own a verify command
 * may read, read-only (a language runtime's install, such as `/opt/node`; `[]` for none). Absent,
 * verify evidence is provisional and every push is held, as before. Named, not digested; no
 * network, prepare included. It approves no publication. Experimental, not a certified guard.
 *
 * `verifyIsolation.scratch` (#453) names directories inside the otherwise read-only work directory
 * that each verify command gets empty, writable and its own, for tools that insist on writing
 * beside what they read (`node_modules/.vite-temp`, `coverage`). Nothing in them is an input, and
 * nothing written there outlives the command.
 */
export const FeedbackTriggersConfigSchema = z
  .object({
    verifyIsolation: z
      .object({
        toolchain: z
          .array(
            z.string().superRefine((path, ctx) => {
              const issue = feedbackToolchainPathIssue(path);
              if (issue) ctx.addIssue({ code: "custom", message: issue });
            }),
          )
          .max(16)
          .refine((dirs) => new Set(dirs).size === dirs.length, "a toolchain directory is listed twice"),
        scratch: z
          .array(
            z.string().superRefine((path, ctx) => {
              const issue = feedbackScratchPathIssue(path);
              if (issue) ctx.addIssue({ code: "custom", message: issue });
            }),
          )
          .max(16)
          .refine(
            (dirs) => dirs.every((dir, i) => dirs.every((other, j) => i === j || !isAbove(dir, other))),
            "a scratch directory is listed twice, or inside another",
          )
          .optional(),
      })
      .strict()
      .optional(),
  })
  .strict();
export type FeedbackTriggersConfig = z.infer<typeof FeedbackTriggersConfigSchema>;
