/**
 * Feedback triggers over the daemon (#1852, protocol 2.79; experimental flag `feedback-triggers`).
 * Design: docs/feedback-triggers.md.
 *
 * - `triggers.list` (`triggers.read`): the enrolled repositories in the workspace, a page at a
 *   time, each with its state, its source's health, its intake counts and how many of its lanes
 *   are in each state.
 * - `triggers.get` (`triggers.read`): one binding with a page of its lanes, and on each lane the
 *   batches it sealed most recently with their dispatch receipt and their effects.
 * - `triggers.changed` (subscriptions.ts): a binding, its source, a lane or an effect changed; a
 *   client re-reads `triggers.get`.
 * - 2.81: `triggers.setEnabled` (`triggers.manage`): pause a binding (intake and new admissions
 *   stop; with `cancel`, the runs its lanes held when it was paused are cancelled too) or resume
 *   it, at the revision the caller read. A suspended binding is refused either way. Absent on a
 *   `--read-only` daemon. Runs a trigger admitted carry `trigger` on their summary (runs.ts).
 * - 2.180: `triggers.settleEffect` (`triggers.manage`): a person stops a push or comment left open for
 *   them, so its pull request can go on. Offered only where `triggers.setEnabled` is and the
 *   daemon runs the triggers.
 *
 * Both answers are bounded on the wire (`TRIGGERS_RESULT_MAX_BYTES` as encoded JSON), whatever the
 * stores hold: `triggers.list` pages bindings by id (`cursor`, `nextCursor`), `triggers.get` pages
 * lanes by pull request number (`laneCursor`, `nextLaneCursor`), and every list inside a view is
 * capped by count and by bytes with what was left out counted beside it (`omittedReviewers`,
 * `omittedProtectedBranches`, `olderBatches`, `omittedEvents`, `omittedEffects`). Nothing is
 * dropped without saying so.
 *
 * Both reads are answered from the stores alone and never write: not a projection, not a
 * cursor, not a health record. Neither carries reviewer prose, token material, a secret's id or
 * a command line: only provider ids, logins for display, git object ids, digests, counts and
 * reason codes. The correlation chain is complete on the wire: binding, lane, batch (with its
 * events by id), dispatch operation, admission and run, then each effect and its outcome.
 *
 * `triggers.read` is a workspace-wide grant (only an unrestricted scope holds one). The methods
 * are in `hello.methods` only while the flag is on and the daemon was given the trigger stores;
 * otherwise they answer as unknown methods do, so a 2.78 client sees nothing new, and a 2.79
 * client offers triggers only to a daemon that lists them.
 *
 * Reason codes travel as plain strings: `FEEDBACK_REASON_CODES` grows at the end of its groups,
 * and a newer daemon's code must still parse here. States are closed sets; a new one is a new
 * minor.
 */
import { z } from "zod";
// The node-free subpath, not the package root: the renderer bundles this package. See runs.ts.
import {
  FeedbackBindingStateSchema,
  FeedbackEffectOutcomeKindSchema,
  FeedbackEventKindSchema,
  FeedbackLaneStateSchema,
  FeedbackProviderSchema,
} from "@orrery/core/schemas";

export const TRIGGERS_LIST_METHOD = "triggers.list";
export const TRIGGERS_GET_METHOD = "triggers.get";
export const TRIGGERS_READ_METHODS = [TRIGGERS_LIST_METHOD, TRIGGERS_GET_METHOD] as const;
/** 2.81: pause or resume a binding (`triggers.manage`). */
export const TRIGGERS_SET_ENABLED_METHOD = "triggers.setEnabled";
/** 2.180: stop an effect left open for a person (`triggers.manage`). */
export const TRIGGERS_SETTLE_EFFECT_METHOD = "triggers.settleEffect";

/**
 * The most a `triggers.list` or `triggers.get` result encodes to, as UTF-8 JSON. The daemon fills a
 * page up to this and no further, and the caps below keep one binding or one lane well inside it,
 * so every page makes progress.
 */
export const TRIGGERS_RESULT_MAX_BYTES = 256 * 1024;
/** Bindings per `triggers.list` page: the default and the largest a caller may ask for. */
export const TRIGGERS_LIST_LIMIT_DEFAULT = 50;
export const TRIGGERS_LIST_LIMIT_MAX = 100;
/** Lanes per `triggers.get` page: the default and the largest a caller may ask for. */
export const TRIGGER_LANES_LIMIT_DEFAULT = 50;
export const TRIGGER_LANES_MAX = 200;
/** How many batches `triggers.get` shows per lane, newest first; `olderBatches` says there are more. */
export const TRIGGER_LANE_BATCHES_MAX = 5;
/** Reviewers on a summary, and protected branches on a detail: at most this many, and this many bytes. */
export const TRIGGER_REVIEWERS_MAX = 50;
export const TRIGGER_PROTECTED_BRANCHES_MAX = 50;
/** A batch's events and effects: at most this many each, and this many bytes each. */
export const TRIGGER_BATCH_EVENTS_MAX = 50;
export const TRIGGER_BATCH_EFFECTS_MAX = 20;
/** The byte cap on each list above, as encoded JSON. */
export const TRIGGER_LIST_FIELD_MAX_BYTES = 16 * 1024;

const Id = z.string().min(1).max(200);
const ProviderId = z.number().int().positive();
const ObjectId = z.string().regex(/^(?:[0-9a-f]{40}|[0-9a-f]{64})$/);
const Digest = z.string().regex(/^sha256:[0-9a-f]{64}$/);
const Count = z.number().int().nonnegative();
/** A `FeedbackReasonCode`, as a string so a newer daemon's code still parses. */
const Reason = z.string().min(1).max(100);

/**
 * Where the binding's source is, as its poller last recorded it. `unknown`: no poll has recorded
 * anything yet (or this daemon runs no poller). Ages are the client's to compute from `asOf`.
 */
export const TriggerSourceHealthViewSchema = z
  .object({
    state: z.enum(["unknown", "healthy", "backoff", "saturated", "failing"]),
    reason: Reason.optional(),
    /** The last scan that enumerated every tracked pull request. Never a partial one. */
    lastCompleteScanAt: z.string().optional(),
    lastScanAt: z.string().optional(),
    /** Reviews from accounts that are not enrolled: counted, then dropped. */
    dropped: Count,
    /** Pull requests over a scan bound, shown `saturated` with nothing dropped silently. */
    saturatedPrs: Count,
  })
  .strict();
export type TriggerSourceHealthView = z.infer<typeof TriggerSourceHealthViewSchema>;

/** The intake journal's latest observation of each event, by state. */
export const TriggerEventCountsViewSchema = z
  .object({
    baseline: Count,
    accepted: Count,
    suppressed: Count,
    superseded: Count,
    tombstoned: Count,
  })
  .strict();
export type TriggerEventCountsView = z.infer<typeof TriggerEventCountsViewSchema>;

/** One enrolled repository, as `triggers.list` shows it. */
export const TriggerSummaryViewSchema = z
  .object({
    bindingId: Id,
    revision: z.number().int().positive(),
    provider: FeedbackProviderSchema,
    repositoryId: ProviderId,
    /** For display only: decisions use `repositoryId`. */
    repositoryName: z.string().min(1),
    state: FeedbackBindingStateSchema,
    /** Why a binding is suspended. */
    reason: Reason.optional(),
    workflowId: Id,
    agentId: Id,
    /** By numeric id; logins are for display only. At most `TRIGGER_REVIEWERS_MAX`, in enrollment order. */
    reviewers: z.array(z.object({ id: ProviderId, login: z.string().min(1) }).strict()),
    /** Reviewers enrolled beyond what `reviewers` shows. */
    omittedReviewers: Count,
    source: TriggerSourceHealthViewSchema,
    events: TriggerEventCountsViewSchema,
    /** How many lanes are in each state. A state with none is absent. */
    lanes: z.partialRecord(FeedbackLaneStateSchema, Count),
  })
  .strict();
export type TriggerSummaryView = z.infer<typeof TriggerSummaryViewSchema>;

/**
 * One effect of a batch: its immutable intent and, once decided, its single outcome. No outcome
 * is an intent whose call has not been decided yet; it is never shown as done.
 */
export const TriggerEffectViewSchema = z
  .object({
    effectId: Id,
    kind: z.enum(["push", "comment"]),
    runId: Id,
    createdAt: z.string(),
    /** `push`: the branch, the head it was leased on and the commit it publishes. */
    ref: z.string().optional(),
    expectedHead: ObjectId.optional(),
    candidate: ObjectId.optional(),
    outcome: z
      .object({
        outcome: FeedbackEffectOutcomeKindSchema,
        reason: Reason.optional(),
        at: z.string(),
        /** `push`: the remote ref as read when deciding. */
        remoteHead: ObjectId.optional(),
        /** `comment`: the comment's id. */
        commentId: ProviderId.optional(),
      })
      .strict()
      .optional(),
  })
  .strict();
export type TriggerEffectView = z.infer<typeof TriggerEffectViewSchema>;

/** One sealed batch, its events by id, how it was dispatched and what it published. */
export const TriggerBatchViewSchema = z
  .object({
    batchId: Digest,
    sequence: z.number().int().positive(),
    headSha: ObjectId,
    bindingRevision: z.number().int().positive(),
    profileDigest: Digest,
    ruleVersion: z.number().int().positive(),
    sealedAt: z.string(),
    /** In batch order, at most `TRIGGER_BATCH_EVENTS_MAX`; `omittedEvents` counts the rest. */
    events: z.array(z.object({ eventId: Id, kind: FeedbackEventKindSchema, nativeId: ProviderId }).strict()),
    omittedEvents: Count,
    /** The admission, once its intent is durable; ids filled in as the answer is known. */
    dispatch: z
      .object({
        createdAt: z.string(),
        operationId: Id.optional(),
        admissionId: Id.optional(),
        runId: Id.optional(),
      })
      .strict()
      .optional(),
    /** In the order their intents were written, at most `TRIGGER_BATCH_EFFECTS_MAX`; `omittedEffects` counts the rest. */
    effects: z.array(TriggerEffectViewSchema),
    omittedEffects: Count,
  })
  .strict();
export type TriggerBatchView = z.infer<typeof TriggerBatchViewSchema>;

/** One pull request's lane. */
export const TriggerLaneViewSchema = z
  .object({
    prNumber: ProviderId,
    state: FeedbackLaneStateSchema,
    /**
     * Why a lane is held or uncertain; on a `publishing` lane, why an effect is left open for a
     * person (#2152).
     */
    reason: Reason.optional(),
    /** The batch the lane is working on. */
    activeBatchId: Digest.optional(),
    /** Accepted events waiting for the debounce, and when the first and last arrived. */
    pending: Count,
    pendingFirstAt: z.string().optional(),
    pendingLastAt: z.string().optional(),
    rounds: Count,
    /** Batches sealed today (UTC), against the binding's daily limit. */
    batchesToday: Count,
    updatedAt: z.string(),
    /** The most recent batches, newest first, at most `TRIGGER_LANE_BATCHES_MAX`. */
    batches: z.array(TriggerBatchViewSchema),
    /** Whether the lane sealed batches older than those shown. */
    olderBatches: z.boolean(),
  })
  .strict();
export type TriggerLaneView = z.infer<typeof TriggerLaneViewSchema>;

/** One enrolled repository with its lanes, as `triggers.get` shows it. */
export const TriggerDetailViewSchema = TriggerSummaryViewSchema.extend({
  profileDigest: Digest,
  /** At most `TRIGGER_PROTECTED_BRANCHES_MAX`; `omittedProtectedBranches` counts the rest. */
  protectedBranches: z.array(z.string()),
  omittedProtectedBranches: Count,
  limits: z.object({ runsPerPr: Count, runsPerRepository: Count, batchesPerPrPerDay: Count, rounds: Count }).strict(),
  /** Absent while the binding is enrolling. */
  baseline: z.object({ maxPrNumber: Count, completedAt: z.string() }).strict().optional(),
  /**
   * One page of the lanes `laneStates` asks for (all of them without it), by pull request number,
   * highest first: a lane's place never moves, so paging never skips or repeats one.
   */
  laneViews: z.array(TriggerLaneViewSchema),
  /** How many lanes match `laneStates`, on every page. */
  lanesTotal: Count,
  /** Pass as `laneCursor` for the next page; absent on the last. */
  nextLaneCursor: ProviderId.optional(),
}).strict();
export type TriggerDetailView = z.infer<typeof TriggerDetailViewSchema>;

export const TriggersListParamsSchema = z
  .object({
    /** Bindings after this id: the `nextCursor` of the page before. Absent: from the first. */
    cursor: Id.optional(),
    limit: z.number().int().min(1).max(TRIGGERS_LIST_LIMIT_MAX).optional(),
  })
  .strict();
export type TriggersListParams = z.infer<typeof TriggersListParamsSchema>;

export const TriggersListResultSchema = z.object({
  /** By binding id, so a page's place never moves; a client sorts by name to show them. */
  triggers: z.array(TriggerSummaryViewSchema),
  /** Pass as `cursor` for the next page; absent on the last. */
  nextCursor: Id.optional(),
  asOf: z.string(),
});
export type TriggersListResult = z.infer<typeof TriggersListResultSchema>;

export const TriggersGetParamsSchema = z
  .object({
    bindingId: Id,
    /** Only lanes in these states (for example `held` and `uncertain`). Absent: every lane. */
    laneStates: z.array(FeedbackLaneStateSchema).min(1).max(20).optional(),
    /** Lanes below this pull request number: the `nextLaneCursor` of the page before. */
    laneCursor: ProviderId.optional(),
    laneLimit: z.number().int().min(1).max(TRIGGER_LANES_MAX).optional(),
  })
  .strict();
export type TriggersGetParams = z.infer<typeof TriggersGetParamsSchema>;

export const TriggersGetResultSchema = z.object({ trigger: TriggerDetailViewSchema, asOf: z.string() });
export type TriggersGetResult = z.infer<typeof TriggersGetResultSchema>;

/** What a person is asked to look at: a suspended binding, a held lane, an uncertain lane. */
export interface TriggerAttention {
  suspended: boolean;
  held: number;
  uncertain: number;
}

/** The attention a summary raises. These are the only trigger states that ask for a person. */
export function triggerAttention(view: Pick<TriggerSummaryView, "state" | "lanes">): TriggerAttention {
  return { suspended: view.state === "suspended", held: view.lanes.held ?? 0, uncertain: view.lanes.uncertain ?? 0 };
}

export const TriggersSetEnabledParamsSchema = z
  .object({
    bindingId: Id,
    /**
     * The binding's revision as the caller last read it. The change applies only from it: a binding
     * that has moved since is refused with `REVISION_STALE`, and nothing is written or cancelled.
     */
    revision: z.number().int().positive(),
    enabled: z.boolean(),
    /**
     * With `enabled: false` only: also cancel the runs the binding's lanes hold once it is paused,
     * of batches sealed at or before `revision`, and only while it is still paused.
     */
    cancel: z.boolean().optional(),
  })
  .strict()
  .refine((p) => !(p.enabled && p.cancel), { message: "cancel goes with enabled: false", path: ["cancel"] });
export type TriggersSetEnabledParams = z.infer<typeof TriggersSetEnabledParamsSchema>;

export const TriggersSetEnabledResultSchema = z.object({
  bindingId: Id,
  revision: z.number().int().positive(),
  state: FeedbackBindingStateSchema,
  reason: Reason.optional(),
  /** The runs a cancel stopped, by id; empty without `cancel`. */
  cancelled: z.array(Id),
  /** Runs a cancel is not known to have stopped, with why: refused, already ended, or still stopping. */
  notCancelled: z.array(z.object({ runId: Id, reason: z.string().min(1) }).strict()),
});
export type TriggersSetEnabledResult = z.infer<typeof TriggersSetEnabledResultSchema>;

export const TriggersSettleEffectParamsSchema = z
  .object({
    bindingId: Id,
    effectId: Id,
    /**
     * The reason the effect's lane showed for asking a person. An effect no longer open for it is
     * refused with `REVISION_STALE`, and nothing is written.
     */
    reason: Reason,
  })
  .strict();
export type TriggersSettleEffectParams = z.infer<typeof TriggersSettleEffectParamsSchema>;

export const TriggersSettleEffectResultSchema = z.object({
  bindingId: Id,
  effectId: Id,
  /**
   * `person`: stopped as asked, `failed` with `settled-by-person`; whether it had reached the
   * provider is not known. `read`: a last read of the provider decided it, and that outcome stands.
   */
  settledBy: z.enum(["person", "read"]),
  kind: z.enum(["push", "comment"]),
  outcome: FeedbackEffectOutcomeKindSchema.exclude(["uncertain"]),
  reason: Reason.optional(),
});
export type TriggersSettleEffectResult = z.infer<typeof TriggersSettleEffectResultSchema>;
