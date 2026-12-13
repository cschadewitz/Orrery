/**
 * The mailbox journal's events (ADR 0013, "Mailbox persistence"): one append-only log per scope,
 * `<store>/peers/<scopeId>.jsonl`, holding participants and messages together so that one lock
 * gives one order for registration, admission, quota counts and fencing.
 *
 * Every event carries the `seq` it was appended at (gap-free from 0) and when (`at`, ISO 8601
 * with an offset, `PeerTimeSchema`; every time in an event is checked, not trusted).
 * The reducer (reducer.ts) checks each against the state it follows before the store appends it
 * with `appendDurableUnique`, so a stored journal always replays; an event that does not apply is
 * refused with `PEER_INVALID` (or a more specific peer code) and writes nothing.
 *
 * No event carries a credential. Only `message.admitted` carries a body, already redacted.
 *
 * Node-free: re-exported by `@orrery/core/schemas`.
 */
import { z } from "zod";
import { PeerTimeSchema } from "./time.js";
import { PeerClaimIdSchema, PeerMessageIdSchema, PeerParticipantIdSchema } from "./ids.js";
import {
  PeerAttemptSchema,
  PeerCloseReasonSchema,
  PeerDeliveryModeSchema,
  PeerParticipantSchema,
} from "./participant.js";
import { PeerScopeSchema } from "./scope.js";
import { PeerEnvelopeSchema } from "./envelope.js";
import { PEER_LIMIT_CEILINGS } from "./limits.js";
import { PeerCancelledBySchema, PeerDeliveredViaSchema, PeerUndeliverableReasonSchema } from "./delivery.js";

/** The journal format. A journal whose first event names a later version is refused, not guessed at. */
export const PEER_JOURNAL_VERSION = 1;

const base = {
  seq: z.number().int().min(0),
  /** ISO 8601. */
  at: PeerTimeSchema,
};

const generation = z.number().int().min(1);

export const PeerEventSchema = z.discriminatedUnion("type", [
  /** The first event of every journal: which scope this is, and the format it was written in. */
  z.object({
    ...base,
    type: z.literal("scope.opened"),
    version: z.literal(PEER_JOURNAL_VERSION),
    scope: PeerScopeSchema,
  }),
  /** A step visit joined a group. Its generation is 1 and its state `registered`. */
  z.object({ ...base, type: z.literal("participant.registered"), participant: PeerParticipantSchema }),
  /**
   * A new attempt or a replaced session. `generation` is exactly one more than the current one;
   * the old generation's claims lapse and it can no longer claim, confirm, acknowledge or cancel.
   */
  z.object({
    ...base,
    type: z.literal("participant.generation"),
    participantId: PeerParticipantIdSchema,
    generation,
    attempt: PeerAttemptSchema,
    /** The new session's delivery mode, which may differ from the old one's. */
    deliveryMode: PeerDeliveryModeSchema,
  }),
  /** The participant closed. Its pending deliveries become `undeliverable` (`recipient-closed`). */
  z.object({
    ...base,
    type: z.literal("participant.closed"),
    participantId: PeerParticipantIdSchema,
    reason: PeerCloseReasonSchema,
  }),
  /**
   * A message was admitted. Each recipient's delivery starts `pending` at the sequence given here,
   * the recipient's next.
   */
  z.object({
    ...base,
    type: z.literal("message.admitted"),
    envelope: PeerEnvelopeSchema,
    deliveries: z.array(z.object({ recipient: PeerParticipantIdSchema, seq: z.number().int().min(0) })).min(1),
    /**
     * How long the message's idempotency key is held after the message ends: the writer's
     * `idempotencyRetentionMs` when it admitted it. Journal data, so a replay keeps exactly the
     * keys the writer kept, whatever the configuration says today. Absent means the default
     * (`PEER_LIMIT_DEFAULTS.idempotencyRetentionMs`).
     */
    idempotencyRetentionMs: z.number().int().min(1).max(PEER_LIMIT_CEILINGS.idempotencyRetentionMs).optional(),
  }),
  /** Pending deliveries were leased to the recipient's current generation. */
  z.object({
    ...base,
    type: z.literal("message.claimed"),
    recipient: PeerParticipantIdSchema,
    generation,
    claimId: PeerClaimIdSchema,
    via: PeerDeliveredViaSchema,
    messageIds: z.array(PeerMessageIdSchema).min(1),
    /** ISO 8601. */
    deadline: PeerTimeSchema,
  }),
  /**
   * A claim lapsed (its deadline passed, its generation advanced, or its send's outcome is
   * unknown). Its deliveries return to `pending`, not claimable before `notBefore`, and are marked
   * as possible duplicates when handed over again.
   */
  z.object({
    ...base,
    type: z.literal("message.claim-lapsed"),
    recipient: PeerParticipantIdSchema,
    claimId: PeerClaimIdSchema,
    /** ISO 8601. */
    notBefore: PeerTimeSchema,
    /** The claim may have reached the agent (a crash between hand-over and receipt). */
    mayHaveReached: z.boolean(),
  }),
  /** The consumer accepted the claimed messages. Must present the claim id and generation. */
  z.object({
    ...base,
    type: z.literal("message.received"),
    recipient: PeerParticipantIdSchema,
    generation,
    claimId: PeerClaimIdSchema,
    messageIds: z.array(PeerMessageIdSchema).min(1),
  }),
  /** The agent acknowledged received messages. */
  z.object({
    ...base,
    type: z.literal("message.acknowledged"),
    recipient: PeerParticipantIdSchema,
    generation,
    messageIds: z.array(PeerMessageIdSchema).min(1),
  }),
  /** Cancelled before receipt, for the recipients listed (every live one when absent). */
  z
    .object({
      ...base,
      type: z.literal("message.cancelled"),
      messageId: PeerMessageIdSchema,
      by: PeerCancelledBySchema,
      /**
       * The operator who cancelled: required for `by: operator`, absent for `by: sender`. Kept for
       * the audit log, so an operator's cancel is bound to an identity, not only a role; never shown
       * to agents.
       */
      principalId: z.string().min(1).optional(),
      recipients: z.array(PeerParticipantIdSchema).min(1).optional(),
    })
    .superRefine((event, ctx) => {
      if (event.by === "operator" && event.principalId === undefined)
        ctx.addIssue({ code: "custom", path: ["principalId"], message: "an operator's cancel names the operator" });
      if (event.by === "sender" && event.principalId !== undefined)
        ctx.addIssue({ code: "custom", path: ["principalId"], message: "a sender's cancel names no principal" });
    }),
  /** Its time to live passed before receipt, for the recipients listed. Appended by the sweeper. */
  z.object({
    ...base,
    type: z.literal("message.expired"),
    messageId: PeerMessageIdSchema,
    recipients: z.array(PeerParticipantIdSchema).min(1),
  }),
  z.object({
    ...base,
    type: z.literal("message.undeliverable"),
    messageId: PeerMessageIdSchema,
    recipient: PeerParticipantIdSchema,
    reason: PeerUndeliverableReasonSchema,
  }),
  /** Delivery attempts were exhausted. */
  z.object({
    ...base,
    type: z.literal("message.failed"),
    messageId: PeerMessageIdSchema,
    recipient: PeerParticipantIdSchema,
  }),
]);
export type PeerEvent = z.infer<typeof PeerEventSchema>;
export type PeerEventType = PeerEvent["type"];

type DistributiveOmit<T, K extends PropertyKey> = T extends unknown ? Omit<T, K> : never;
/** An event as a writer proposes it: the store assigns `seq` under its lock. */
export type PeerEventDraft = DistributiveOmit<PeerEvent, "seq">;
