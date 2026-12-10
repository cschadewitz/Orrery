/**
 * Feedback triggers over the daemon (#1852, protocol 2.79; incubating flag `feedback-triggers`).
 * Design: docs/feedback-triggers.md.
 *
 * - `triggers.list` (`triggers.read`): every enrolled repository in the workspace, each with its
 *   state, its source's health, its intake counts and how many of its lanes are in each state.
 * - `triggers.get` (`triggers.read`): one binding with its lanes, and on each lane the batches
 *   it sealed most recently with their dispatch receipt and their effects.
 * - `triggers.changed` (subscriptions.ts): a binding, its source, a lane or an effect changed; a
 *   client re-reads `triggers.get`.
 * - 2.81: `triggers.setEnabled` (`triggers.manage`): pause a binding (intake and new admissions
 *   stop; with `cancel`, its lanes' running runs are cancelled too) or resume it. Absent on a
 *   `--read-only` daemon. Runs a trigger admitted carry `trigger` on their summary (runs.ts).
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

/** How many batches `triggers.get` shows per lane, newest first. */
export const TRIGGER_LANE_BATCHES_MAX = 5;
/** How many lanes `triggers.get` shows: every lane that is not idle first, then the most recent. */
export const TRIGGER_LANES_MAX = 200;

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
    /** By numeric id; logins are for display only. */
    reviewers: z.array(z.object({ id: ProviderId, login: z.string().min(1) }).strict()),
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
    events: z.array(z.object({ eventId: Id, kind: FeedbackEventKindSchema, nativeId: ProviderId }).strict()),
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
    effects: z.array(TriggerEffectViewSchema),
  })
  .strict();
export type TriggerBatchView = z.infer<typeof TriggerBatchViewSchema>;

/** One pull request's lane. */
export const TriggerLaneViewSchema = z
  .object({
    prNumber: ProviderId,
    state: FeedbackLaneStateSchema,
    /** Why a lane is held or uncertain. */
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
  })
  .strict();
export type TriggerLaneView = z.infer<typeof TriggerLaneViewSchema>;

/** One enrolled repository with its lanes, as `triggers.get` shows it. */
export const TriggerDetailViewSchema = TriggerSummaryViewSchema.extend({
  profileDigest: Digest,
  protectedBranches: z.array(z.string()),
  limits: z.object({ runsPerPr: Count, runsPerRepository: Count, batchesPerPrPerDay: Count, rounds: Count }).strict(),
  /** Absent while the binding is enrolling. */
  baseline: z.object({ maxPrNumber: Count, completedAt: z.string() }).strict().optional(),
  /** At most `TRIGGER_LANES_MAX`; `omittedLanes` says how many more there are. */
  laneViews: z.array(TriggerLaneViewSchema),
  omittedLanes: Count,
}).strict();
export type TriggerDetailView = z.infer<typeof TriggerDetailViewSchema>;

export const TriggersListParamsSchema = z.object({}).strict();
export type TriggersListParams = z.infer<typeof TriggersListParamsSchema>;

export const TriggersListResultSchema = z.object({ triggers: z.array(TriggerSummaryViewSchema), asOf: z.string() });
export type TriggersListResult = z.infer<typeof TriggersListResultSchema>;

export const TriggersGetParamsSchema = z.object({ bindingId: Id }).strict();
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
    enabled: z.boolean(),
    /** With `enabled: false` only: also cancel the runs the binding's lanes hold now. */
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
  /** The runs a cancel asked to stop, by id; empty without `cancel`. */
  cancelled: z.array(Id),
  /** Runs a cancel could not stop, with why (they are still running). */
  notCancelled: z.array(z.object({ runId: Id, reason: z.string().min(1) }).strict()),
});
export type TriggersSetEnabledResult = z.infer<typeof TriggersSetEnabledResultSchema>;
