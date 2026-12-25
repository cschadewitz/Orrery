/**
 * The intake journal over the daemon (#1852, protocol 2.80; experimental flag `feedback-triggers`).
 * Design: docs/feedback-triggers.md.
 *
 * The journal is a general inbox of external events (design 10.1), so these two reads let a
 * person or a coordinator watch every observation a binding's source made without touching the
 * router:
 *
 * - `intake.list` (`triggers.read`): one binding's observations in journal order, cursor-paged by
 *   `observationSeq`. Envelopes only: ids, the actor by numeric id (login for display), the head
 *   observed, the content digest, the journal state and its reason. Never the text.
 * - `intake.get` (`triggers.read`): one observation. With `payload: true` it also returns the
 *   feedback text from protected storage, which needs `artifacts.read` as well (the text is what
 *   the binding's runs are given), held when the text is answered and not only when the call
 *   arrived; without it the call is refused rather than answered without the text it asked for.
 *   A payload compaction removed says so (`payload: { state: "gone" }`).
 *
 * Both are answered from the journal and protected storage alone and never write: no consumer
 * cursor moves, nothing is marked read. The reviewer's text is untrusted data; a reader shows it
 * and never acts on it. In `hello.methods` only with the flag on and the journal wired, so a 2.79
 * client sees nothing new.
 */
import { z } from "zod";
// The node-free subpath, not the package root: the renderer bundles this package. See runs.ts.
import { FeedbackEventKindSchema, FeedbackEventStateSchema, FeedbackReviewStateSchema } from "@orrery/core/schemas";

export const INTAKE_LIST_METHOD = "intake.list";
export const INTAKE_GET_METHOD = "intake.get";
export const INTAKE_READ_METHODS = [INTAKE_LIST_METHOD, INTAKE_GET_METHOD] as const;

/** The default and largest page `intake.list` returns. */
export const INTAKE_PAGE_DEFAULT = 50;
export const INTAKE_PAGE_MAX = 200;
/** The largest feedback text one observation carries (the batch bound is 64 KiB). */
export const INTAKE_PAYLOAD_MAX = 64 * 1024;

const Id = z.string().min(1).max(200);
const ProviderId = z.number().int().positive();
const Seq = z.number().int().nonnegative();

/** One observation, as the journal recorded it, without its text or where the text is kept. */
export const IntakeEventViewSchema = z
  .object({
    eventId: Id,
    bindingId: Id,
    provider: z.enum(["github"]),
    repositoryId: ProviderId,
    prNumber: ProviderId,
    prNodeId: z.string().min(1),
    kind: FeedbackEventKindSchema,
    nativeId: ProviderId,
    /** `review_comment`: the review it belongs to. */
    reviewId: ProviderId.optional(),
    /** `review`: its state when observed. */
    reviewState: FeedbackReviewStateSchema.optional(),
    actor: z.object({ id: ProviderId, login: z.string().min(1), type: z.enum(["user", "bot", "other"]) }).strict(),
    observedAt: z.string(),
    observationSeq: Seq,
    headSha: z.string().regex(/^(?:[0-9a-f]{40}|[0-9a-f]{64})$/),
    contentDigest: z.string().regex(/^sha256:[0-9a-f]{64}$/),
    state: FeedbackEventStateSchema,
    /** A `FeedbackReasonCode`, as a string so a newer daemon's code still parses. */
    reason: z.string().min(1).max(100).optional(),
    /** Whether protected storage holds the text (it may be compacted away after the event is done). */
    hasPayload: z.boolean(),
  })
  .strict();
export type IntakeEventView = z.infer<typeof IntakeEventViewSchema>;

export const IntakeListParamsSchema = z
  .object({
    bindingId: Id,
    /** Observations after this `observationSeq`. Absent: from the start. */
    after: Seq.optional(),
    limit: z.number().int().min(1).max(INTAKE_PAGE_MAX).optional(),
  })
  .strict();
export type IntakeListParams = z.infer<typeof IntakeListParamsSchema>;

export const IntakeListResultSchema = z.object({
  events: z.array(IntakeEventViewSchema),
  /** Pass as `after` for the next page; absent when this page reached the journal's end. */
  next: Seq.optional(),
  asOf: z.string(),
});
export type IntakeListResult = z.infer<typeof IntakeListResultSchema>;

export const IntakeGetParamsSchema = z
  .object({
    bindingId: Id,
    eventId: Id,
    /** Also return the feedback text. Needs `artifacts.read`. */
    payload: z.boolean().optional(),
  })
  .strict();
export type IntakeGetParams = z.infer<typeof IntakeGetParamsSchema>;

/** The feedback text of one observation: untrusted data, to be shown and never acted on. */
export const IntakePayloadViewSchema = z.discriminatedUnion("state", [
  z
    .object({
      state: z.literal("present"),
      body: z.string().max(INTAKE_PAYLOAD_MAX),
      /** `review_comment`: the file and line it is on. */
      path: z.string().min(1).optional(),
      line: z.number().int().positive().optional(),
    })
    .strict(),
  z.object({ state: z.literal("gone") }).strict(),
]);
export type IntakePayloadView = z.infer<typeof IntakePayloadViewSchema>;

export const IntakeGetResultSchema = z.object({
  event: IntakeEventViewSchema,
  /** Present only when asked for. */
  payload: IntakePayloadViewSchema.optional(),
  asOf: z.string(),
});
export type IntakeGetResult = z.infer<typeof IntakeGetResultSchema>;
