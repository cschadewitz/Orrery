/**
 * The mailbox journal's reducer (ADR 0013, #375 pull request A1): `applyPeerEvent` checks one
 * event against the state it follows and returns the state after it, or throws a typed peer
 * refusal and changes nothing.
 *
 * Two kinds of rule, kept apart on purpose so that a stored journal always replays:
 *
 * - **Structural rules** hold for every event, on every write and every replay: the gap-free
 *   `seq`, the scope opened first, a participant registered once and never reopened, generations
 *   that advance by one, claims fenced by generation and claim id, deliveries that move only along
 *   the edges of their state machine, cancel that cannot follow receipt, expiry that cannot come
 *   before its time. Nothing configurable is part of them.
 * - **Admission rules** (`PeerReducerOptions.limits`) are the configured limits and the
 *   idempotency-key check: fan-out, body size, artifact references, time to live, mailbox depth,
 *   sends per minute, the scope's lifetime cap, delivery attempts, and a key held for other
 *   content. The writer applies them to the event it proposes, against the limits in force at
 *   that moment. A replay does not, because the configuration may have changed since: an event
 *   admitted under a higher limit stays admitted.
 *
 * Idempotency keys are kept while their message is live (any delivery `pending` or `claimed`) and
 * for the retention its `message.admitted` event recorded after it ends. The retention is journal
 * data, never today's configuration, so a replay holds exactly the keys the writer held. Keys are
 * sender-chosen strings, so they live in maps with no prototype and are read as own properties.
 *
 * Event time (`at`) never goes backwards, and every deadline, expiry and retention decision is made
 * in it, so the fold stays deterministic.
 *
 * Pure and copy-on-write: the state passed in is never changed, so a reader may keep a state and
 * fold more events onto it later. Within one call the reducer copies each map it changes once
 * (`Draft`) and keeps an index of each recipient's live deliveries and of the open claim ids, so a
 * generation, close, lapse or claim touches only the deliveries it concerns and
 * `replayPeerEvents` folds a whole journal in time proportional to its length (each admission
 * under `limits` still scans the scope once for `sendsPerMinute`).
 *
 * Node-free: re-exported by `@orrery/core/schemas`.
 */
import { OrreryError } from "../errors.js";
import {
  isTerminalPeerDelivery,
  PEER_LIVE_DELIVERY_STATES,
  type PeerClaim,
  type PeerDelivery,
  type PeerDeliveryState,
} from "./delivery.js";
import { peerBodyBytes } from "./envelope.js";
import type { PeerErrorCode } from "./errors.js";
import { PEER_JOURNAL_VERSION, type PeerEvent } from "./events.js";
import { PEER_LIMIT_DEFAULTS, type PeerLimitName, type PeerLimits } from "./limits.js";
import type { PeerParticipant } from "./participant.js";
import {
  assertPeerEventSupported,
  EMPTY_PEER_SCOPE_STATE,
  type PeerIdempotencyRecord,
  type PeerMessageRecord,
  type PeerScopeState,
} from "./reducer.js";

export interface PeerReducerOptions {
  /**
   * Apply the admission rules with these limits. Set by the writer for the event it proposes;
   * left out on a replay. A `message.admitted` the writer proposes must record
   * `limits.idempotencyRetentionMs` (absent only when that is the default).
   */
  readonly limits?: PeerLimits;
}

/**
 * The edges a delivery may take. `pending → claimed` is a claim, `claimed → pending` a lapse (or a
 * generation advance), `claimed → received` a confirmation, `received → acknowledged` an ack; the
 * rest end a live delivery.
 */
export const PEER_DELIVERY_TRANSITIONS: Readonly<Record<PeerDeliveryState, readonly PeerDeliveryState[]>> = {
  pending: ["claimed", "expired", "cancelled", "undeliverable", "failed"],
  claimed: ["pending", "received", "expired", "cancelled", "undeliverable", "failed"],
  received: ["acknowledged"],
  acknowledged: [],
  expired: [],
  cancelled: [],
  undeliverable: [],
  failed: [],
};

const refuse = (code: PeerErrorCode, event: PeerEvent, what: string, details: Record<string, unknown> = {}): never => {
  throw new OrreryError(code, `peer journal #${event.seq} (${event.type}): ${what}`, {
    seq: event.seq,
    type: event.type,
    ...details,
  });
};

const limitReached = (event: PeerEvent, limit: PeerLimitName, details: Record<string, unknown> = {}): never =>
  refuse("PEER_LIMIT", event, `the ${limit} limit was reached`, { limit, ...details });

const ms = (iso: string): number => Date.parse(iso);
const isLive = (state: PeerDeliveryState): boolean => PEER_LIVE_DELIVERY_STATES.includes(state);

/** A map with no prototype, for keys someone else chose: `__proto__` or `constructor` are just keys. */
function dict<T>(from?: Readonly<Record<string, T>>): Record<string, T> {
  return Object.assign(Object.create(null) as Record<string, T>, from);
}

/** An own property, never an inherited one. */
function own<T>(map: Readonly<Record<string, T>>, key: string): T | undefined {
  return Object.hasOwn(map, key) ? map[key] : undefined;
}

/**
 * A working copy of a state: each map is copied the first time it changes, each message the first
 * time one of its deliveries does, so nothing reachable from the base state is ever written.
 *
 * It also indexes, the first time a rule asks, each recipient's messages with a live delivery and
 * the claim ids live deliveries hold, and keeps both current as deliveries move.
 */
class Draft {
  nextSeq: number;
  scope: PeerScopeState["scope"];
  admittedCount: number;
  lastAt: string | undefined;
  private participants: Record<string, PeerParticipant>;
  private messages: Record<string, PeerMessageRecord>;
  private nextRecipientSeq: Record<string, number>;
  private idempotency: Record<string, Readonly<Record<string, PeerIdempotencyRecord>>>;
  private readonly owned = new Set<string>();
  private readonly ownedMessages = new Set<string>();
  private readonly ownedKeys = new Set<string>();
  /** Recipient → ids of messages with a live delivery to it. */
  private live: Map<string, Set<string>> | undefined;
  /** Open claim id → how many live deliveries hold it. */
  private claims: Map<string, number> | undefined;

  constructor(base: PeerScopeState) {
    this.nextSeq = base.nextSeq;
    this.scope = base.scope;
    this.admittedCount = base.admittedCount;
    this.lastAt = base.lastAt;
    this.participants = base.participants;
    this.messages = base.messages;
    this.nextRecipientSeq = base.nextRecipientSeq;
    this.idempotency = base.idempotency;
  }

  private ownParticipants(): Record<string, PeerParticipant> {
    if (!this.owned.has("participants")) {
      this.participants = { ...this.participants };
      this.owned.add("participants");
    }
    return this.participants;
  }
  private ownMessages(): Record<string, PeerMessageRecord> {
    if (!this.owned.has("messages")) {
      this.messages = { ...this.messages };
      this.owned.add("messages");
    }
    return this.messages;
  }
  private ownRecipientSeq(): Record<string, number> {
    if (!this.owned.has("nextRecipientSeq")) {
      this.nextRecipientSeq = { ...this.nextRecipientSeq };
      this.owned.add("nextRecipientSeq");
    }
    return this.nextRecipientSeq;
  }
  private ownIdempotency(): Record<string, Readonly<Record<string, PeerIdempotencyRecord>>> {
    if (!this.owned.has("idempotency")) {
      this.idempotency = { ...this.idempotency };
      this.owned.add("idempotency");
    }
    return this.idempotency;
  }

  participant(id: string): PeerParticipant | undefined {
    return own(this.participants, id);
  }
  setParticipant(participant: PeerParticipant): void {
    this.ownParticipants()[participant.participantId] = participant;
  }

  message(id: string): PeerMessageRecord | undefined {
    return own(this.messages, id);
  }
  allMessages(): PeerMessageRecord[] {
    return Object.values(this.messages);
  }
  addMessage(record: PeerMessageRecord): void {
    this.ownMessages()[record.envelope.messageId] = record;
    this.ownedMessages.add(record.envelope.messageId);
    if (this.live)
      for (const delivery of Object.values(record.deliveries))
        if (isLive(delivery.state)) this.liveSet(delivery.recipient).add(record.envelope.messageId);
  }

  /** The messages with a live delivery to `recipient`, as they are now. */
  liveMessages(recipient: string): PeerMessageRecord[] {
    this.index();
    return [...(this.live!.get(recipient) ?? [])].map((id) => this.messages[id]!);
  }
  /** Whether a live delivery holds `claimId`. */
  claimInUse(claimId: string): boolean {
    this.index();
    return (this.claims!.get(claimId) ?? 0) > 0;
  }

  private liveSet(recipient: string): Set<string> {
    let set = this.live!.get(recipient);
    if (!set) this.live!.set(recipient, (set = new Set()));
    return set;
  }
  private index(): void {
    if (this.live) return;
    this.live = new Map();
    this.claims = new Map();
    for (const message of Object.values(this.messages))
      for (const delivery of Object.values(message.deliveries)) this.track(message.envelope.messageId, delivery, +1);
  }
  private track(messageId: string, delivery: PeerDelivery, sign: 1 | -1): void {
    if (isLive(delivery.state)) {
      if (sign > 0) this.liveSet(delivery.recipient).add(messageId);
      else this.live!.get(delivery.recipient)?.delete(messageId);
    }
    if (delivery.claim)
      this.claims!.set(delivery.claim.claimId, (this.claims!.get(delivery.claim.claimId) ?? 0) + sign);
  }

  /**
   * Replace one delivery of a message, copying the message the first time it changes. When the
   * message's last live delivery ends, stamp `endedAt` and start its idempotency key's retention.
   */
  setDelivery(messageId: string, delivery: PeerDelivery, at: string): void {
    const messages = this.ownMessages();
    const current = messages[messageId]!;
    let record: { -readonly [K in keyof PeerMessageRecord]: PeerMessageRecord[K] } & {
      deliveries: Record<string, PeerDelivery>;
    };
    if (this.ownedMessages.has(messageId)) record = current;
    else {
      record = { ...current, deliveries: { ...current.deliveries } };
      messages[messageId] = record;
      this.ownedMessages.add(messageId);
    }
    const before = own(record.deliveries, delivery.recipient);
    const wasLive = Object.values(record.deliveries).some((d) => isLive(d.state));
    if (this.live) {
      if (before) this.track(messageId, before, -1);
      this.track(messageId, delivery, +1);
    }
    record.deliveries[delivery.recipient] = delivery;
    const nowLive = Object.values(record.deliveries).some((d) => isLive(d.state));
    if (wasLive && !nowLive) {
      record.endedAt = at;
      const { sender, idempotencyKey } = record.envelope;
      const key = own(this.keys(sender.participantId), idempotencyKey);
      if (key?.messageId === messageId)
        this.setKey(sender.participantId, idempotencyKey, {
          ...key,
          forgetAfter: new Date(ms(at) + key.retentionMs).toISOString(),
        });
    }
  }

  recipientSeq(id: string): number {
    return own(this.nextRecipientSeq, id) ?? 0;
  }
  setRecipientSeq(id: string, seq: number): void {
    this.ownRecipientSeq()[id] = seq;
  }

  keys(sender: string): Readonly<Record<string, PeerIdempotencyRecord>> {
    return own(this.idempotency, sender) ?? EMPTY_KEYS;
  }
  setKey(sender: string, key: string, record: PeerIdempotencyRecord): void {
    const all = this.ownIdempotency();
    if (!this.ownedKeys.has(sender)) {
      all[sender] = dict(own(all, sender));
      this.ownedKeys.add(sender);
    }
    (all[sender] as Record<string, PeerIdempotencyRecord>)[key] = record;
  }

  /** The state, frozen at the top; the maps it shares with the base were never written. */
  finish(): PeerScopeState {
    return Object.freeze({
      nextSeq: this.nextSeq,
      ...(this.scope ? { scope: this.scope } : {}),
      participants: this.participants,
      messages: this.messages,
      nextRecipientSeq: this.nextRecipientSeq,
      idempotency: this.idempotency,
      admittedCount: this.admittedCount,
      ...(this.lastAt ? { lastAt: this.lastAt } : {}),
    });
  }
}

const EMPTY_KEYS: Readonly<Record<string, PeerIdempotencyRecord>> = Object.freeze(dict<PeerIdempotencyRecord>());

/** A key still held at `now`: its message is live, or ended less than its retention ago. */
function heldKey(
  keys: Readonly<Record<string, PeerIdempotencyRecord>>,
  key: string,
  now: number,
): PeerIdempotencyRecord | undefined {
  const record = own(keys, key);
  return record && !(record.forgetAfter !== undefined && ms(record.forgetAfter) <= now) ? record : undefined;
}

/**
 * Check `event` against `state` and return the state after it. Throws an `OrreryError` with a peer
 * code, and changes nothing, when it does not apply. Satisfies `ApplyPeerEvent`.
 */
export function applyPeerEvent(
  state: PeerScopeState,
  event: PeerEvent,
  options: PeerReducerOptions = {},
): PeerScopeState {
  const draft = new Draft(state);
  applyToDraft(draft, event, options);
  return draft.finish();
}

/**
 * Fold a whole journal from the empty state (or `state`), with the structural rules only: what a
 * reader does when it opens a journal. Throws on the first event that does not apply.
 */
export function replayPeerEvents(
  events: Iterable<PeerEvent>,
  state: PeerScopeState = EMPTY_PEER_SCOPE_STATE,
  options: Omit<PeerReducerOptions, "limits"> = {},
): PeerScopeState {
  const draft = new Draft(state);
  for (const event of events) applyToDraft(draft, event, options);
  return draft.finish();
}

function applyToDraft(draft: Draft, event: PeerEvent, options: PeerReducerOptions): void {
  assertPeerEventSupported(event);
  if (event.seq !== draft.nextSeq)
    refuse("PEER_INVALID", event, `expected seq ${draft.nextSeq}`, { expectedSeq: draft.nextSeq });
  if (Number.isNaN(ms(event.at))) refuse("PEER_INVALID", event, "at is not a time");
  if (draft.lastAt !== undefined && ms(event.at) < ms(draft.lastAt))
    refuse("PEER_INVALID", event, "event time went backwards", { lastAt: draft.lastAt });
  if (event.type === "scope.opened") {
    if (draft.scope) refuse("PEER_INVALID", event, "the scope is already open");
    if (event.version !== PEER_JOURNAL_VERSION)
      refuse("PEER_UNSUPPORTED", event, `journal version ${String(event.version)}`);
    draft.scope = event.scope;
    draft.lastAt = event.at;
    draft.nextSeq += 1;
    return;
  }
  if (!draft.scope) refuse("PEER_INVALID", event, "the journal does not start with scope.opened");
  const rules = new Rules(draft, event, options.limits);
  switch (event.type) {
    case "participant.registered":
      rules.registered(event);
      break;
    case "participant.generation":
      rules.generation(event);
      break;
    case "participant.closed":
      rules.closed(event);
      break;
    case "message.admitted":
      rules.admitted(event);
      break;
    case "message.claimed":
      rules.claimed(event);
      break;
    case "message.claim-lapsed":
      rules.lapsed(event);
      break;
    case "message.received":
      rules.received(event);
      break;
    case "message.acknowledged":
      rules.acknowledged(event);
      break;
    case "message.cancelled":
      rules.cancelled(event);
      break;
    case "message.expired":
      rules.expired(event);
      break;
    case "message.undeliverable":
      rules.undeliverable(event);
      break;
    case "message.failed":
      rules.failed(event);
      break;
  }
  draft.lastAt = event.at;
  draft.nextSeq += 1;
}

type Of<T extends PeerEvent["type"]> = Extract<PeerEvent, { type: T }>;

class Rules {
  constructor(
    private readonly draft: Draft,
    private readonly event: PeerEvent,
    private readonly limits: PeerLimits | undefined,
  ) {}

  // ------------------------------------------------------------ participants

  registered(event: Of<"participant.registered">): void {
    const { participant } = event;
    if (participant.scopeId !== this.draft.scope!.scopeId)
      refuse("PEER_INVALID", event, "the participant belongs to another scope");
    const existing = this.draft.participant(participant.participantId);
    if (existing?.state === "closed")
      refuse("PEER_CLOSED", event, "a closed participant never reopens", { participantId: participant.participantId });
    if (existing) refuse("PEER_INVALID", event, "the participant is already registered");
    if (participant.generation !== 1) refuse("PEER_INVALID", event, "a participant registers at generation 1");
    if (participant.state !== "registered" || participant.closeReason || participant.closedAt)
      refuse("PEER_INVALID", event, "a participant registers open");
    if (new Set(participant.groups).size !== participant.groups.length)
      refuse("PEER_INVALID", event, "a group is listed twice");
    // A principal participant (#1890) receives by `pull` and nothing else does; it is never bridged.
    if ((participant.binding.kind === "principal") !== (participant.deliveryMode === "pull"))
      refuse("PEER_INVALID", event, "only a principal participant receives by pull, and it always does");
    if (participant.binding.kind === "principal" && participant.bridged)
      refuse("PEER_INVALID", event, "a principal participant is never bridged");
    this.draft.setParticipant(participant);
  }

  generation(event: Of<"participant.generation">): void {
    const current = this.open(event.participantId);
    if ((current.binding.kind === "principal") !== (event.deliveryMode === "pull"))
      refuse("PEER_INVALID", event, "only a principal participant receives by pull, and it always does");
    if (event.generation !== current.generation + 1)
      refuse("PEER_STALE", event, `generation ${event.generation} does not follow ${current.generation}`, {
        generation: event.generation,
        current: current.generation,
      });
    this.draft.setParticipant({
      ...current,
      generation: event.generation,
      attempt: event.attempt,
      deliveryMode: event.deliveryMode,
    });
    // The old generation's claims lapse; what they held may have reached the old session.
    for (const message of this.draft.liveMessages(event.participantId)) {
      const delivery = message.deliveries[event.participantId]!;
      if (delivery.state === "claimed") this.lapse(message, delivery, { mayHaveReached: true });
    }
  }

  closed(event: Of<"participant.closed">): void {
    const current = this.open(event.participantId);
    this.draft.setParticipant({ ...current, state: "closed", closeReason: event.reason, closedAt: event.at });
    const reason = event.reason === "revoked" ? "revoked" : "recipient-closed";
    for (const message of this.draft.liveMessages(event.participantId))
      this.move(message, message.deliveries[event.participantId]!, "undeliverable", { undeliverableReason: reason });
  }

  // ----------------------------------------------------------------- messages

  admitted(event: Of<"message.admitted">): void {
    const { envelope, deliveries } = event;
    const scopeId = this.draft.scope!.scopeId;
    if (envelope.scopeId !== scopeId) refuse("PEER_INVALID", event, "the message belongs to another scope");
    if (this.draft.message(envelope.messageId)) refuse("PEER_INVALID", event, "the message id is already used");
    const sender = this.open(envelope.sender.participantId);
    if (envelope.sender.generation !== sender.generation)
      refuse("PEER_STALE", event, "the sender's generation is not its current one", {
        generation: envelope.sender.generation,
        current: sender.generation,
      });
    if (!sender.can.includes("send")) refuse("PEER_FORBIDDEN", event, "the sender may not send");
    if (sender.deliveryMode === "checkpoint")
      refuse("PEER_FORBIDDEN", event, "a checkpoint participant has no tools and cannot send");
    const group = envelope.provenance.group;
    if (!sender.groups.includes(group)) refuse("PEER_FORBIDDEN", event, "the sender is not in the message's group");
    if (
      deliveries.length !== envelope.recipients.length ||
      deliveries.some((delivery, i) => delivery.recipient !== envelope.recipients[i])
    )
      refuse("PEER_INVALID", event, "the deliveries do not list the recipients in order");
    for (const { recipient, seq } of deliveries) {
      const target = this.draft.participant(recipient);
      if (!target || !target.groups.includes(group))
        refuse("PEER_NOT_FOUND", event, "no such peer", { participantId: recipient });
      if (target!.state === "closed")
        refuse("PEER_CLOSED", event, "the recipient is closed", { participantId: recipient });
      if (!target!.can.includes("receive") || target!.deliveryMode === "none")
        refuse("PEER_FORBIDDEN", event, "the recipient does not receive messages", { participantId: recipient });
      if (seq !== this.draft.recipientSeq(recipient))
        refuse("PEER_INVALID", event, `the recipient's next sequence is ${this.draft.recipientSeq(recipient)}`, {
          participantId: recipient,
        });
    }
    for (const reference of [envelope.inReplyTo, envelope.threadId])
      if (reference && !this.draft.message(reference))
        refuse("PEER_NOT_FOUND", event, "the message it refers to is not in this scope", { messageId: reference });

    const retentionMs = event.idempotencyRetentionMs ?? PEER_LIMIT_DEFAULTS.idempotencyRetentionMs;
    if (this.limits) {
      // The held key first: a retry of an admitted send is answered as that send, before any limit
      // the original itself now fills (mailbox depth, rate, the scope's cap).
      const held = heldKey(this.draft.keys(sender.participantId), envelope.idempotencyKey, ms(event.at));
      if (held) {
        const sameContent = held.contentHash === envelope.contentHash;
        refuse(
          "PEER_IDEMPOTENCY_CONFLICT",
          event,
          sameContent
            ? "the idempotency key already admitted this content; answer with that message"
            : "the idempotency key was used for different content",
          { messageId: held.messageId, sameContent },
        );
      }
      if (retentionMs !== this.limits.idempotencyRetentionMs)
        refuse("PEER_INVALID", event, "the event must record the idempotency retention in force", {
          idempotencyRetentionMs: this.limits.idempotencyRetentionMs,
        });
      this.admissionLimits(event, sender.participantId);
    }

    const records: Record<string, PeerDelivery> = {};
    for (const { recipient, seq } of deliveries) {
      records[recipient] = { recipient, seq, state: "pending", attempts: 0, updatedAt: event.at };
      this.draft.setRecipientSeq(recipient, seq + 1);
    }
    this.draft.addMessage({ envelope, deliveries: records, admittedAt: event.at });
    this.draft.setKey(sender.participantId, envelope.idempotencyKey, {
      messageId: envelope.messageId,
      contentHash: envelope.contentHash,
      retentionMs,
    });
    this.draft.admittedCount += 1;
  }

  claimed(event: Of<"message.claimed">): void {
    const recipient = this.current(event.recipient, event.generation);
    if (!recipient.can.includes("receive") || recipient.deliveryMode === "none")
      refuse("PEER_FORBIDDEN", event, "the participant does not receive messages");
    // A principal participant (#1890) pulls its inbox through the daemon's tools, and only so.
    if (event.via === "tools" && recipient.deliveryMode !== "tools" && recipient.deliveryMode !== "pull")
      refuse("PEER_UNSUPPORTED", event, "the participant has no tools");
    if (recipient.deliveryMode === "pull" && event.via !== "tools")
      refuse("PEER_UNSUPPORTED", event, "a principal participant reads only through the daemon's tools");
    if (!(ms(event.deadline) > ms(event.at))) refuse("PEER_INVALID", event, "the claim's deadline has passed");
    if (this.limits && ms(event.deadline) - ms(event.at) > this.limits.claimTtlMs) limitReached(event, "claimTtlMs");
    if (new Set(event.messageIds).size !== event.messageIds.length)
      refuse("PEER_INVALID", event, "a message is claimed twice");
    if (this.draft.claimInUse(event.claimId)) refuse("PEER_INVALID", event, "the claim id is already in use");
    const claim: PeerClaim = {
      claimId: event.claimId,
      generation: event.generation,
      via: event.via,
      deadline: event.deadline,
    };
    for (const messageId of event.messageIds) {
      const { message, delivery } = this.delivery(messageId, event.recipient);
      if (delivery.state !== "pending")
        refuse("PEER_STATE", event, `the delivery is ${delivery.state}`, { messageId, state: delivery.state });
      if (delivery.notBefore && ms(delivery.notBefore) > ms(event.at))
        refuse("PEER_STATE", event, "the delivery is backing off", { messageId, notBefore: delivery.notBefore });
      if (ms(message.envelope.expiresAt) <= ms(event.at))
        refuse("PEER_STATE", event, "the message has expired", { messageId, state: "expired" });
      if (this.limits && delivery.attempts >= this.limits.maxDeliveryAttempts)
        limitReached(event, "maxDeliveryAttempts", { messageId });
      this.move(message, delivery, "claimed", { attempts: delivery.attempts + 1, claim, notBefore: undefined });
    }
  }

  lapsed(event: Of<"message.claim-lapsed">): void {
    this.known(event.recipient);
    if (ms(event.notBefore) < ms(event.at)) refuse("PEER_INVALID", event, "notBefore is before the lapse");
    const held = this.claimedUnder(event.recipient, event.claimId);
    if (held.length === 0) refuse("PEER_STALE", event, "no delivery holds this claim");
    for (const { message, delivery } of held)
      this.lapse(message, delivery, { mayHaveReached: event.mayHaveReached, notBefore: event.notBefore });
  }

  received(event: Of<"message.received">): void {
    this.current(event.recipient, event.generation);
    this.underClaim(event, event.recipient, event.claimId, event.generation, event.messageIds, (message, delivery) =>
      this.move(message, delivery, "received", { receivedVia: delivery.claim!.via, claim: undefined }),
    );
  }

  acknowledged(event: Of<"message.acknowledged">): void {
    this.current(event.recipient, event.generation);
    if (new Set(event.messageIds).size !== event.messageIds.length)
      refuse("PEER_INVALID", event, "a message is acknowledged twice");
    for (const messageId of event.messageIds) {
      const { message, delivery } = this.delivery(messageId, event.recipient);
      if (delivery.state !== "received")
        refuse("PEER_STATE", event, `the delivery is ${delivery.state}`, { messageId, state: delivery.state });
      this.move(message, delivery, "acknowledged", {});
    }
  }

  cancelled(event: Of<"message.cancelled">): void {
    const message = this.message(event.messageId);
    if (event.by === "operator" && !event.principalId)
      refuse("PEER_INVALID", event, "an operator's cancel names the operator");
    let targets: PeerDelivery[];
    if (event.recipients) {
      if (new Set(event.recipients).size !== event.recipients.length)
        refuse("PEER_INVALID", event, "a recipient is listed twice");
      targets = event.recipients.map((recipient) => this.delivery(event.messageId, recipient).delivery);
      for (const delivery of targets)
        if (!isLive(delivery.state))
          refuse("PEER_STATE", event, `the delivery is already ${delivery.state}`, {
            participantId: delivery.recipient,
            state: delivery.state,
          });
    } else {
      targets = Object.values(message.deliveries).filter((d) => isLive(d.state));
      if (targets.length === 0)
        refuse("PEER_STATE", event, "every delivery is already received or ended", {
          states: Object.values(message.deliveries).map((d) => d.state),
        });
    }
    for (const delivery of targets)
      this.move(this.message(event.messageId), delivery, "cancelled", { cancelledBy: event.by, claim: undefined });
  }

  expired(event: Of<"message.expired">): void {
    const message = this.message(event.messageId);
    if (ms(message.envelope.expiresAt) > ms(event.at))
      refuse("PEER_STATE", event, "the message has not expired yet", { expiresAt: message.envelope.expiresAt });
    if (new Set(event.recipients).size !== event.recipients.length)
      refuse("PEER_INVALID", event, "a recipient is listed twice");
    for (const recipient of event.recipients) {
      const { delivery } = this.delivery(event.messageId, recipient);
      if (!isLive(delivery.state))
        refuse("PEER_STATE", event, `the delivery is already ${delivery.state}`, {
          participantId: recipient,
          state: delivery.state,
        });
      this.move(this.message(event.messageId), delivery, "expired", { claim: undefined });
    }
  }

  undeliverable(event: Of<"message.undeliverable">): void {
    const { message, delivery } = this.delivery(event.messageId, event.recipient);
    if (!isLive(delivery.state))
      refuse("PEER_STATE", event, `the delivery is already ${delivery.state}`, { state: delivery.state });
    this.move(message, delivery, "undeliverable", { undeliverableReason: event.reason, claim: undefined });
  }

  failed(event: Of<"message.failed">): void {
    const { message, delivery } = this.delivery(event.messageId, event.recipient);
    if (delivery.state !== "pending")
      refuse("PEER_STATE", event, `only a pending delivery fails, not a ${delivery.state} one`, {
        state: delivery.state,
      });
    if (this.limits && delivery.attempts < this.limits.maxDeliveryAttempts)
      refuse("PEER_STATE", event, "the delivery still has attempts left", { attempts: delivery.attempts });
    this.move(message, delivery, "failed", {});
  }

  // ---------------------------------------------------------------- helpers

  private known(participantId: string): PeerParticipant {
    return (
      this.draft.participant(participantId) ?? refuse("PEER_NOT_FOUND", this.event, "no such peer", { participantId })
    );
  }

  private open(participantId: string): PeerParticipant {
    const participant = this.known(participantId);
    if (participant.state === "closed")
      refuse("PEER_CLOSED", this.event, "the participant is closed", { participantId });
    return participant;
  }

  /** An open participant whose current generation is `generation`. */
  private current(participantId: string, generation: number): PeerParticipant {
    const participant = this.open(participantId);
    if (participant.generation !== generation)
      refuse("PEER_STALE", this.event, "a newer generation holds this participant", {
        generation,
        current: participant.generation,
      });
    return participant;
  }

  private message(messageId: string): PeerMessageRecord {
    return this.draft.message(messageId) ?? refuse("PEER_NOT_FOUND", this.event, "no such message", { messageId });
  }

  private delivery(messageId: string, recipient: string): { message: PeerMessageRecord; delivery: PeerDelivery } {
    const message = this.message(messageId);
    const delivery = own(message.deliveries, recipient);
    if (!delivery) refuse("PEER_NOT_FOUND", this.event, "no such message", { messageId });
    return { message, delivery: delivery! };
  }

  private claimedUnder(recipient: string, claimId: string): { message: PeerMessageRecord; delivery: PeerDelivery }[] {
    const out: { message: PeerMessageRecord; delivery: PeerDelivery }[] = [];
    for (const message of this.draft.liveMessages(recipient)) {
      const delivery = message.deliveries[recipient]!;
      if (delivery.state === "claimed" && delivery.claim?.claimId === claimId) out.push({ message, delivery });
    }
    return out;
  }

  /** Apply `move` to each listed delivery, which must be held under this claim and generation, unexpired. */
  private underClaim(
    event: PeerEvent,
    recipient: string,
    claimId: string,
    generation: number,
    messageIds: readonly string[],
    move: (message: PeerMessageRecord, delivery: PeerDelivery) => void,
  ): void {
    if (new Set(messageIds).size !== messageIds.length) refuse("PEER_INVALID", event, "a message is listed twice");
    for (const messageId of messageIds) {
      const { message, delivery } = this.delivery(messageId, recipient);
      const claim = delivery.claim;
      if (delivery.state !== "claimed" || claim?.claimId !== claimId || claim.generation !== generation)
        refuse("PEER_STALE", event, "the claim is unknown, lapsed or of another generation", { messageId });
      if (ms(claim!.deadline) <= ms(event.at))
        refuse("PEER_STALE", event, "the claim's deadline has passed", { messageId, deadline: claim!.deadline });
      move(message, delivery);
    }
  }

  private lapse(
    message: PeerMessageRecord,
    delivery: PeerDelivery,
    options: { mayHaveReached: boolean; notBefore?: string },
  ): void {
    this.move(message, delivery, "pending", {
      claim: undefined,
      notBefore: options.notBefore,
      ...(options.mayHaveReached ? { redelivery: true } : {}),
    });
  }

  /** Move one delivery along an allowed edge, with `changes`; an `undefined` change removes the field. */
  private move(
    message: PeerMessageRecord,
    delivery: PeerDelivery,
    state: PeerDeliveryState,
    changes: Partial<Omit<PeerDelivery, "recipient" | "seq" | "state" | "updatedAt">>,
  ): void {
    if (!PEER_DELIVERY_TRANSITIONS[delivery.state].includes(state))
      refuse("PEER_STATE", this.event, `a ${delivery.state} delivery cannot become ${state}`, {
        state: delivery.state,
      });
    const next: Record<string, unknown> = { ...delivery, ...changes, state, updatedAt: this.event.at };
    for (const [key, value] of Object.entries(changes)) if (value === undefined) delete next[key];
    if (isTerminalPeerDelivery(state)) delete next.claim;
    this.draft.setDelivery(message.envelope.messageId, next as PeerDelivery, this.event.at);
  }

  private admissionLimits(event: Of<"message.admitted">, sender: string): void {
    const limits = this.limits!;
    const { envelope } = event;
    if (envelope.recipients.length > limits.maxFanOut) limitReached(event, "maxFanOut");
    if (peerBodyBytes(envelope.body) > limits.maxBodyBytes) limitReached(event, "maxBodyBytes");
    if (envelope.artifactRefs.length > limits.maxArtifactRefs) limitReached(event, "maxArtifactRefs");
    if (ms(envelope.expiresAt) - ms(envelope.createdAt) > limits.ttlMs) limitReached(event, "ttlMs");
    const now = ms(event.at);
    // A writer admits a message it created now, that has not expired yet.
    if (ms(envelope.createdAt) > now) refuse("PEER_INVALID", event, "the message was created after its admission");
    if (ms(envelope.expiresAt) <= now) refuse("PEER_INVALID", event, "the message expired before its admission");
    if (this.draft.admittedCount >= limits.maxMessagesPerScope) limitReached(event, "maxMessagesPerScope");
    let recent = 0;
    for (const message of this.draft.allMessages())
      if (
        message.envelope.sender.participantId === sender &&
        ms(message.admittedAt ?? message.envelope.createdAt) > now - 60_000
      )
        recent++;
    if (recent >= limits.sendsPerMinute) limitReached(event, "sendsPerMinute");
    for (const recipient of envelope.recipients)
      if (this.draft.liveMessages(recipient).length >= limits.mailboxDepth)
        limitReached(event, "mailboxDepth", { participantId: recipient });
  }
}
