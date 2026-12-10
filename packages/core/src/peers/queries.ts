/**
 * Reads over a folded scope (ADR 0013): the queries the mailbox service, the sweeper and the
 * operator read model share, so "what is claimable", "how deep is a mailbox" and "who may see
 * whom" have one answer. Pure; times are passed in, never read from a clock.
 *
 * Node-free: re-exported by `@orrery/core/schemas`.
 */
import { PEER_LIVE_DELIVERY_STATES, type PeerDelivery } from "./delivery.js";
import type { PeerParticipant } from "./participant.js";
import type { PeerIdempotencyRecord, PeerMessageRecord, PeerScopeState } from "./reducer.js";

export interface PeerQueuedDelivery {
  readonly message: PeerMessageRecord;
  readonly delivery: PeerDelivery;
}

const isLive = (delivery: PeerDelivery): boolean => PEER_LIVE_DELIVERY_STATES.includes(delivery.state);

/** The groups two participants share, in `a`'s order. Sharing none means they cannot see each other. */
export function sharedPeerGroups(a: PeerParticipant, b: PeerParticipant): string[] {
  return a.groups.filter((group) => b.groups.includes(group));
}

/** Whether `participantId` sent `message` or is one of its recipients. */
export function peerMessageInvolves(message: PeerMessageRecord, participantId: string): boolean {
  return message.envelope.sender.participantId === participantId || Object.hasOwn(message.deliveries, participantId);
}

/** A recipient's live deliveries (`pending` or `claimed`), in its own sequence order. */
export function livePeerDeliveries(state: PeerScopeState, recipient: string): PeerQueuedDelivery[] {
  const out: PeerQueuedDelivery[] = [];
  for (const message of Object.values(state.messages)) {
    const delivery = Object.hasOwn(message.deliveries, recipient) ? message.deliveries[recipient] : undefined;
    if (delivery && isLive(delivery)) out.push({ message, delivery });
  }
  return out.sort((a, b) => a.delivery.seq - b.delivery.seq);
}

/** What the queries need to know of the limits: a delivery with its attempts spent is no longer claimable. */
export interface PeerQueryOptions {
  /** `limits.maxDeliveryAttempts`. Absent: attempts are not counted. */
  readonly maxDeliveryAttempts?: number;
}

const spent = (delivery: PeerDelivery, options: PeerQueryOptions): boolean =>
  options.maxDeliveryAttempts !== undefined && delivery.attempts >= options.maxDeliveryAttempts;

/**
 * What a claim may hand out at `now`, in the order it hands it out: pending, past any backoff,
 * not expired, with attempts left; `high` priority first, then the recipient's own sequence. A
 * delivery whose attempts are spent is the sweeper's (`duePeerSweep(...).failed`), not a claim's,
 * so it never blocks the queue behind it.
 */
export function claimablePeerDeliveries(
  state: PeerScopeState,
  recipient: string,
  now: number,
  options: PeerQueryOptions = {},
): PeerQueuedDelivery[] {
  return livePeerDeliveries(state, recipient)
    .filter(
      ({ message, delivery }) =>
        delivery.state === "pending" &&
        !spent(delivery, options) &&
        (!delivery.notBefore || Date.parse(delivery.notBefore) <= now) &&
        Date.parse(message.envelope.expiresAt) > now,
    )
    .sort((a, b) => {
      const rank = (entry: PeerQueuedDelivery) => (entry.message.envelope.priority === "high" ? 0 : 1);
      return rank(a) - rank(b) || a.delivery.seq - b.delivery.seq;
    });
}

/**
 * What the sweeper owes a scope at `now`: live deliveries past their message's time, claims past
 * their deadline, and pending deliveries whose attempts are spent (with `maxDeliveryAttempts`).
 */
export interface PeerSweep {
  /** By message: the recipients whose delivery outlived the message's time to live. */
  readonly expired: ReadonlyMap<string, readonly string[]>;
  /** Claims past their deadline, by recipient and claim id (one entry per claim). */
  readonly lapsed: readonly { readonly recipient: string; readonly claimId: string }[];
  /** Pending deliveries with no attempts left, each owed a `message.failed`. */
  readonly failed: readonly { readonly messageId: string; readonly recipient: string }[];
}

export function duePeerSweep(state: PeerScopeState, now: number, options: PeerQueryOptions = {}): PeerSweep {
  const expired = new Map<string, string[]>();
  const lapsed = new Map<string, { recipient: string; claimId: string }>();
  const failed: { messageId: string; recipient: string }[] = [];
  for (const message of Object.values(state.messages)) {
    const over = Date.parse(message.envelope.expiresAt) <= now;
    for (const delivery of Object.values(message.deliveries)) {
      if (!isLive(delivery)) continue;
      if (!over && delivery.state === "pending" && spent(delivery, options)) {
        failed.push({ messageId: message.envelope.messageId, recipient: delivery.recipient });
        continue;
      }
      if (over) {
        const list = expired.get(message.envelope.messageId) ?? [];
        list.push(delivery.recipient);
        expired.set(message.envelope.messageId, list);
      } else if (delivery.claim && Date.parse(delivery.claim.deadline) <= now)
        lapsed.set(`${delivery.recipient}\u0000${delivery.claim.claimId}`, {
          recipient: delivery.recipient,
          claimId: delivery.claim.claimId,
        });
    }
  }
  return { expired, lapsed: [...lapsed.values()], failed };
}

/**
 * The idempotency record `sender` holds for `key` at `now`, or `undefined` when the key is free:
 * never used, or its message ended more than its retention ago. Reads own properties only, since
 * the sender chose the key.
 */
export function heldPeerIdempotencyKey(
  state: PeerScopeState,
  sender: string,
  key: string,
  now: number,
): PeerIdempotencyRecord | undefined {
  const keys = Object.hasOwn(state.idempotency, sender) ? state.idempotency[sender]! : undefined;
  const record = keys && Object.hasOwn(keys, key) ? keys[key] : undefined;
  return record && !(record.forgetAfter !== undefined && Date.parse(record.forgetAfter) <= now) ? record : undefined;
}

/** When the sweeper next has something to do after `now`, or `undefined` when nothing is live. */
export function nextPeerSweepAt(state: PeerScopeState, now: number): number | undefined {
  let next: number | undefined;
  const consider = (at: number) => {
    if (at > now && (next === undefined || at < next)) next = at;
  };
  for (const message of Object.values(state.messages))
    for (const delivery of Object.values(message.deliveries)) {
      if (!isLive(delivery)) continue;
      consider(Date.parse(message.envelope.expiresAt));
      if (delivery.claim) consider(Date.parse(delivery.claim.deadline));
      if (delivery.notBefore) consider(Date.parse(delivery.notBefore));
    }
  return next;
}
