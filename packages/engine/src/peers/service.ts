/**
 * `JournalPeerService` (#373, #375; ADR 0013 "One service"): the `PeerService` every peer operation
 * calls (the engine's lifecycle, the peer tools on every route, checkpoint delivery, the delegation
 * bridge and the daemon's operator methods), over the scope's `MailboxJournal`.
 *
 * State is the journal. Every write is one event decided against the scope's folded state at the
 * `seq` it will take and checked by the reducer (with the participant's limits), then appended
 * durably before the caller is answered; nothing in memory is authoritative. What this class keeps
 * in memory is advisory and rebuilt on demand: each participant's limits and group bounds as last
 * registered (the workspace's after a restart, until the step opens again), in-process waiters,
 * and change listeners.
 *
 * Every caller is a verified participant and generation that the engine bound to the calling
 * session (`PeerCaller`): nothing here accepts a sender from an agent. Three checks run at every
 * participant operation and are never cached:
 * - the journal's: the participant is open and the caller holds its current generation;
 * - the node's grant (`can`), which the participant was registered with;
 * - the run owner's live grant: `authorize`, asked before each operation (the daemon checks the
 *   owner's current credential for `peers.use`).
 * The run lease is the daemon-level fence: `guard` runs under the journal's lock just before an
 * event is written, so a process that lost a run's lease cannot append for its participants. A
 * call made on a session's authority adds its own fence there (`withPeerWriteFence`): its token and
 * turn are checked at the write itself, so a call whose authority ended appends nothing.
 *
 * Hidden equals missing: a participant outside every group the caller is in, or a message the
 * caller neither sent nor receives, is `PEER_NOT_FOUND` exactly as one that does not exist.
 */
import {
  claimablePeerDeliveries,
  duePeerSweep,
  heldPeerIdempotencyKey,
  livePeerDeliveries,
  newId,
  OrreryError,
  PEER_LIVE_DELIVERY_STATES,
  PEER_SUPPORTED_BINDING_KINDS,
  PEER_SUPPORTED_DELIVERY_MODES,
  PEER_SUPPORTED_SCOPE_KINDS,
  PeerParticipantSchema,
  bridgedPeerParticipantId,
  peerBodyBytes,
  peerContentHash,
  peerMessageInvolves,
  peerParticipantId,
  peerRunScopeId,
  principalPeerParticipantId,
  resolvePeerLimits,
  sharedPeerGroups,
  type PeerAckResult,
  type PeerArtifactRef,
  type PeerBindingKind,
  type PeerCaller,
  type PeerCancelActor,
  type PeerChange,
  type PeerClaimBatch,
  type PeerDeliveredVia,
  type PeerDirectoryEntry,
  type PeerErrorCode,
  type PeerEventDraft,
  type PeerHandedMessage,
  type PeerLimits,
  type PeerLimitsInput,
  type PeerMessageFilter,
  type PeerMessageRecord,
  type PeerPage,
  type PeerParticipant,
  type PeerParticipantSnapshot,
  type PeerPresence,
  type PeerProvenance,
  type PeerRegistration,
  type PeerScopeState,
  type PeerSendInput,
  type PeerSendResult,
  type PeerService,
  type PeerWaitOutcome,
} from "@orrery/core";
import type { MailboxJournal } from "@orrery/store";
import { outsidePeerWriteFence, peerWriteFence } from "./write-fence.js";

/** The participant operations the run owner's live grant is asked for. */
export type PeerOperation =
  "register" | "discover" | "send" | "claim" | "confirm" | "acknowledge" | "cancel" | "wait" | "dereference";

/**
 * What `authorize` is asked: may this scope's owner's runs still collaborate, for this operation;
 * or, for a principal participant (#1890), may that principal still participate in this scope.
 */
export interface PeerAuthorityCheck {
  readonly operation: PeerOperation;
  readonly scopeId: string;
  readonly rootRunId: string;
  /**
   * The root run's recorded starter: whose `peers.use` the participant runs under. For a principal
   * participant, that principal itself, whose `peers.participate` it runs under.
   */
  readonly ownerPrincipalId: string;
  readonly participantId?: string;
  /** The participant's binding kind. Absent: `step`. */
  readonly binding?: PeerBindingKind;
}

/** A bounded audit fact: ids, codes and reasons, never a body. */
export interface PeerAuditFact {
  readonly action: "admitted" | "refused" | "cancelled" | "revoked";
  readonly scopeId: string;
  readonly participantId?: string;
  readonly messageId?: string;
  readonly recipients?: number;
  readonly code?: string;
  readonly reason?: string;
  /** For an operator's cancel. */
  readonly principalId?: string;
}

/** A participant's lifecycle, for the participant capability tokens (#1855): revoke what it held. */
export interface PeerLifecycleEvent {
  readonly kind: "generation" | "closed";
  readonly scopeId: string;
  readonly participantId: string;
  /** The generation now (for `generation`), or the last one (for `closed`). */
  readonly generation: number;
}

/** What the service itself knows of an open participant's presence (#2254). */
export interface PeerPresenceFacts {
  /** A blocking `inbox_wait` of the participant's current generation is waiting in this process. */
  readonly waiting: boolean;
}

export interface JournalPeerServiceOptions {
  readonly journal: MailboxJournal;
  /** Milliseconds since the epoch. Default `Date.now`. */
  readonly clock?: () => number;
  /** The workspace's limits (`collaboration.limits`), for a participant registered without its own. */
  readonly limits?: PeerLimitsInput;
  /**
   * The run owner's live grant (`peers.use`), asked before every participant operation. Throws to
   * refuse (`PEER_FORBIDDEN`). Absent: every operation is allowed (tests).
   */
  readonly authorize?: (check: PeerAuthorityCheck) => Promise<void>;
  /** The run-lease fence, called under the journal's lock with the run the write is for. Throws to refuse. */
  readonly guard?: (runId: string) => void;
  /**
   * An open participant's presence, computed now from what the live process holds (#2254):
   * `createPeerRuntime` wires `livePeerPresence`. `facts` is what only this service knows: whether
   * a blocking `inbox_wait` of the participant's current generation is waiting here. A source that
   * throws answers `unknown`. Absent: `unknown` for every open participant (tests).
   */
  readonly presence?: (participant: PeerParticipant, facts: PeerPresenceFacts) => PeerPresence | Promise<PeerPresence>;
  /**
   * The shortest gap between two presence-only changes told for one scope (`onPresenceChange`,
   * #2254): a burst inside it is told once, at its end. Default 500 ms.
   */
  readonly presenceIntervalMs?: number;
  /** Bounded facts for the daemon's audit log. */
  readonly audit?: (fact: PeerAuditFact) => void;
  /** Redact a body with the run's secret values before it is stored. Default: as given. */
  readonly redact?: (scopeId: string, body: string) => string;
  /** The pinned workflow and configuration a participant's messages are admitted under. */
  readonly provenance?: (participant: PeerParticipant) => Omit<PeerProvenance, "group">;
  /**
   * Whether `viewer`'s run may read an artifact reference (the ancestry rule). Asked at admission
   * for the sender and at every hand-over for the recipient. Fails closed: absent, no reference is
   * readable, so a message that names one is refused (`PEER_NOT_FOUND`) and a stored one is handed
   * over without it. Plain messages are unaffected.
   */
  readonly artifactVisible?: (ref: PeerArtifactRef, viewer: PeerParticipant) => Promise<boolean> | boolean;
  /** Backoff per attempt before a released claim's deliveries may be claimed again. Default 1 s. */
  readonly backoffMs?: number;
  /** A participant advanced or closed (token revocation, #1855). */
  readonly onLifecycle?: (event: PeerLifecycleEvent) => void;
}

const DEFAULT_PROVENANCE: Omit<PeerProvenance, "group"> = {
  workflowId: "unknown",
  workflowVersion: "unknown",
  configurationGeneration: "unknown",
};

const refuse = (code: PeerErrorCode, message: string, details?: Record<string, unknown>): never => {
  throw new OrreryError(code, message, details);
};
const notFound = (): never => refuse("PEER_NOT_FOUND", "no such peer or message");

const MAX_DIRECTORY_PAGE = 100;
const MAX_MESSAGES_PAGE = 200;
/** `presenceIntervalMs`'s default. */
const PRESENCE_INTERVAL_MS = 500;

interface Waiter {
  readonly scopeId: string;
  readonly participantId: string;
  /** The generation that waits: a later generation's presence is not this wait's. */
  readonly generation: number;
  readonly wake: () => void;
}

export class JournalPeerService implements PeerService {
  readonly limits: PeerLimits;
  private readonly clock: () => number;
  /** Advisory: each participant's limits and group bounds as last registered. */
  private readonly seats = new Map<
    string,
    { limits: PeerLimits; maxParticipants?: Readonly<Record<string, number>> }
  >();
  private readonly listeners = new Set<(change: PeerChange) => void>();
  private readonly presenceListeners = new Set<(change: PeerChange) => void>();
  /**
   * Scopes inside a presence interval (`presenceChanged`): one presence-only change was told at its
   * start, and `pending` says another is due at its end. An entry lives only for its interval.
   */
  private readonly presenceWindows = new Map<string, { pending: boolean }>();
  private readonly waiters = new Set<Waiter>();

  constructor(private readonly options: JournalPeerServiceOptions) {
    this.clock = options.clock ?? Date.now;
    this.limits = resolvePeerLimits(options.limits);
  }

  // -------------------------------------------------------------- lifecycle

  async register(input: PeerRegistration): Promise<PeerParticipant> {
    if (!PEER_SUPPORTED_SCOPE_KINDS.includes(input.scope.kind))
      refuse("PEER_UNSUPPORTED", `scope kind "${input.scope.kind}" is reserved`);
    if (input.scope.kind !== "run") return notFound();
    if (!PEER_SUPPORTED_BINDING_KINDS.includes(input.binding.kind))
      return refuse("PEER_UNSUPPORTED", `binding kind "${input.binding.kind}" is reserved`);
    if (!PEER_SUPPORTED_DELIVERY_MODES.includes(input.deliveryMode))
      refuse("PEER_UNSUPPORTED", `delivery mode "${input.deliveryMode}" is reserved`);
    const { scopeId, rootRunId } = input.scope;
    // The scope id is the one its root run derives, never the caller's word.
    if (scopeId !== peerRunScopeId(rootRunId))
      refuse("PEER_INVALID", "the scope id is not the one its root run derives", { scopeId });
    const binding = input.binding;
    if (binding.kind === "principal") {
      // A principal participant (#1890): bound to a coordinator thread, under its own principal's
      // grant, receiving by pull, never bridged, and only into a scope its steps already opened.
      if (binding.threadId === undefined)
        return refuse("PEER_UNSUPPORTED", "a principal participant with no coordinator thread is reserved");
      if (input.ownerPrincipalId !== binding.principalId)
        refuse("PEER_INVALID", "a principal participant runs under its own principal");
      if (input.deliveryMode !== "pull" || input.bridged)
        refuse("PEER_INVALID", "a principal participant receives by pull and is never bridged");
      if (!(await this.options.journal.state(scopeId)).scope) return notFound();
    } else if (input.deliveryMode === "pull") refuse("PEER_INVALID", "only a principal participant receives by pull");
    await this.authorize({
      operation: "register",
      scopeId,
      rootRunId,
      ownerPrincipalId: input.ownerPrincipalId,
      ...(binding.kind === "principal" ? { binding: "principal" as const } : {}),
    });
    const participantId =
      binding.kind === "principal"
        ? principalPeerParticipantId(scopeId, binding.principalId, binding.threadId!)
        : input.bridged
          ? bridgedPeerParticipantId(scopeId, input.bridged.workspaceId, input.bridged.remoteParticipantId)
          : peerParticipantId(scopeId, binding.delegationId);
    this.seats.set(participantId, {
      limits: input.limits ?? this.limits,
      ...(input.maxParticipants ? { maxParticipants: input.maxParticipants } : {}),
    });
    const guard = this.guardFor(binding.kind === "step" ? binding.runId : undefined);
    // The scope's first event, once.
    await this.options.journal.append(
      scopeId,
      (state) => {
        if (!state.scope) return { type: "scope.opened", at: this.at(state), version: 1, scope: input.scope };
        if (canonical(state.scope) !== canonical(input.scope))
          refuse("PEER_INVALID", "the scope does not match the one this scope id was opened with", { scopeId });
        return undefined;
      },
      guard ? { guard } : {},
    );
    let registered: PeerParticipant | undefined;
    const { event, state } = await this.options.journal.append(
      scopeId,
      (state) => {
        const existing = Object.hasOwn(state.participants, participantId)
          ? state.participants[participantId]
          : undefined;
        if (existing?.state === "closed") refuse("PEER_CLOSED", "the participant is closed and does not reopen");
        if (existing) {
          // The same registration again returns it; one naming other attributes changes nothing.
          if (!sameRegistration(existing, input))
            refuse("PEER_INVALID", "the participant is registered with different attributes", { participantId });
          registered = existing;
          return undefined;
        }
        for (const group of input.groups) {
          const bound = input.maxParticipants?.[group];
          if (bound === undefined) continue;
          const open = Object.values(state.participants).filter(
            (p) => p.state === "registered" && p.groups.includes(group),
          ).length;
          if (open >= bound)
            refuse("PEER_LIMIT", `group ${group} already holds ${bound} participants`, {
              limit: "maxParticipants",
              group,
            });
        }
        registered = PeerParticipantSchema.parse({
          participantId,
          scopeId,
          groups: [...input.groups],
          binding,
          ...(input.role ? { role: input.role } : {}),
          label: input.label,
          ownerPrincipalId: input.ownerPrincipalId,
          generation: 1,
          attempt: input.attempt,
          can: [...input.can],
          deliveryMode: input.deliveryMode,
          steer: input.steer,
          inboxTurns: input.inboxTurns,
          ...(input.bridged ? { bridged: input.bridged } : {}),
          state: "registered",
          registeredAt: this.at(state),
        });
        return { type: "participant.registered", at: this.at(state), participant: registered };
      },
      guard ? { guard } : {},
    );
    if (event) this.changed(scopeId, state.nextSeq - 1);
    return registered!;
  }

  async advanceGeneration(input: Parameters<PeerService["advanceGeneration"]>[0]): Promise<PeerParticipant> {
    const current = await this.participant(input.scopeId, input.participantId);
    if (!PEER_SUPPORTED_DELIVERY_MODES.includes(input.deliveryMode))
      refuse("PEER_UNSUPPORTED", `delivery mode "${input.deliveryMode}" is reserved`);
    let next: PeerParticipant | undefined;
    const { state } = await this.append(
      input.scopeId,
      (state) => {
        const now = state.participants[input.participantId] ?? notFound();
        if (now.state === "closed") refuse("PEER_CLOSED", "the participant is closed");
        next = { ...now, generation: now.generation + 1, attempt: input.attempt, deliveryMode: input.deliveryMode };
        return {
          type: "participant.generation",
          at: this.at(state),
          participantId: input.participantId,
          generation: now.generation + 1,
          attempt: input.attempt,
          deliveryMode: input.deliveryMode,
        };
      },
      current,
    );
    this.options.onLifecycle?.({
      kind: "generation",
      scopeId: input.scopeId,
      participantId: input.participantId,
      generation: next!.generation,
    });
    return state.participants[input.participantId] ?? next!;
  }

  async close(input: Parameters<PeerService["close"]>[0]): Promise<void> {
    const current = await this.participant(input.scopeId, input.participantId);
    if (current.state === "closed") return;
    const { event } = await this.append(
      input.scopeId,
      (state) => {
        const now = state.participants[input.participantId] ?? notFound();
        if (now.state === "closed") return undefined;
        return {
          type: "participant.closed",
          at: this.at(state),
          participantId: input.participantId,
          reason: input.reason,
        };
      },
      current,
      { wakeAll: true },
    );
    if (event)
      this.options.onLifecycle?.({
        kind: "closed",
        scopeId: input.scopeId,
        participantId: input.participantId,
        generation: current.generation,
      });
  }

  // ---------------------------------------------------- participant operations

  async discover(
    caller: PeerCaller,
    page: { cursor?: string; limit?: number } = {},
  ): Promise<PeerPage<PeerDirectoryEntry>> {
    const { state, participant } = await this.caller(caller, "discover");
    if (!participant.can.includes("discover")) refuse("PEER_FORBIDDEN", "this participant may not discover peers");
    const others = Object.values(state.participants)
      .filter((other) => other.participantId !== participant.participantId)
      .filter((other) => sharedPeerGroups(participant, other).length > 0)
      .sort((a, b) => compare(a.registeredAt, b.registeredAt) || compare(a.participantId, b.participantId));
    const entries = await Promise.all(
      others.map(async (other): Promise<PeerDirectoryEntry> => ({
        participantId: other.participantId,
        label: other.label,
        ...(other.role ? { role: other.role } : {}),
        ...(other.binding.kind === "step" ? { nodeId: other.binding.nodeId } : {}),
        groups: sharedPeerGroups(participant, other),
        deliveryMode: other.deliveryMode,
        presence: await this.presenceOf(other),
        steer: other.steer,
        receives: other.state === "registered" && other.can.includes("receive") && other.deliveryMode !== "none",
      })),
    );
    return paged(entries, page.cursor, Math.min(page.limit ?? 50, MAX_DIRECTORY_PAGE));
  }

  async send(caller: PeerCaller, input: PeerSendInput): Promise<PeerSendResult> {
    try {
      const result = await this.admit(caller, input);
      if (!result.replayed)
        this.audit({
          action: "admitted",
          scopeId: caller.scopeId,
          participantId: caller.participantId,
          messageId: result.messageId,
          recipients: result.recipients,
        });
      return result;
    } catch (error) {
      this.audit({
        action: "refused",
        scopeId: caller.scopeId,
        participantId: caller.participantId,
        code: error instanceof OrreryError ? error.code : "INTERNAL",
        ...(error instanceof OrreryError && typeof error.details?.limit === "string"
          ? { reason: error.details.limit }
          : {}),
      });
      throw error;
    }
  }

  private async admit(caller: PeerCaller, input: PeerSendInput): Promise<PeerSendResult> {
    const { participant: sender } = await this.caller(caller, "send");
    if (!sender.can.includes("send")) refuse("PEER_FORBIDDEN", "this participant may not send");
    const limits = this.limitsOf(sender);
    const artifactRefs = [...(input.artifactRefs ?? [])];
    const content = {
      recipients: input.to,
      kind: input.kind ?? "note",
      priority: input.priority ?? "normal",
      intent: input.intent ?? "inbox",
      body: input.body,
      ...(input.inReplyTo ? { inReplyTo: input.inReplyTo } : {}),
      ...(input.threadId ? { threadId: input.threadId } : {}),
      artifactRefs,
    } as const;
    const contentHash = peerContentHash(content);
    // Bounds that need no state, refused before any write or artifact lookup.
    const recipients = [...input.to];
    if (recipients.length === 0) refuse("PEER_INVALID", "a message needs a recipient");
    if (new Set(recipients).size !== recipients.length) refuse("PEER_INVALID", "a recipient is listed twice");
    if (recipients.length > limits.maxFanOut) limitReached("maxFanOut");
    if (peerBodyBytes(input.body) > limits.maxBodyBytes) limitReached("maxBodyBytes");
    if (artifactRefs.length > limits.maxArtifactRefs) limitReached("maxArtifactRefs");
    // Holding an artifact id grants nothing: the sender must be able to read what it refers to.
    for (const ref of artifactRefs) if (!(await this.visible(ref, sender))) notFound();
    const body = this.options.redact ? this.options.redact(caller.scopeId, input.body) : input.body;
    const provenance = this.options.provenance?.(sender) ?? DEFAULT_PROVENANCE;

    let result: PeerSendResult | undefined;
    await this.append(
      caller.scopeId,
      (state) => {
        const current = this.check(state, caller);
        const at = this.at(state);
        const held = heldPeerIdempotencyKey(state, current.participantId, input.idempotencyKey, Date.parse(at));
        if (held) {
          if (held.contentHash !== contentHash)
            refuse("PEER_IDEMPOTENCY_CONFLICT", "the idempotency key was used for different content", {
              messageId: held.messageId,
              sameContent: false,
            });
          const original = state.messages[held.messageId]!.envelope;
          result = {
            messageId: original.messageId,
            replayed: true,
            recipients: original.recipients.length,
            expiresAt: original.expiresAt,
          };
          return undefined;
        }
        const targets = recipients.map((id) => {
          const target = state.participants[id];
          // Hidden equals missing: a peer outside every group the sender is in does not exist for it.
          if (!target || id === current.participantId || sharedPeerGroups(current, target).length === 0)
            return notFound();
          if (target.state === "closed") refuse("PEER_CLOSED", "the recipient is closed");
          if (!target.can.includes("receive") || target.deliveryMode === "none")
            refuse("PEER_FORBIDDEN", "the recipient does not receive messages");
          return target;
        });
        const group = current.groups.find((name) => targets.every((target) => target.groups.includes(name)));
        if (!group) refuse("PEER_FORBIDDEN", "the recipients do not share one group with the sender");
        for (const reference of [input.inReplyTo, input.threadId]) {
          if (!reference) continue;
          const referenced = state.messages[reference];
          if (!referenced || !peerMessageInvolves(referenced, current.participantId)) notFound();
        }
        const now = Date.parse(at);
        const messageId = newId("msg", now);
        const envelope = {
          v: 1 as const,
          messageId,
          scopeId: caller.scopeId,
          sender: { participantId: current.participantId, generation: current.generation },
          recipients,
          ...(input.inReplyTo ? { inReplyTo: input.inReplyTo } : {}),
          ...(input.threadId ? { threadId: input.threadId } : {}),
          kind: content.kind,
          priority: content.priority,
          intent: content.intent,
          createdAt: at,
          expiresAt: new Date(now + limits.ttlMs).toISOString(),
          body,
          artifactRefs,
          idempotencyKey: input.idempotencyKey,
          contentHash,
          provenance: { ...provenance, group: group! },
        };
        result = { messageId, replayed: false, recipients: recipients.length, expiresAt: envelope.expiresAt };
        return {
          type: "message.admitted",
          at,
          envelope,
          deliveries: recipients.map((recipient) => ({
            recipient,
            seq: Object.hasOwn(state.nextRecipientSeq, recipient) ? state.nextRecipientSeq[recipient]! : 0,
          })),
          // Journal data: how long this key is held, so a replay holds it exactly as this writer did.
          idempotencyRetentionMs: limits.idempotencyRetentionMs,
        };
      },
      sender,
      { limits, wake: recipients },
    );
    return result!;
  }

  async claim(
    caller: PeerCaller,
    options: { via: PeerDeliveredVia; maxMessages?: number; maxBytes?: number },
  ): Promise<PeerClaimBatch> {
    const { participant } = await this.caller(caller, "claim");
    if (!participant.can.includes("receive") || participant.deliveryMode === "none")
      refuse("PEER_FORBIDDEN", "this participant does not receive messages");
    if (options.via === "tools" && participant.deliveryMode !== "tools" && participant.deliveryMode !== "pull")
      refuse("PEER_UNSUPPORTED", "this participant has no tools");
    // A principal participant (#1890) pulls its inbox through the daemon's tools, and only so.
    if (participant.deliveryMode === "pull" && options.via !== "tools")
      refuse("PEER_UNSUPPORTED", "a principal participant reads only through the daemon's tools");
    // In-turn steering (#1854) is only for a participant whose node opted in.
    if (options.via === "steer" && !participant.steer)
      refuse("PEER_FORBIDDEN", "this participant does not accept steering");
    const limits = this.limitsOf(participant);
    const attempts = { maxDeliveryAttempts: limits.maxDeliveryAttempts };
    await this.sweep(caller.scopeId);
    const maxMessages = Math.min(options.maxMessages ?? limits.maxBatchMessages, limits.maxBatchMessages);
    const maxBytes = Math.min(options.maxBytes ?? limits.maxBatchBytes, limits.maxBatchBytes);
    // Deliveries whose attempts are spent fail first, one event each.
    for (;;) {
      const { event } = await this.append(
        caller.scopeId,
        (state) => {
          const spent = duePeerSweep(state, this.clock(), attempts).failed.find(
            ({ recipient }) => recipient === participant.participantId,
          );
          return spent
            ? { type: "message.failed", at: this.at(state), messageId: spent.messageId, recipient: spent.recipient }
            : undefined;
        },
        participant,
        { limits },
      );
      if (!event) break;
    }
    const now = this.clock();
    const claimId = newId("pcl", now);
    let picked: PeerMessageRecord[] = [];
    const { event, state } = await this.append(
      caller.scopeId,
      (state) => {
        const current = this.check(state, caller);
        if (options.via === "steer" && !current.steer)
          refuse("PEER_FORBIDDEN", "this participant does not accept steering");
        const at = this.at(state);
        picked = [];
        let bytes = 0;
        for (const { message } of claimablePeerDeliveries(state, current.participantId, Date.parse(at), attempts)) {
          // A steer claim takes only messages sent as steer requests; an inbox message is never
          // reserved for a running turn. Checkpoint and tool claims take both.
          if (options.via === "steer" && message.envelope.intent !== "steer") continue;
          if (picked.length >= maxMessages) break;
          const size = peerBodyBytes(message.envelope.body);
          if (picked.length > 0 && bytes + size > maxBytes) break;
          bytes += size;
          picked.push(message);
        }
        if (picked.length === 0) return undefined;
        return {
          type: "message.claimed",
          at,
          recipient: current.participantId,
          generation: current.generation,
          claimId,
          via: options.via,
          messageIds: picked.map((m) => m.envelope.messageId),
          deadline: new Date(Date.parse(at) + limits.claimTtlMs).toISOString(),
        };
      },
      participant,
      { limits },
    );
    const remaining = claimablePeerDeliveries(state, participant.participantId, this.clock(), attempts).filter(
      ({ message }) => options.via !== "steer" || message.envelope.intent === "steer",
    ).length;
    if (!event) return { messages: [], remaining };
    const handed = await Promise.all(
      picked.map((message) => this.hand(state, state.messages[message.envelope.messageId]!, participant)),
    );
    return { claimId, messages: handed, remaining };
  }

  async confirm(caller: PeerCaller, claimId: string): Promise<void> {
    const { participant } = await this.caller(caller, "confirm");
    await this.append(
      caller.scopeId,
      (state) => {
        const current = this.check(state, caller);
        const held = this.claimed(state, current, claimId);
        if (held.length === 0) refuse("PEER_STALE", "the claim is unknown, lapsed or of another generation");
        return {
          type: "message.received",
          at: this.at(state),
          recipient: current.participantId,
          generation: current.generation,
          claimId,
          messageIds: held,
        };
      },
      participant,
    );
  }

  async release(
    caller: PeerCaller,
    claimId: string,
    options: { mayHaveReached: boolean; unused?: boolean },
  ): Promise<void> {
    const { participant } = await this.caller(caller, "confirm");
    // A batch that never left Orrery (#1890) is claimable again at once; anything else backs off.
    const backoff = options.unused && !options.mayHaveReached ? 0 : (this.options.backoffMs ?? 1_000);
    await this.append(
      caller.scopeId,
      (state) => {
        const current = this.check(state, caller);
        const held = this.claimed(state, current, claimId);
        if (held.length === 0) refuse("PEER_STALE", "the claim is unknown, lapsed or of another generation");
        const attempts = Math.max(...held.map((id) => state.messages[id]!.deliveries[current.participantId]!.attempts));
        return {
          type: "message.claim-lapsed",
          at: this.at(state),
          recipient: current.participantId,
          claimId,
          notBefore: new Date(Date.parse(this.at(state)) + backoff * Math.max(attempts, 1)).toISOString(),
          mayHaveReached: options.mayHaveReached,
        };
      },
      participant,
      { wake: [participant.participantId] },
    );
  }

  async unacknowledged(
    caller: PeerCaller,
    options: { maxMessages?: number; maxBytes?: number } = {},
  ): Promise<{ messages: PeerHandedMessage[]; remaining: number }> {
    // Asked as a read of the inbox: the same live grant a claim needs.
    const { state, participant } = await this.caller(caller, "claim");
    // Only a principal participant's (#1890) received batch is ever handed over again: a step's
    // receipt stays exactly-once.
    if (participant.deliveryMode !== "pull")
      refuse("PEER_UNSUPPORTED", "only a principal participant reads its unacknowledged messages again");
    const limits = this.limitsOf(participant);
    const maxMessages = Math.min(options.maxMessages ?? limits.maxBatchMessages, limits.maxBatchMessages);
    const maxBytes = Math.min(options.maxBytes ?? limits.maxBatchBytes, limits.maxBatchBytes);
    const held = Object.values(state.messages)
      .flatMap((message) => {
        const delivery = message.deliveries[participant.participantId];
        return delivery?.state === "received" ? [{ message, seq: delivery.seq }] : [];
      })
      .sort((a, b) => a.seq - b.seq);
    const picked: PeerMessageRecord[] = [];
    let bytes = 0;
    for (const { message } of held) {
      if (picked.length >= maxMessages) break;
      const size = peerBodyBytes(message.envelope.body);
      if (picked.length > 0 && bytes + size > maxBytes) break;
      bytes += size;
      picked.push(message);
    }
    const pending = claimablePeerDeliveries(state, participant.participantId, this.clock(), {
      maxDeliveryAttempts: limits.maxDeliveryAttempts,
    }).length;
    const messages = await Promise.all(
      picked.map(async (message) => ({ ...(await this.hand(state, message, participant)), redelivery: true })),
    );
    return { messages, remaining: held.length - picked.length + pending };
  }

  async acknowledge(caller: PeerCaller, messageIds: readonly string[]): Promise<PeerAckResult> {
    const { participant } = await this.caller(caller, "acknowledge");
    let acknowledged: string[] = [];
    let notAcknowledged: string[] = [];
    await this.append(
      caller.scopeId,
      (state) => {
        const current = this.check(state, caller);
        acknowledged = [];
        notAcknowledged = [];
        const fresh: string[] = [];
        for (const id of new Set(messageIds)) {
          const delivery = state.messages[id]?.deliveries[current.participantId];
          if (delivery?.state === "received") fresh.push(id);
          if (delivery?.state === "received" || delivery?.state === "acknowledged") acknowledged.push(id);
          else notAcknowledged.push(id);
        }
        return fresh.length === 0
          ? undefined
          : {
              type: "message.acknowledged",
              at: this.at(state),
              recipient: current.participantId,
              generation: current.generation,
              messageIds: fresh,
            };
      },
      participant,
    );
    return { acknowledged, notAcknowledged };
  }

  async wait(caller: PeerCaller, options: { timeoutMs: number; signal?: AbortSignal }): Promise<PeerWaitOutcome> {
    const { participant } = await this.caller(caller, "wait");
    const limits = this.limitsOf(participant);
    const timeoutMs = Math.min(Math.max(options.timeoutMs, 0), limits.inboxWaitMaxMs);
    const ready = async (): Promise<PeerWaitOutcome | undefined> => {
      const state = await this.options.journal.state(caller.scopeId);
      this.check(state, caller);
      const pending = claimablePeerDeliveries(state, caller.participantId, this.clock(), {
        maxDeliveryAttempts: limits.maxDeliveryAttempts,
      }).length;
      return pending > 0 ? { outcome: "ready", pending } : undefined;
    };
    const now = await ready();
    if (now) return now;
    if (options.signal?.aborted) return { outcome: "cancelled" };
    return new Promise<PeerWaitOutcome>((resolve, reject) => {
      let done = false;
      const finish = (outcome: PeerWaitOutcome | Error) => {
        if (done) return;
        done = true;
        clearTimeout(timer);
        options.signal?.removeEventListener("abort", onAbort);
        this.waiters.delete(waiter);
        // The wait ended: its participant no longer reads `listening` (#2254).
        this.presenceChanged(caller.scopeId);
        if (outcome instanceof Error) reject(outcome);
        else resolve(outcome);
      };
      const onAbort = () => finish({ outcome: "cancelled" });
      const timer = setTimeout(() => finish({ outcome: "timeout" }), timeoutMs);
      const waiter: Waiter = {
        scopeId: caller.scopeId,
        participantId: caller.participantId,
        generation: caller.generation,
        wake: () => {
          ready().then(
            (outcome) => outcome && finish(outcome),
            (error: unknown) => finish(error instanceof Error ? error : new Error(String(error))),
          );
        },
      };
      this.waiters.add(waiter);
      // Its participant reads `listening` while this waits (#2254).
      this.presenceChanged(caller.scopeId);
      options.signal?.addEventListener("abort", onAbort, { once: true });
      // A message committed after the look above and before this waiter was added woke nobody: look again.
      waiter.wake();
    });
  }

  // ------------------------------------------------------------ operator reads

  async participants(scopeId: string): Promise<readonly PeerParticipantSnapshot[]> {
    const state = await this.options.journal.state(scopeId);
    const now = this.clock();
    return Promise.all(
      Object.values(state.participants).map(async (participant) => {
        const live = livePeerDeliveries(state, participant.participantId).filter(
          ({ message }) => Date.parse(message.envelope.expiresAt) > now,
        );
        let lastReceivedAt: string | undefined;
        for (const message of Object.values(state.messages)) {
          const delivery = message.deliveries[participant.participantId];
          if (delivery?.receivedVia && (!lastReceivedAt || delivery.updatedAt > lastReceivedAt))
            lastReceivedAt = delivery.updatedAt;
        }
        const oldest = live.map(({ message }) => message.envelope.createdAt).sort()[0];
        return {
          participant,
          presence: await this.presenceOf(participant),
          queueDepth: live.length,
          ...(oldest ? { oldestPendingAt: oldest } : {}),
          ...(lastReceivedAt ? { lastReceivedAt } : {}),
        };
      }),
    );
  }

  async messages(scopeId: string, filter: PeerMessageFilter = {}): Promise<PeerPage<PeerMessageRecord>> {
    const state = await this.options.journal.state(scopeId);
    const records = Object.values(state.messages)
      .filter((message) => !filter.participantId || peerMessageInvolves(message, filter.participantId))
      .filter((message) => !filter.state || Object.values(message.deliveries).some((d) => d.state === filter.state))
      .sort(
        (a, b) =>
          compare(a.envelope.createdAt, b.envelope.createdAt) || compare(a.envelope.messageId, b.envelope.messageId),
      )
      .map((message) => withoutBody(message));
    return pagedMessages(records, filter.cursor, Math.min(filter.limit ?? 50, MAX_MESSAGES_PAGE));
  }

  async message(scopeId: string, messageId: string): Promise<PeerMessageRecord | undefined> {
    const state = await this.options.journal.state(scopeId);
    const message = Object.hasOwn(state.messages, messageId) ? state.messages[messageId] : undefined;
    return message ? structuredClone(message) : undefined;
  }

  async cancel(scopeId: string, messageId: string, actor: PeerCancelActor): Promise<void> {
    let sender: PeerParticipant | undefined;
    if (actor.kind === "sender") {
      if (actor.caller.scopeId !== scopeId) notFound();
      sender = (await this.caller(actor.caller, "cancel")).participant;
    }
    const state = await this.options.journal.state(scopeId);
    if (!state.scope) notFound();
    await this.append(
      scopeId,
      (state) => {
        const message = state.messages[messageId] ?? notFound();
        if (actor.kind === "sender") {
          const current = this.check(state, actor.caller);
          if (message.envelope.sender.participantId !== current.participantId) notFound();
        }
        const live = Object.values(message.deliveries).filter((d) => PEER_LIVE_DELIVERY_STATES.includes(d.state));
        if (live.length === 0)
          refuse("PEER_STATE", "every delivery is already received or ended", {
            states: Object.values(message.deliveries).map((d) => d.state),
          });
        return {
          type: "message.cancelled",
          at: this.at(state),
          messageId,
          by: actor.kind,
          ...(actor.kind === "operator" ? { principalId: actor.principalId } : {}),
        };
      },
      sender,
      { wakeAll: true },
    );
    this.audit({
      action: "cancelled",
      scopeId,
      messageId,
      reason: actor.kind,
      ...(actor.kind === "operator"
        ? { principalId: actor.principalId }
        : { participantId: actor.caller.participantId }),
    });
  }

  /**
   * The owner's `peers.use` was revoked (a credential revoked or narrowed): close every open
   * participant of every scope that runs under `principalId`. Returns how many it closed.
   */
  async revokeOwner(principalId: string): Promise<number> {
    let closed = 0;
    for (const scopeId of await this.options.journal.list()) {
      const state = await this.options.journal.state(scopeId);
      for (const participant of Object.values(state.participants))
        if (participant.state === "registered" && participant.ownerPrincipalId === principalId)
          if (await this.revokeParticipant(scopeId, participant)) closed++;
    }
    return closed;
  }

  /** Wake the scope's waiters to look again (a backoff ended): nothing is written. */
  nudge(scopeId: string): void {
    for (const waiter of [...this.waiters]) if (waiter.scopeId === scopeId) waiter.wake();
  }

  onChange(listener: (change: PeerChange) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  onPresenceChange(listener: (change: PeerChange) => void): () => void {
    this.presenceListeners.add(listener);
    return () => this.presenceListeners.delete(listener);
  }

  /**
   * An open participant of `scopeId` may read a different presence now, with nothing written (#2254):
   * a blocking wait here began or ended, or its step's turn or session did (`PeerStepSeam`, through
   * `createPeerRuntime`). Told to `onPresenceChange` listeners at once, unless the scope is inside
   * an interval since the last one told: then once at the interval's end, however many came in it.
   * A journal change inside the interval makes that one unnecessary (its readers read presence too).
   */
  presenceChanged(scopeId: string): void {
    if (this.presenceListeners.size === 0) return;
    const open = this.presenceWindows.get(scopeId);
    if (open) {
      open.pending = true;
      return;
    }
    this.presenceWindows.set(scopeId, { pending: false });
    const close = () => {
      const ended = this.presenceWindows.get(scopeId);
      this.presenceWindows.delete(scopeId);
      if (ended?.pending) this.presenceChanged(scopeId);
    };
    const timer = setTimeout(close, this.options.presenceIntervalMs ?? PRESENCE_INTERVAL_MS);
    (timer as { unref?: () => void }).unref?.();
    this.tellPresence(scopeId);
  }

  private tellPresence(scopeId: string): void {
    this.options.journal.state(scopeId).then(
      (state) => {
        // Not the reading or writing call's own: never held to its fence.
        outsidePeerWriteFence(() => {
          const change = { scopeId, seq: Math.max(0, state.nextSeq - 1) };
          for (const listener of this.presenceListeners) {
            try {
              listener(change);
            } catch {
              // A listener's failure is its own.
            }
          }
        });
      },
      () => undefined,
    );
  }

  // ---------------------------------------------------------------- the sweeper

  /**
   * Make what time has decided visible in the journal: expire live deliveries whose message
   * outlived its time to live, and lapse claims past their deadline back to `pending` (marked as
   * possible duplicates: the hand-over may have reached the agent). Returns how many events it wrote.
   */
  async sweep(scopeId: string): Promise<number> {
    let written = 0;
    for (let i = 0; i < 10_000; i++) {
      const guard = this.guardFor(undefined);
      const { event } = await this.options.journal.append(
        scopeId,
        (state) => this.dueEvent(state),
        guard ? { guard } : {},
      );
      if (!event) break;
      written++;
      this.changed(scopeId, event.seq, true);
    }
    return written;
  }

  private dueEvent(state: PeerScopeState): PeerEventDraft | undefined {
    const at = this.at(state);
    const now = Date.parse(at);
    for (const message of Object.values(state.messages)) {
      const live = Object.values(message.deliveries).filter((d) => PEER_LIVE_DELIVERY_STATES.includes(d.state));
      if (live.length === 0) continue;
      if (Date.parse(message.envelope.expiresAt) <= now)
        return {
          type: "message.expired",
          at,
          messageId: message.envelope.messageId,
          recipients: live.map((d) => d.recipient),
        };
      const lapsed = live.find((d) => d.claim && Date.parse(d.claim.deadline) <= now);
      if (lapsed)
        return {
          type: "message.claim-lapsed",
          at,
          recipient: lapsed.recipient,
          claimId: lapsed.claim!.claimId,
          notBefore: at,
          mayHaveReached: true,
        };
    }
    return undefined;
  }

  // ---------------------------------------------------------------- internals

  /**
   * The time for an event decided against `state`: now, or the journal's last event time if the
   * clock stepped back since. Journal time never goes backwards (the reducer refuses it), so a
   * wall-clock step back delays time-based decisions rather than wedging the scope.
   */
  private at(state: PeerScopeState): string {
    const now = this.clock();
    const last = state.lastAt === undefined ? Number.NEGATIVE_INFINITY : Date.parse(state.lastAt);
    return new Date(Math.max(now, last)).toISOString();
  }

  private limitsOf(participant: PeerParticipant): PeerLimits {
    return this.seats.get(participant.participantId)?.limits ?? this.limits;
  }

  /**
   * Presence now (#2254): `terminal` for a closed participant, otherwise the live source's answer,
   * given whether a wait of the participant's current generation is in this process. With no
   * source, or one that fails, `unknown`: never a guess.
   */
  private async presenceOf(participant: PeerParticipant): Promise<PeerPresence> {
    if (participant.state === "closed") return "terminal";
    const source = this.options.presence;
    if (!source) return "unknown";
    const waiting = [...this.waiters].some(
      (w) =>
        w.scopeId === participant.scopeId &&
        w.participantId === participant.participantId &&
        w.generation === participant.generation,
    );
    try {
      return await source(participant, { waiting });
    } catch {
      return "unknown";
    }
  }

  private audit(fact: PeerAuditFact): void {
    this.options.audit?.(fact);
  }

  private async visible(ref: PeerArtifactRef, viewer: PeerParticipant): Promise<boolean> {
    // Fail closed: with no verifier wired, nothing proves a reference readable, so none is.
    return this.options.artifactVisible ? (await this.options.artifactVisible(ref, viewer)) === true : false;
  }

  private async authorize(check: PeerAuthorityCheck): Promise<void> {
    if (!this.options.authorize) return;
    try {
      await this.options.authorize(check);
    } catch (error) {
      if (error instanceof OrreryError && error.code === "PEER_FORBIDDEN") throw error;
      throw new OrreryError(
        "PEER_FORBIDDEN",
        "the run's owner may not use peer collaboration now",
        {},
        { cause: error },
      );
    }
  }

  /** The participant as the journal holds it (open or closed), or `PEER_NOT_FOUND`. */
  private async participant(scopeId: string, participantId: string): Promise<PeerParticipant> {
    const state = await this.options.journal.state(scopeId);
    return (
      (Object.hasOwn(state.participants, participantId) ? state.participants[participantId] : undefined) ?? notFound()
    );
  }

  /** The verified caller's current record, or the refusal for a missing, closed or stale one. */
  private check(state: PeerScopeState, caller: PeerCaller): PeerParticipant {
    const participant =
      (Object.hasOwn(state.participants, caller.participantId)
        ? state.participants[caller.participantId]
        : undefined) ?? notFound();
    if (participant.state === "closed") refuse("PEER_CLOSED", "the participant is closed");
    if (participant.generation !== caller.generation)
      refuse("PEER_STALE", "a newer generation holds this participant", { generation: caller.generation });
    return participant;
  }

  /** Read and check the caller, then ask the owner's live grant for `operation`. */
  private async caller(
    caller: PeerCaller,
    operation: PeerOperation,
  ): Promise<{ state: PeerScopeState; participant: PeerParticipant }> {
    const state = await this.options.journal.state(caller.scopeId);
    if (!state.scope) notFound();
    const participant = this.check(state, caller);
    try {
      await this.authorize({
        operation,
        scopeId: caller.scopeId,
        rootRunId: state.scope!.kind === "run" ? state.scope!.rootRunId : "",
        ownerPrincipalId: participant.ownerPrincipalId,
        participantId: participant.participantId,
        ...(participant.binding.kind === "principal" ? { binding: "principal" as const } : {}),
      });
    } catch (error) {
      // The owner may no longer collaborate: the participant goes, and its queue with it, rather
      // than waiting for the step to end while every call is refused.
      await this.revokeParticipant(caller.scopeId, participant).catch(() => undefined);
      throw error;
    }
    return { state, participant };
  }

  /** Close `participant` as revoked, once, and say so in the audit. */
  private async revokeParticipant(scopeId: string, participant: PeerParticipant): Promise<boolean> {
    const { event } = await this.append(
      scopeId,
      (state) => {
        const now = state.participants[participant.participantId];
        if (!now || now.state === "closed") return undefined;
        return {
          type: "participant.closed",
          at: this.at(state),
          participantId: participant.participantId,
          reason: "revoked",
        };
      },
      participant,
      { wakeAll: true },
    );
    if (!event) return false;
    this.audit({
      action: "revoked",
      scopeId,
      participantId: participant.participantId,
      principalId: participant.ownerPrincipalId,
      reason:
        participant.binding.kind === "principal"
          ? "peers.participate no longer granted"
          : "peers.use no longer granted",
    });
    this.options.onLifecycle?.({
      kind: "closed",
      scopeId,
      participantId: participant.participantId,
      generation: participant.generation,
    });
    return true;
  }

  /** The message ids `participant`'s current generation holds under `claimId`. */
  private claimed(state: PeerScopeState, participant: PeerParticipant, claimId: string): string[] {
    return Object.values(state.messages)
      .filter((message) => {
        const delivery = message.deliveries[participant.participantId];
        return (
          delivery?.state === "claimed" &&
          delivery.claim?.claimId === claimId &&
          delivery.claim.generation === participant.generation
        );
      })
      .map((message) => message.envelope.messageId);
  }

  private async hand(
    state: PeerScopeState,
    message: PeerMessageRecord,
    recipient: PeerParticipant,
  ): Promise<PeerHandedMessage> {
    const { envelope } = message;
    const sender = state.participants[envelope.sender.participantId]!;
    const refs: PeerArtifactRef[] = [];
    for (const ref of envelope.artifactRefs) if (await this.visible(ref, recipient)) refs.push(ref);
    const delivery = message.deliveries[recipient.participantId]!;
    return {
      messageId: envelope.messageId,
      sender: {
        participantId: sender.participantId,
        label: sender.label,
        ...(sender.role ? { role: sender.role } : {}),
      },
      kind: envelope.kind,
      priority: envelope.priority,
      intent: envelope.intent,
      createdAt: envelope.createdAt,
      ...(envelope.inReplyTo ? { inReplyTo: envelope.inReplyTo } : {}),
      ...(envelope.threadId ? { threadId: envelope.threadId } : {}),
      body: envelope.body,
      artifactRefs: refs,
      droppedRefs: envelope.artifactRefs.length - refs.length,
      redelivery: delivery.redelivery === true,
    };
  }

  /** Append for `participant`'s run (under its lease fence), then tell listeners and waiters. */
  private async append(
    scopeId: string,
    decide: (state: PeerScopeState) => PeerEventDraft | undefined,
    participant: PeerParticipant | undefined,
    options: { limits?: PeerLimits; wake?: readonly string[]; wakeAll?: boolean } = {},
  ) {
    const runId = participant?.binding.kind === "step" ? participant.binding.runId : undefined;
    const guard = this.guardFor(runId);
    const result = await this.options.journal.append(scopeId, decide, {
      ...(options.limits ? { limits: options.limits } : {}),
      ...(guard ? { guard } : {}),
    });
    if (result.event) this.changed(scopeId, result.event.seq, options.wakeAll === true, options.wake);
    return result;
  }

  /**
   * The guard for one write, run under the journal's lock: the run's lease fence, and the fence of
   * the call the write is made for (`withPeerWriteFence`), as it stands when the write is asked for.
   */
  private guardFor(runId: string | undefined): (() => void) | undefined {
    const guard = this.options.guard;
    const lease = runId !== undefined && guard ? () => guard(runId) : undefined;
    const call = peerWriteFence();
    if (!lease || !call) return lease ?? call;
    return () => {
      lease();
      call();
    };
  }

  private changed(scopeId: string, seq: number, wakeAll = false, wake?: readonly string[]): void {
    // What a write sets off is not the writing call's own: never held to its fence.
    outsidePeerWriteFence(() => {
      const change = { scopeId, seq };
      // Whoever re-reads for this change reads presence too: a presence-only one due is not needed.
      const open = this.presenceWindows.get(scopeId);
      if (open) open.pending = false;
      for (const listener of this.listeners) {
        try {
          listener(change);
        } catch {
          // A listener's failure is its own; the write is already durable.
        }
      }
      for (const waiter of [...this.waiters])
        if (waiter.scopeId === scopeId && (wakeAll || !wake || wake.includes(waiter.participantId))) waiter.wake();
    });
  }
}

function limitReached(limit: string): never {
  return refuse("PEER_LIMIT", `the ${limit} limit was reached`, { limit });
}

const compare = (a: string, b: string): number => (a < b ? -1 : a > b ? 1 : 0);

/** JSON with object keys sorted, so two spellings of one record compare equal. */
function canonical(value: unknown): string {
  return JSON.stringify(value, (_key, inner: unknown) =>
    inner && typeof inner === "object" && !Array.isArray(inner)
      ? Object.fromEntries(Object.entries(inner).sort(([a], [b]) => compare(a, b)))
      : inner,
  );
}

/**
 * A repeated registration must name what the first did (PeerService.register): groups, binding,
 * role, label, owner, actions, steering, inbox turns and bridge origin. A new attempt or delivery
 * mode is `advanceGeneration`'s, not a mismatch.
 */
function sameRegistration(existing: PeerParticipant, input: PeerRegistration): boolean {
  const attributes = (p: PeerParticipant | PeerRegistration) => [
    p.groups,
    p.binding,
    p.role ?? null,
    p.label,
    p.ownerPrincipalId,
    p.can,
    p.steer,
    p.inboxTurns,
    p.bridged ?? null,
  ];
  return canonical(attributes(existing)) === canonical(attributes(input));
}

function withoutBody(message: PeerMessageRecord): PeerMessageRecord {
  const copy = structuredClone(message);
  return { ...copy, envelope: { ...copy.envelope, body: "" } };
}

/**
 * A messages cursor (#2254) names the last message a page handed out by its place in the order
 * (`createdAt`, then `messageId`), never by a count: the next page is the messages after it as the
 * scope stands when that page is read. One written meanwhile ahead of it, or one that left a state
 * filter, neither repeats a message across pages nor moves one past the reader; one that arrives
 * ahead of the cursor is in the next read from the start. Opaque to every caller.
 */
const MESSAGES_CURSOR_PREFIX = "m1.";

function messagesCursor(record: PeerMessageRecord): string {
  const key = JSON.stringify([record.envelope.createdAt, record.envelope.messageId]);
  return MESSAGES_CURSOR_PREFIX + Buffer.from(key, "utf8").toString("base64url");
}

function messagesCursorKey(cursor: string): readonly [string, string] {
  const invalid = () => refuse("PEER_INVALID", "the cursor is not one this service gave");
  if (!cursor.startsWith(MESSAGES_CURSOR_PREFIX)) return invalid();
  let key: unknown;
  try {
    key = JSON.parse(Buffer.from(cursor.slice(MESSAGES_CURSOR_PREFIX.length), "base64url").toString("utf8"));
  } catch {
    return invalid();
  }
  if (!Array.isArray(key) || key.length !== 2 || typeof key[0] !== "string" || typeof key[1] !== "string")
    return invalid();
  return [key[0], key[1]];
}

/** One page of `records` (in `messages`' order) after the message `cursor` names. */
function pagedMessages(
  records: readonly PeerMessageRecord[],
  cursor: string | undefined,
  limit: number,
): PeerPage<PeerMessageRecord> {
  let start = 0;
  if (cursor !== undefined) {
    const [createdAt, messageId] = messagesCursorKey(cursor);
    const after = records.findIndex(
      ({ envelope }) => (compare(envelope.createdAt, createdAt) || compare(envelope.messageId, messageId)) > 0,
    );
    start = after === -1 ? records.length : after;
  }
  const page = records.slice(start, start + limit);
  const last = page.at(-1);
  return last && start + page.length < records.length
    ? { items: page, nextCursor: messagesCursor(last) }
    : { items: page };
}

function paged<T>(items: readonly T[], cursor: string | undefined, limit: number): PeerPage<T> {
  const start = cursor === undefined ? 0 : Number(cursor);
  if (!Number.isSafeInteger(start) || start < 0 || (cursor !== undefined && !/^\d+$/.test(cursor)))
    refuse("PEER_INVALID", "the cursor is not one this service gave");
  const page = items.slice(start, start + limit);
  const next = start + page.length;
  return next < items.length ? { items: page, nextCursor: String(next) } : { items: page };
}
