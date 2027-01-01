/**
 * `PeerService`, the one service behind every peer operation (ADR 0013, "One service"): the
 * engine's lifecycle calls, the peer tools on every route, checkpoint delivery, the delegation
 * bridge and the daemon's operator methods all call these functions, so their rules cannot drift.
 *
 * Types only. Workstream A implements it in the engine over the mailbox journal (#373, #375);
 * `FakePeerService` (`@orrery/testing`) is an in-memory stand-in for building and testing the tools,
 * checkpoint delivery and inspection before then.
 *
 * Every refusal is an `OrreryError` with a peer code (peers/errors.ts). A caller is always a
 * verified participant and generation that the engine bound to the calling session; nothing here
 * accepts a sender from an agent. Operator calls are authorized by the daemon's guard (`runs.read`
 * or `runs.control` on the scope's root run) before they reach the service.
 */
import type { PeerArtifactRef, PeerIntent, PeerMessageKind, PeerPriority } from "./envelope.js";
import type { PeerCancelledBy, PeerDeliveredVia, PeerDeliveryState } from "./delivery.js";
import type {
  PeerAttempt,
  PeerBinding,
  PeerBridgedOrigin,
  PeerCloseReason,
  PeerDeliveryMode,
  PeerParticipant,
  PeerPresence,
} from "./participant.js";
import type { PeerLimits } from "./limits.js";
import type { PeerMessageRecord } from "./reducer.js";
import type { PeerAction, PeerScope } from "./scope.js";

/** The verified caller of a participant operation: the engine's binding, never the agent's word. */
export interface PeerCaller {
  readonly scopeId: string;
  readonly participantId: string;
  readonly generation: number;
}

/**
 * What the engine registers when a step that joins a group opens its session.
 *
 * `scope` is checked, not trusted: for the `run` kind its `scopeId` must be
 * `peerRunScopeId(rootRunId)` (address.ts; the service derives it, because the node-free reducer
 * cannot hash), and a scope already open must be the same scope. Either mismatch is `PEER_INVALID`.
 */
export interface PeerRegistration {
  readonly scope: PeerScope;
  readonly binding: PeerBinding;
  readonly groups: readonly string[];
  readonly role?: string;
  readonly label: string;
  readonly ownerPrincipalId: string;
  readonly attempt: PeerAttempt;
  readonly can: readonly PeerAction[];
  readonly deliveryMode: PeerDeliveryMode;
  readonly steer: boolean;
  readonly inboxTurns: number;
  readonly bridged?: PeerBridgedOrigin;
  /**
   * The participant's effective limits (`resolveNodeCollaboration`), for the service that enforces
   * them. Absent: the service's own (the workspace's). Not journaled; re-given at every open.
   */
  readonly limits?: PeerLimits;
  /** Each of its groups' participant bound (`collaboration.groups.<name>.maxParticipants`). */
  readonly maxParticipants?: Readonly<Record<string, number>>;
}

/** One participant as another participant may see it: no credentials, sessions or content. */
export interface PeerDirectoryEntry {
  readonly participantId: string;
  readonly label: string;
  readonly role?: string;
  readonly nodeId?: string;
  /** Only the groups the caller shares with it. */
  readonly groups: readonly string[];
  readonly deliveryMode: PeerDeliveryMode;
  readonly presence: PeerPresence;
  /** It accepts steer messages (#1854). */
  readonly steer: boolean;
  /** It may be sent to: it grants `receive` and is not closed. */
  readonly receives: boolean;
}

export interface PeerPage<T> {
  readonly items: readonly T[];
  /** Absent on the last page. Opaque. */
  readonly nextCursor?: string;
}

/** A send, as the tool layer turns `peer_send` arguments into it. */
export interface PeerSendInput {
  readonly to: readonly string[];
  readonly body: string;
  readonly kind?: PeerMessageKind;
  readonly priority?: PeerPriority;
  readonly intent?: PeerIntent;
  readonly inReplyTo?: string;
  readonly threadId?: string;
  readonly artifactRefs?: readonly PeerArtifactRef[];
  /** The agent's key, or the tool layer's derived one (`derivedPeerIdempotencyKey`). Always present. */
  readonly idempotencyKey: string;
}

/** The admission acknowledgment: the message is durable. Not receipt. */
export interface PeerSendResult {
  readonly messageId: string;
  /** The key was used before for the same content: this is that message, not a new one. */
  readonly replayed: boolean;
  readonly recipients: number;
  /** ISO 8601. */
  readonly expiresAt: string;
}

/** A message as handed to its recipient: the verified sender and the permitted references only. */
export interface PeerHandedMessage {
  readonly messageId: string;
  readonly sender: { readonly participantId: string; readonly label: string; readonly role?: string };
  readonly kind: PeerMessageKind;
  readonly priority: PeerPriority;
  readonly intent: PeerIntent;
  /** ISO 8601. */
  readonly createdAt: string;
  readonly inReplyTo?: string;
  readonly threadId?: string;
  readonly body: string;
  /** References the recipient's run may read; the others are dropped. */
  readonly artifactRefs: readonly PeerArtifactRef[];
  /** References dropped because the recipient may not read them, or they cannot cross daemons. */
  readonly droppedRefs: number;
  /** Handed over before by a claim that may have reached the agent: a possible duplicate. */
  readonly redelivery: boolean;
}

/** One claim's batch. Empty when nothing waits; then there is no claim to confirm. */
export interface PeerClaimBatch {
  readonly claimId?: string;
  readonly messages: readonly PeerHandedMessage[];
  /** Pending deliveries left after this batch. */
  readonly remaining: number;
}

export interface PeerAckResult {
  readonly acknowledged: readonly string[];
  /** Ids that are not this participant's received messages: unknown, hidden, not yet received or already terminal. */
  readonly notAcknowledged: readonly string[];
}

export type PeerWaitOutcome =
  | { readonly outcome: "ready"; readonly pending: number }
  /** The time passed with nothing waiting. An answer, never an error. */
  | { readonly outcome: "timeout" }
  /** The wait's signal aborted (the turn ended or was cancelled). */
  | { readonly outcome: "cancelled" };

/** A participant as an operator sees it: the journal's record, its presence and its queue. */
export interface PeerParticipantSnapshot {
  readonly participant: PeerParticipant;
  readonly presence: PeerPresence;
  /** Live deliveries queued for it; `null` when this daemon cannot know (a run driven elsewhere). */
  readonly queueDepth: number | null;
  /** ISO 8601: the oldest pending delivery's admission; `null` when unknown, absent when none. */
  readonly oldestPendingAt?: string | null;
  /** ISO 8601: its last receipt. */
  readonly lastReceivedAt?: string;
}

export interface PeerMessageFilter {
  /** Messages it sent or is a recipient of. */
  readonly participantId?: string;
  /** Messages with at least one delivery in this state. */
  readonly state?: PeerDeliveryState;
  readonly cursor?: string;
  readonly limit?: number;
}

/** Who cancels: the sending participant (its current generation), or an operator. */
export type PeerCancelActor =
  | { readonly kind: Extract<PeerCancelledBy, "sender">; readonly caller: PeerCaller }
  | { readonly kind: Extract<PeerCancelledBy, "operator">; readonly principalId: string };

/** A change to a scope's journal, for `peers.changed` and waiting tools. Names nothing else. */
export interface PeerChange {
  readonly scopeId: string;
  readonly seq: number;
}

export interface PeerService {
  // The engine's lifecycle calls, under the run's lease fence.
  /**
   * Register a participant, or return the one this binding already has if it is still open.
   * Returning the existing one is only for a registration that names the same groups, binding,
   * role, label, owner, actions, steer opt-in, inbox turns and bridge origin; any other is refused
   * with `PEER_INVALID` and changes nothing (it never replaces the record, least of all whose
   * `peers.use` grant applies). A new attempt or delivery mode is `advanceGeneration`'s, not a
   * mismatch. A closed participant is `PEER_CLOSED`.
   */
  register(input: PeerRegistration): Promise<PeerParticipant>;
  /** A new attempt or replaced session: generation + 1; the old generation's claims lapse. */
  advanceGeneration(input: {
    readonly scopeId: string;
    readonly participantId: string;
    readonly attempt: PeerAttempt;
    readonly deliveryMode: PeerDeliveryMode;
  }): Promise<PeerParticipant>;
  /** Close a participant; its pending deliveries become `undeliverable`. Closing twice is a no-op. */
  close(input: {
    readonly scopeId: string;
    readonly participantId: string;
    readonly reason: PeerCloseReason;
  }): Promise<void>;

  // A participant's own operations (the five tools, checkpoint delivery, steering).
  discover(
    caller: PeerCaller,
    page?: { readonly cursor?: string; readonly limit?: number },
  ): Promise<PeerPage<PeerDirectoryEntry>>;
  send(caller: PeerCaller, input: PeerSendInput): Promise<PeerSendResult>;
  /**
   * Lease the lowest pending deliveries (high priority first within the queue), bounded by count and
   * bytes. A claim with anything claimable always hands over at least one message, even one larger
   * than `maxBytes`, so a message under `maxBodyBytes` is never stranded by a smaller batch bound.
   */
  claim(
    caller: PeerCaller,
    options: { readonly via: PeerDeliveredVia; readonly maxMessages?: number; readonly maxBytes?: number },
  ): Promise<PeerClaimBatch>;
  /** The batch reached the consumer: its deliveries are `received`. */
  confirm(caller: PeerCaller, claimId: string): Promise<void>;
  /**
   * The batch did not reach the consumer, or may have: back to `pending`, marked when it may have.
   * Claimable again after a backoff, or at once with `unused` (#1890): the batch never left Orrery,
   * so retrying it cannot loop on a consumer that failed it (only with `mayHaveReached: false`).
   */
  release(
    caller: PeerCaller,
    claimId: string,
    options: { readonly mayHaveReached: boolean; readonly unused?: boolean },
  ): Promise<void>;
  /**
   * A `pull` participant's (#1890, a principal participant) messages it has received and not yet
   * acknowledged, lowest sequence first, handed over again flagged `redelivery` and bounded by count
   * and bytes as a claim is (always at least one, when any). Writes nothing: no claim is made and no
   * delivery attempt is spent, so a batch whose answer never reached the reader is read again,
   * under the same ids, until it is acknowledged. `remaining` counts the unacknowledged ones left
   * after this batch plus the claimable pending ones. Any other participant is refused
   * (`PEER_UNSUPPORTED`): a step's received messages are never handed over twice.
   */
  unacknowledged(
    caller: PeerCaller,
    options?: { readonly maxMessages?: number; readonly maxBytes?: number },
  ): Promise<{ readonly messages: readonly PeerHandedMessage[]; readonly remaining: number }>;
  acknowledge(caller: PeerCaller, messageIds: readonly string[]): Promise<PeerAckResult>;
  /**
   * Resolve when a delivery is claimable (`ready`), the time passes (`timeout`), or `signal` aborts
   * (`cancelled`). The caller is checked again whenever the wait wakes: if a newer generation takes
   * the participant mid-wait it rejects with `PEER_STALE`, and if the participant closes with
   * `PEER_CLOSED`, at once rather than at its timeout. A superseded session is never told `ready`.
   */
  wait(
    caller: PeerCaller,
    options: { readonly timeoutMs: number; readonly signal?: AbortSignal },
  ): Promise<PeerWaitOutcome>;

  // Operator reads and control, already authorized on the scope's root run.
  participants(scopeId: string): Promise<readonly PeerParticipantSnapshot[]>;
  /** Metadata and per-recipient state; bodies are left out (`envelope.body` is empty). */
  messages(scopeId: string, filter?: PeerMessageFilter): Promise<PeerPage<PeerMessageRecord>>;
  /** One message with its body, or `undefined` (never a different answer for a hidden one). */
  message(scopeId: string, messageId: string): Promise<PeerMessageRecord | undefined>;
  /** Cancel every live delivery. Refused with `PEER_STATE` once every delivery is past receipt. */
  cancel(scopeId: string, messageId: string, actor: PeerCancelActor): Promise<void>;

  /** Changes to any scope, after they are durable. Returns the unsubscribe. */
  onChange(listener: (change: PeerChange) => void): () => void;

  /**
   * Presence-only changes (#2254): an open participant's presence may have changed (a turn began or
   * ended, a blocking `inbox_wait` began or ended, its step took or let go of its session) with
   * nothing written to the journal. Coalesced per scope, so a busy agent does not flood: at most one
   * per scope per interval, and always one after the last change of a burst. `seq` is the scope's
   * last journal sequence as the service knows it, so it can repeat an `onChange`'s. Never told to
   * `onChange` listeners, whose callers act on journal writes. Optional: a service with no live
   * presence has none to tell. Returns the unsubscribe.
   */
  onPresenceChange?(listener: (change: PeerChange) => void): () => void;
}
