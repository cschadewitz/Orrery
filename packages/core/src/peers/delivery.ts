/**
 * One message's delivery to one recipient (ADR 0013, "Per-recipient delivery states").
 *
 * The states are a small fixed set and say what Orrery observed, never what an agent understood:
 * `received` is receipt (the tool result went back in a live turn, or the prompt that carried the
 * message was accepted), `acknowledged` means the agent called `inbox_ack`, and neither is
 * agreement. A refused admission is not a state: the sender gets a typed refusal. A reply is a new
 * message with `inReplyTo`, never a state.
 *
 * Node-free: re-exported by `@orrery/core/schemas`.
 */
import { z } from "zod";
import { PeerTimeSchema } from "./time.js";
import { PeerClaimIdSchema, PeerParticipantIdSchema } from "./ids.js";

export const PeerDeliveryStateSchema = z.enum([
  /** Admitted and queued. */
  "pending",
  /** Leased to the recipient's current generation with a claim id and a deadline. */
  "claimed",
  /** The consumer accepted it. Receipt, not understanding. */
  "received",
  /** The agent called `inbox_ack`. Still not agreement. */
  "acknowledged",
  /** Its time to live passed before receipt. */
  "expired",
  /** The sender or an operator cancelled it before receipt. */
  "cancelled",
  /** The recipient closed, or authority was revoked. Carries a reason. */
  "undeliverable",
  /** Delivery attempts were exhausted. */
  "failed",
]);
export type PeerDeliveryState = z.infer<typeof PeerDeliveryStateSchema>;

/** States a delivery never leaves. `received` is not one: it may still be acknowledged. */
export const PEER_TERMINAL_DELIVERY_STATES: readonly PeerDeliveryState[] = [
  "acknowledged",
  "expired",
  "cancelled",
  "undeliverable",
  "failed",
];
/** States that count against the recipient's mailbox depth. */
export const PEER_LIVE_DELIVERY_STATES: readonly PeerDeliveryState[] = ["pending", "claimed"];

export function isTerminalPeerDelivery(state: PeerDeliveryState): boolean {
  return PEER_TERMINAL_DELIVERY_STATES.includes(state);
}

/** Why a delivery became `undeliverable`. */
export const PeerUndeliverableReasonSchema = z.enum([
  /** The recipient's step ended with the message still pending. */
  "recipient-closed",
  /** The run owner's `peers.use`, or the recipient's grant, was revoked. */
  "revoked",
  /** The delegation bridge could not admit it at the other end. */
  "bridge-refused",
]);
export type PeerUndeliverableReason = z.infer<typeof PeerUndeliverableReasonSchema>;

/** Who cancelled. An operator's cancel is audited with the principal. */
export const PeerCancelledBySchema = z.enum(["sender", "operator"]);
export type PeerCancelledBy = z.infer<typeof PeerCancelledBySchema>;

/** How a message reached its recipient. `steer`: into a running turn (#1854). */
export const PeerDeliveredViaSchema = z.enum(["tools", "checkpoint", "steer"]);
export type PeerDeliveredVia = z.infer<typeof PeerDeliveredViaSchema>;

/** An open claim: the generation it was leased to, its id and when it lapses. */
export const PeerClaimSchema = z.object({
  claimId: PeerClaimIdSchema,
  generation: z.number().int().min(1),
  via: PeerDeliveredViaSchema,
  /** ISO 8601. */
  deadline: PeerTimeSchema,
});
export type PeerClaim = z.infer<typeof PeerClaimSchema>;

/** One recipient's delivery, as the journal's fold holds it. */
export const PeerDeliverySchema = z.object({
  recipient: PeerParticipantIdSchema,
  /** The recipient's own sequence, assigned at admission. Claims hand out the lowest first. */
  seq: z.number().int().min(0),
  state: PeerDeliveryStateSchema,
  /** Claims made so far. */
  attempts: z.number().int().min(0),
  claim: PeerClaimSchema.optional(),
  /** ISO 8601: a lapsed claim's backoff; not claimable before it. */
  notBefore: PeerTimeSchema.optional(),
  receivedVia: PeerDeliveredViaSchema.optional(),
  /** Handed over again after a claim that may have reached the agent: a possible duplicate. */
  redelivery: z.boolean().optional(),
  undeliverableReason: PeerUndeliverableReasonSchema.optional(),
  cancelledBy: PeerCancelledBySchema.optional(),
  /** ISO 8601. */
  updatedAt: PeerTimeSchema,
});
export type PeerDelivery = z.infer<typeof PeerDeliverySchema>;
