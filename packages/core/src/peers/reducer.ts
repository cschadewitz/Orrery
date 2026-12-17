/**
 * The mailbox journal's fold (ADR 0013): the state a scope's journal replays to, and the shape of
 * the pure reducer that checks every event against the state it follows.
 *
 * This file is the contract: the state, the applier's signature, the fold, and the refusal of
 * reserved kinds, which must hold from the first journal ever written. `applyPeerEvent` (apply.ts)
 * is the applier with the full rules: generations, admission, claim, receipt, acknowledgment,
 * cancel, expiry, quotas and idempotency-key retention.
 *
 * Like the memory journal's reducer (ADR 0012) it is pure and copy-on-write: applying an event never
 * changes the state it is given, so a reader may keep a state, fold more events onto it later, and
 * get exactly what a replay of the whole journal gives. Times come from the events, never a clock.
 *
 * Node-free: re-exported by `@orrery/core/schemas`.
 */
import { OrreryError } from "../errors.js";
import type { PeerEnvelope } from "./envelope.js";
import type { PeerDelivery } from "./delivery.js";
import type { PeerEvent } from "./events.js";
import { PEER_SUPPORTED_BINDING_KINDS, PEER_SUPPORTED_DELIVERY_MODES, type PeerParticipant } from "./participant.js";
import { PEER_SUPPORTED_SCOPE_KINDS, type PeerScope } from "./scope.js";

/** One message and its deliveries, by recipient. */
export interface PeerMessageRecord {
  readonly envelope: PeerEnvelope;
  readonly deliveries: Readonly<Record<string, PeerDelivery>>;
  /** ISO 8601: when the journal admitted it (its `message.admitted` event's `at`). */
  readonly admittedAt?: string;
  /**
   * ISO 8601: when no delivery was live any more (each one received or terminal), from which its
   * idempotency key is kept.
   */
  readonly endedAt?: string;
}

/**
 * An idempotency key: the message it admitted and that message's content hash. Held while the
 * message is live and until `forgetAfter`; a key past `forgetAfter` is free for new content.
 */
export interface PeerIdempotencyRecord {
  readonly messageId: string;
  readonly contentHash: string;
  /** How long it is held after its message ends, as its `message.admitted` event recorded. */
  readonly retentionMs: number;
  /** ISO 8601: `retentionMs` after its message ended. Absent while the message is live. */
  readonly forgetAfter?: string;
}

export interface PeerScopeState {
  /** The `seq` the next event must carry. */
  readonly nextSeq: number;
  /** Set by `scope.opened`, the first event. */
  readonly scope?: PeerScope;
  readonly participants: Readonly<Record<string, PeerParticipant>>;
  readonly messages: Readonly<Record<string, PeerMessageRecord>>;
  /** Each recipient's next sequence number. */
  readonly nextRecipientSeq: Readonly<Record<string, number>>;
  /**
   * Idempotency keys, by sender participant id and key. The sender chooses the key, so each inner
   * map has no prototype and is read only through own properties (`heldPeerIdempotencyKey`).
   */
  readonly idempotency: Readonly<Record<string, Readonly<Record<string, PeerIdempotencyRecord>>>>;
  /** Messages admitted over the scope's life, for `maxMessagesPerScope`. */
  readonly admittedCount: number;
  /** ISO 8601: the last event's `at`. Event time never goes backwards. */
  readonly lastAt?: string;
}

export const EMPTY_PEER_SCOPE_STATE: PeerScopeState = Object.freeze({
  nextSeq: 0,
  participants: Object.freeze({}),
  messages: Object.freeze({}),
  nextRecipientSeq: Object.freeze({}),
  idempotency: Object.freeze({}),
  admittedCount: 0,
});

/**
 * The reducer's signature. Throws an `OrreryError` with a peer code (`PEER_INVALID`, `PEER_STALE`,
 * `PEER_CLOSED`, `PEER_FORBIDDEN`, `PEER_NOT_FOUND`, `PEER_LIMIT`, `PEER_IDEMPOTENCY_CONFLICT`,
 * `PEER_STATE`, `PEER_UNSUPPORTED`) when the event does not apply, and returns a new state when it
 * does. Must call `assertPeerEventSupported` first. Everything a replay needs is in the events
 * (idempotency retention included), so this signature folds a journal exactly as its writer did.
 */
export type ApplyPeerEvent = (state: PeerScopeState, event: PeerEvent) => PeerScopeState;

/** Fold `events` onto `state` (the empty state by default) with `apply`. */
export function foldPeerEvents(
  apply: ApplyPeerEvent,
  events: Iterable<PeerEvent>,
  state: PeerScopeState = EMPTY_PEER_SCOPE_STATE,
): PeerScopeState {
  let next = state;
  for (const event of events) next = apply(next, event);
  return next;
}

/**
 * Refuse an event that uses a reserved kind: a scope other than `run`, or a principal participant
 * bound to no coordinator thread. They parse, so a journal from a later release is recognised; this
 * release does not implement them, and the refusal is `PEER_UNSUPPORTED`, never a silent accept.
 * A principal participant bound to a coordinator thread, receiving by `pull`, is implemented (#1890);
 * a release from before it refuses such a journal here.
 */
export function assertPeerEventSupported(event: PeerEvent): void {
  const refuse = (what: string): never => {
    throw new OrreryError("PEER_UNSUPPORTED", `peer journal #${event.seq} (${event.type}): ${what} is reserved`, {
      seq: event.seq,
      type: event.type,
    });
  };
  if (event.type === "scope.opened" && !PEER_SUPPORTED_SCOPE_KINDS.includes(event.scope.kind))
    refuse(`scope kind "${event.scope.kind}"`);
  if (event.type === "participant.registered") {
    const { binding, deliveryMode } = event.participant;
    if (!PEER_SUPPORTED_BINDING_KINDS.includes(binding.kind)) refuse(`binding kind "${binding.kind}"`);
    if (binding.kind === "principal" && binding.threadId === undefined) refuse("a principal binding with no thread");
    if (!PEER_SUPPORTED_DELIVERY_MODES.includes(deliveryMode)) refuse(`delivery mode "${deliveryMode}"`);
  }
  if (event.type === "participant.generation" && !PEER_SUPPORTED_DELIVERY_MODES.includes(event.deliveryMode))
    refuse(`delivery mode "${event.deliveryMode}"`);
}
