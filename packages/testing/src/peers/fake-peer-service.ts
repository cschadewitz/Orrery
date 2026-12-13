/**
 * An in-memory `PeerService` (#1853, ADR 0013) for building and testing the peer tools, checkpoint
 * delivery and operator inspection before workstream A's journal-backed service exists, and for
 * tests that need peers without a store afterwards.
 *
 * It keeps the contract's observable rules: verified callers and generations, hidden-equals-missing,
 * group-scoped discovery, idempotency keys, per-recipient order with high priority first, claims
 * fenced by generation and claim id, lapse and redelivery, the eight delivery states, the limits by
 * name, expiry, cancel against receipt, close making pending deliveries undeliverable, and no
 * resurrection of a closed participant. It is not durable and not the reference for the rules: the
 * reducer and service of workstream A are. Where a test needs a rule the fake lacks, add it here
 * rather than relaxing the test.
 *
 * Time comes from `clock` (milliseconds), so a test controls expiry and claim deadlines; only
 * `wait` uses a real timer for its timeout.
 */
import {
  OrreryError,
  PEER_LIVE_DELIVERY_STATES,
  PEER_SUPPORTED_BINDING_KINDS,
  PEER_SUPPORTED_DELIVERY_MODES,
  PEER_SUPPORTED_SCOPE_KINDS,
  PeerEnvelopeSchema,
  PeerParticipantSchema,
  bridgedPeerParticipantId,
  newId,
  peerBodyBytes,
  peerContentHash,
  peerParticipantId,
  peerRunScopeId,
  resolvePeerLimits,
  type PeerAckResult,
  type PeerArtifactRef,
  type PeerCaller,
  type PeerCancelActor,
  type PeerChange,
  type PeerClaimBatch,
  type PeerDelivery,
  type PeerDeliveredVia,
  type PeerDirectoryEntry,
  type PeerEnvelope,
  type PeerErrorCode,
  type PeerHandedMessage,
  type PeerLimitName,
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
  type PeerScope,
  type PeerSendInput,
  type PeerSendResult,
  type PeerService,
  type PeerWaitOutcome,
} from "@orrery/core";

export interface FakePeerServiceOptions {
  /** Milliseconds since the epoch. Default `Date.now`. */
  clock?: () => number;
  /** Overrides of the default limits, as a workspace's configuration would set them. */
  limits?: PeerLimitsInput;
  /** What every admitted message records as its provenance, apart from the group. */
  provenance?: Omit<PeerProvenance, "group">;
  /** Redaction applied to a body before it is kept. Default: none. */
  redact?: (body: string) => string;
  /** Whether `recipient` may read `ref`. Default: every reference is visible. */
  artifactVisible?: (ref: PeerArtifactRef, recipient: PeerParticipant) => boolean;
  /** Backoff before a released claim's deliveries may be claimed again. Default 0. */
  backoffMs?: number;
}

interface Message {
  envelope: PeerEnvelope;
  deliveries: Map<string, PeerDelivery>;
}

interface Scope {
  scope: PeerScope;
  seq: number;
  participants: Map<string, PeerParticipant>;
  messages: Map<string, Message>;
  nextRecipientSeq: Map<string, number>;
  /** By sender, then key. */
  keys: Map<string, Map<string, { messageId: string; contentHash: string }>>;
  /** Send times, by sender, for `sendsPerMinute`. */
  sends: Map<string, number[]>;
  /** When each participant last confirmed a receipt, ISO 8601. */
  lastReceivedAt: Map<string, string>;
  admitted: number;
}

interface Waiter {
  scopeId: string;
  participantId: string;
  wake: () => void;
}

const refuse = (code: PeerErrorCode, message: string, details?: Record<string, unknown>): never => {
  throw new OrreryError(code, message, details);
};
const limitReached = (limit: PeerLimitName): never => refuse("PEER_LIMIT", `the ${limit} limit was reached`, { limit });
const notFound = (): never => refuse("PEER_NOT_FOUND", "no such peer or message");

export class FakePeerService implements PeerService {
  readonly limits: PeerLimits;
  private readonly clock: () => number;
  private readonly scopes = new Map<string, Scope>();
  private readonly presence = new Map<string, PeerPresence>();
  private readonly listeners = new Set<(change: PeerChange) => void>();
  private readonly waiters = new Set<Waiter>();

  constructor(private readonly options: FakePeerServiceOptions = {}) {
    this.clock = options.clock ?? Date.now;
    this.limits = resolvePeerLimits(options.limits);
  }

  /** Set what `participants` and `discover` report as a participant's presence (default `idle`). */
  setPresence(participantId: string, presence: PeerPresence | undefined): void {
    if (presence) this.presence.set(participantId, presence);
    else this.presence.delete(participantId);
  }

  async register(input: PeerRegistration): Promise<PeerParticipant> {
    if (!PEER_SUPPORTED_SCOPE_KINDS.includes(input.scope.kind))
      refuse("PEER_UNSUPPORTED", `scope kind "${input.scope.kind}" is reserved`);
    // A principal participant (#1890) is the daemon's, over the journal-backed service; the fake models steps.
    if (!PEER_SUPPORTED_BINDING_KINDS.includes(input.binding.kind) || input.binding.kind !== "step")
      return refuse("PEER_UNSUPPORTED", `binding kind "${input.binding.kind}" is not modelled by the fake`);
    if (!PEER_SUPPORTED_DELIVERY_MODES.includes(input.deliveryMode))
      refuse("PEER_UNSUPPORTED", `delivery mode "${input.deliveryMode}" is reserved`);
    // As the service: only a principal participant receives by pull (#1890).
    if (input.deliveryMode === "pull") refuse("PEER_INVALID", "only a principal participant receives by pull");
    if (input.scope.kind === "run" && input.scope.scopeId !== peerRunScopeId(input.scope.rootRunId))
      refuse("PEER_INVALID", "the scope id is not the one its root run derives");
    const scope = this.openScope(input.scope);
    if (canonical(scope.scope) !== canonical(input.scope))
      refuse("PEER_INVALID", "the scope does not match the one this scope id was opened with");
    const participantId = input.bridged
      ? bridgedPeerParticipantId(scope.scope.scopeId, input.bridged.workspaceId, input.bridged.remoteParticipantId)
      : peerParticipantId(scope.scope.scopeId, input.binding.delegationId);
    const existing = scope.participants.get(participantId);
    if (existing?.state === "closed") refuse("PEER_CLOSED", "the participant is closed and does not reopen");
    if (existing) {
      if (!sameRegistration(existing, input))
        refuse("PEER_INVALID", "the participant is registered with different attributes", { participantId });
      return existing;
    }
    const participant = PeerParticipantSchema.parse({
      participantId,
      scopeId: scope.scope.scopeId,
      groups: [...input.groups],
      binding: input.binding,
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
      registeredAt: this.iso(),
    });
    scope.participants.set(participantId, participant);
    this.changed(scope);
    return participant;
  }

  async advanceGeneration(input: Parameters<PeerService["advanceGeneration"]>[0]): Promise<PeerParticipant> {
    const scope = this.scopeOf(input.scopeId);
    const current = scope.participants.get(input.participantId) ?? notFound();
    if (current.state === "closed") refuse("PEER_CLOSED", "the participant is closed");
    const next: PeerParticipant = {
      ...current,
      generation: current.generation + 1,
      attempt: input.attempt,
      deliveryMode: input.deliveryMode,
    };
    scope.participants.set(next.participantId, next);
    // The old generation's claims lapse; what they held may have reached the old session.
    for (const message of scope.messages.values()) {
      const delivery = message.deliveries.get(next.participantId);
      if (delivery?.state === "claimed") this.lapse(delivery, true);
    }
    this.changed(scope, next.participantId);
    return next;
  }

  async close(input: Parameters<PeerService["close"]>[0]): Promise<void> {
    const scope = this.scopeOf(input.scopeId);
    const current = scope.participants.get(input.participantId) ?? notFound();
    if (current.state === "closed") return;
    scope.participants.set(current.participantId, {
      ...current,
      state: "closed",
      closeReason: input.reason,
      closedAt: this.iso(),
    });
    for (const message of scope.messages.values()) {
      const delivery = message.deliveries.get(current.participantId);
      if (delivery && PEER_LIVE_DELIVERY_STATES.includes(delivery.state))
        this.set(delivery, {
          state: "undeliverable",
          undeliverableReason: input.reason === "revoked" ? "revoked" : "recipient-closed",
          claim: undefined,
        });
    }
    this.changed(scope, current.participantId);
  }

  async discover(
    caller: PeerCaller,
    page: { cursor?: string; limit?: number } = {},
  ): Promise<PeerPage<PeerDirectoryEntry>> {
    const { scope, participant } = this.caller(caller);
    if (!participant.can.includes("discover")) refuse("PEER_FORBIDDEN", "this participant may not discover peers");
    const entries = [...scope.participants.values()]
      .filter((other) => other.participantId !== participant.participantId && shared(participant, other).length > 0)
      .map((other): PeerDirectoryEntry => ({
        participantId: other.participantId,
        label: other.label,
        ...(other.role ? { role: other.role } : {}),
        ...(other.binding.kind === "step" ? { nodeId: other.binding.nodeId } : {}),
        groups: shared(participant, other),
        deliveryMode: other.deliveryMode,
        presence: this.presenceOf(other),
        steer: other.steer,
        receives: other.state === "registered" && other.can.includes("receive") && other.deliveryMode !== "none",
      }));
    return paged(entries, page.cursor, Math.min(page.limit ?? 50, 100));
  }

  async send(caller: PeerCaller, input: PeerSendInput): Promise<PeerSendResult> {
    const { scope, participant: sender } = this.caller(caller);
    if (!sender.can.includes("send")) refuse("PEER_FORBIDDEN", "this participant may not send");
    this.sweep(scope);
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
    const keys = scope.keys.get(sender.participantId) ?? new Map();
    const prior = keys.get(input.idempotencyKey);
    if (prior) {
      if (prior.contentHash !== contentHash)
        refuse("PEER_IDEMPOTENCY_CONFLICT", "the idempotency key was used for different content");
      const original = scope.messages.get(prior.messageId)!;
      return {
        messageId: prior.messageId,
        replayed: true,
        recipients: original.envelope.recipients.length,
        expiresAt: original.envelope.expiresAt,
      };
    }

    const recipients = [...input.to];
    if (recipients.length === 0) refuse("PEER_INVALID", "a message needs a recipient");
    if (new Set(recipients).size !== recipients.length) refuse("PEER_INVALID", "a recipient is listed twice");
    if (recipients.length > this.limits.maxFanOut) limitReached("maxFanOut");
    if (peerBodyBytes(input.body) > this.limits.maxBodyBytes) limitReached("maxBodyBytes");
    if (artifactRefs.length > this.limits.maxArtifactRefs) limitReached("maxArtifactRefs");
    const targets = recipients.map((id) => {
      const target = scope.participants.get(id);
      // Hidden equals missing: someone outside every group the sender is in does not exist for it.
      if (!target || id === sender.participantId || shared(sender, target).length === 0) return notFound();
      if (target.state === "closed") refuse("PEER_CLOSED", "the recipient is closed");
      if (!target.can.includes("receive") || target.deliveryMode === "none")
        refuse("PEER_FORBIDDEN", "the recipient does not receive messages");
      if (this.depth(scope, id) >= this.limits.mailboxDepth) limitReached("mailboxDepth");
      return target;
    });
    const group = sender.groups.find((name) => targets.every((target) => target.groups.includes(name)));
    if (!group) refuse("PEER_FORBIDDEN", "the recipients do not share one group with the sender");
    for (const reference of [input.inReplyTo, input.threadId]) {
      if (!reference) continue;
      const referenced = scope.messages.get(reference);
      if (!referenced || !involves(referenced, sender.participantId)) notFound();
    }
    const now = this.clock();
    const recent = (scope.sends.get(sender.participantId) ?? []).filter((at) => at > now - 60_000);
    if (recent.length >= this.limits.sendsPerMinute) limitReached("sendsPerMinute");
    if (scope.admitted >= this.limits.maxMessagesPerScope) limitReached("maxMessagesPerScope");

    const envelope = PeerEnvelopeSchema.parse({
      v: 1,
      messageId: newId("msg", now),
      scopeId: scope.scope.scopeId,
      sender: { participantId: sender.participantId, generation: sender.generation },
      recipients,
      ...(input.inReplyTo ? { inReplyTo: input.inReplyTo } : {}),
      ...(input.threadId ? { threadId: input.threadId } : {}),
      kind: content.kind,
      priority: content.priority,
      intent: content.intent,
      createdAt: new Date(now).toISOString(),
      expiresAt: new Date(now + this.limits.ttlMs).toISOString(),
      body: this.options.redact ? this.options.redact(input.body) : input.body,
      artifactRefs,
      idempotencyKey: input.idempotencyKey,
      contentHash,
      provenance: {
        ...(this.options.provenance ?? {
          workflowId: "fake-workflow",
          workflowVersion: "1",
          configurationGeneration: "fake-generation",
        }),
        group: group!,
      },
    });
    const deliveries = new Map<string, PeerDelivery>();
    for (const recipient of recipients) {
      const seq = scope.nextRecipientSeq.get(recipient) ?? 0;
      scope.nextRecipientSeq.set(recipient, seq + 1);
      deliveries.set(recipient, { recipient, seq, state: "pending", attempts: 0, updatedAt: envelope.createdAt });
    }
    scope.messages.set(envelope.messageId, { envelope, deliveries });
    keys.set(input.idempotencyKey, { messageId: envelope.messageId, contentHash });
    scope.keys.set(sender.participantId, keys);
    scope.sends.set(sender.participantId, [...recent, now]);
    scope.admitted += 1;
    this.changed(scope, ...recipients);
    return {
      messageId: envelope.messageId,
      replayed: false,
      recipients: recipients.length,
      expiresAt: envelope.expiresAt,
    };
  }

  async claim(
    caller: PeerCaller,
    options: { via: PeerDeliveredVia; maxMessages?: number; maxBytes?: number },
  ): Promise<PeerClaimBatch> {
    const { scope, participant } = this.caller(caller);
    if (!participant.can.includes("receive") || participant.deliveryMode === "none")
      refuse("PEER_FORBIDDEN", "this participant does not receive messages");
    if (options.via === "tools" && participant.deliveryMode !== "tools")
      refuse("PEER_UNSUPPORTED", "this participant has no tools");
    this.sweep(scope);
    const maxMessages = Math.min(options.maxMessages ?? this.limits.maxBatchMessages, this.limits.maxBatchMessages);
    const maxBytes = Math.min(options.maxBytes ?? this.limits.maxBatchBytes, this.limits.maxBatchBytes);
    // A steer claim takes only the messages whose sender asked to steer (#1854), as the real
    // service does: everything else waits for the checkpoint or the tools.
    const queue = this.claimable(scope, participant.participantId).filter(
      ({ message }) => options.via !== "steer" || message.envelope.intent === "steer",
    );
    const now = this.clock();
    const claimId = newId("pcl", now);
    const deadline = new Date(now + this.limits.claimTtlMs).toISOString();
    const handed: PeerHandedMessage[] = [];
    let bytes = 0;
    for (const { message, delivery } of queue) {
      if (handed.length >= maxMessages) break;
      const size = peerBodyBytes(message.envelope.body);
      if (handed.length > 0 && bytes + size > maxBytes) break;
      if (delivery.attempts >= this.limits.maxDeliveryAttempts) {
        this.set(delivery, { state: "failed", claim: undefined });
        continue;
      }
      bytes += size;
      this.set(delivery, {
        state: "claimed",
        attempts: delivery.attempts + 1,
        claim: { claimId, generation: participant.generation, via: options.via, deadline },
      });
      handed.push(this.hand(scope, message, delivery, participant));
    }
    const remaining = this.claimable(scope, participant.participantId).length;
    if (handed.length > 0) this.changed(scope);
    return handed.length > 0 ? { claimId, messages: handed, remaining } : { messages: [], remaining };
  }

  async confirm(caller: PeerCaller, claimId: string): Promise<void> {
    const { scope, participant } = this.caller(caller);
    this.sweep(scope);
    const held = this.claimed(scope, participant.participantId, claimId);
    if (held.length === 0) refuse("PEER_STALE", "the claim is unknown, lapsed or of another generation");
    for (const delivery of held)
      this.set(delivery, { state: "received", receivedVia: delivery.claim!.via, claim: undefined });
    scope.lastReceivedAt.set(participant.participantId, this.iso());
    this.changed(scope);
  }

  async release(
    caller: PeerCaller,
    claimId: string,
    options: { mayHaveReached: boolean; unused?: boolean },
  ): Promise<void> {
    const { scope, participant } = this.caller(caller);
    const held = this.claimed(scope, participant.participantId, claimId);
    if (held.length === 0) refuse("PEER_STALE", "the claim is unknown, lapsed or of another generation");
    for (const delivery of held)
      this.lapse(delivery, options.mayHaveReached, options.unused && !options.mayHaveReached);
    this.changed(scope, participant.participantId);
  }

  /** As the service: only a `pull` (principal, #1890) participant reads its received batch again; the fake models none. */
  async unacknowledged(caller: PeerCaller): Promise<{ messages: PeerHandedMessage[]; remaining: number }> {
    this.caller(caller);
    return refuse("PEER_UNSUPPORTED", "only a principal participant reads its unacknowledged messages again");
  }

  async acknowledge(caller: PeerCaller, messageIds: readonly string[]): Promise<PeerAckResult> {
    const { scope, participant } = this.caller(caller);
    const acknowledged: string[] = [];
    const notAcknowledged: string[] = [];
    for (const id of messageIds) {
      const delivery = scope.messages.get(id)?.deliveries.get(participant.participantId);
      if (delivery?.state === "received") this.set(delivery, { state: "acknowledged" });
      if (delivery?.state === "acknowledged" || delivery?.state === "received") acknowledged.push(id);
      else notAcknowledged.push(id);
    }
    if (acknowledged.length > 0) this.changed(scope);
    return { acknowledged, notAcknowledged };
  }

  async wait(caller: PeerCaller, options: { timeoutMs: number; signal?: AbortSignal }): Promise<PeerWaitOutcome> {
    const { scope, participant } = this.caller(caller);
    // A waiter is re-checked as the caller at every wake: a newer generation or a close ends it
    // with that refusal (`PEER_STALE`, `PEER_CLOSED`), never "ready" for a superseded session.
    const timeoutMs = Math.min(Math.max(options.timeoutMs, 0), this.limits.inboxWaitMaxMs);
    const ready = (): PeerWaitOutcome | undefined => {
      this.sweep(scope);
      const pending = this.claimable(scope, participant.participantId).length;
      return pending > 0 ? { outcome: "ready", pending } : undefined;
    };
    const now = ready();
    if (now) return now;
    if (options.signal?.aborted) return { outcome: "cancelled" };
    return new Promise<PeerWaitOutcome>((resolve, reject) => {
      const settle = () => {
        clearTimeout(timer);
        options.signal?.removeEventListener("abort", onAbort);
        this.waiters.delete(waiter);
      };
      const finish = (outcome: PeerWaitOutcome) => {
        settle();
        resolve(outcome);
      };
      const onAbort = () => finish({ outcome: "cancelled" });
      const timer = setTimeout(() => finish({ outcome: "timeout" }), timeoutMs);
      const waiter: Waiter = {
        scopeId: scope.scope.scopeId,
        participantId: participant.participantId,
        wake: () => {
          try {
            this.caller(caller);
          } catch (error) {
            settle();
            reject(error instanceof Error ? error : new Error(String(error)));
            return;
          }
          const outcome = ready();
          if (outcome) finish(outcome);
        },
      };
      this.waiters.add(waiter);
      options.signal?.addEventListener("abort", onAbort, { once: true });
    });
  }

  async participants(scopeId: string): Promise<readonly PeerParticipantSnapshot[]> {
    const scope = this.scopes.get(scopeId);
    if (!scope) return [];
    this.sweep(scope);
    return [...scope.participants.values()].map((participant) => {
      const live = this.queue(scope, participant.participantId);
      const lastReceivedAt = scope.lastReceivedAt.get(participant.participantId);
      const oldest = live.map(({ message }) => message.envelope.createdAt).sort()[0];
      return {
        participant,
        presence: this.presenceOf(participant),
        queueDepth: live.length,
        ...(oldest ? { oldestPendingAt: oldest } : {}),
        ...(lastReceivedAt ? { lastReceivedAt } : {}),
      };
    });
  }

  async messages(scopeId: string, filter: PeerMessageFilter = {}): Promise<PeerPage<PeerMessageRecord>> {
    const scope = this.scopes.get(scopeId);
    if (!scope) return { items: [] };
    this.sweep(scope);
    const records = [...scope.messages.values()]
      .filter((message) => !filter.participantId || involves(message, filter.participantId))
      .filter((message) => !filter.state || [...message.deliveries.values()].some((d) => d.state === filter.state))
      .map((message) => record(message, false));
    return paged(records, filter.cursor, Math.min(filter.limit ?? 50, 200));
  }

  async message(scopeId: string, messageId: string): Promise<PeerMessageRecord | undefined> {
    const scope = this.scopes.get(scopeId);
    const message = scope?.messages.get(messageId);
    if (!scope || !message) return undefined;
    this.sweep(scope);
    return record(message, true);
  }

  async cancel(scopeId: string, messageId: string, actor: PeerCancelActor): Promise<void> {
    const scope = this.scopes.get(scopeId) ?? notFound();
    const message = scope.messages.get(messageId) ?? notFound();
    if (actor.kind === "sender") {
      const { participant } = this.caller(actor.caller);
      if (message.envelope.sender.participantId !== participant.participantId) notFound();
    }
    this.sweep(scope);
    const live = [...message.deliveries.values()].filter((d) => PEER_LIVE_DELIVERY_STATES.includes(d.state));
    if (live.length === 0)
      refuse("PEER_STATE", "every delivery is already received or ended", {
        states: [...message.deliveries.values()].map((d) => d.state),
      });
    for (const delivery of live) this.set(delivery, { state: "cancelled", cancelledBy: actor.kind, claim: undefined });
    this.changed(scope);
  }

  onChange(listener: (change: PeerChange) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  // ---- internals ----

  private iso(): string {
    return new Date(this.clock()).toISOString();
  }

  private openScope(scope: PeerScope): Scope {
    const existing = this.scopes.get(scope.scopeId);
    if (existing) return existing;
    const created: Scope = {
      scope,
      seq: 0,
      participants: new Map(),
      messages: new Map(),
      nextRecipientSeq: new Map(),
      keys: new Map(),
      sends: new Map(),
      lastReceivedAt: new Map(),
      admitted: 0,
    };
    this.scopes.set(scope.scopeId, created);
    return created;
  }

  private scopeOf(scopeId: string): Scope {
    return this.scopes.get(scopeId) ?? notFound();
  }

  /** The verified caller's current record, or the refusal for a missing, closed or stale one. */
  private caller(caller: PeerCaller): { scope: Scope; participant: PeerParticipant } {
    const scope = this.scopeOf(caller.scopeId);
    const participant = scope.participants.get(caller.participantId) ?? notFound();
    if (participant.state === "closed") refuse("PEER_CLOSED", "the participant is closed");
    if (participant.generation !== caller.generation)
      refuse("PEER_STALE", "a newer generation holds this participant", { generation: caller.generation });
    return { scope, participant };
  }

  private presenceOf(participant: PeerParticipant): PeerPresence {
    if (participant.state === "closed") return "terminal";
    return this.presence.get(participant.participantId) ?? "idle";
  }

  private set(delivery: PeerDelivery, changes: Partial<PeerDelivery>): void {
    Object.assign(delivery, changes, { updatedAt: this.iso() });
    for (const key of Object.keys(changes) as (keyof PeerDelivery)[])
      if (changes[key] === undefined) delete (delivery as Partial<PeerDelivery>)[key];
  }

  private lapse(delivery: PeerDelivery, mayHaveReached: boolean, unused = false): void {
    const backoff = unused ? 0 : (this.options.backoffMs ?? 0) * Math.max(delivery.attempts, 1);
    this.set(delivery, {
      state: "pending",
      claim: undefined,
      ...(backoff > 0 ? { notBefore: new Date(this.clock() + backoff).toISOString() } : { notBefore: undefined }),
      ...(mayHaveReached ? { redelivery: true } : {}),
    });
  }

  /** Expire what outlived its time to live, and lapse claims past their deadline. */
  private sweep(scope: Scope): void {
    const now = this.clock();
    for (const message of scope.messages.values()) {
      const expired = Date.parse(message.envelope.expiresAt) <= now;
      for (const delivery of message.deliveries.values()) {
        if (!PEER_LIVE_DELIVERY_STATES.includes(delivery.state)) continue;
        if (expired) this.set(delivery, { state: "expired", claim: undefined });
        else if (delivery.claim && Date.parse(delivery.claim.deadline) <= now) this.lapse(delivery, true);
      }
    }
  }

  private queue(scope: Scope, recipient: string): { message: Message; delivery: PeerDelivery }[] {
    const out: { message: Message; delivery: PeerDelivery }[] = [];
    for (const message of scope.messages.values()) {
      const delivery = message.deliveries.get(recipient);
      if (delivery && PEER_LIVE_DELIVERY_STATES.includes(delivery.state)) out.push({ message, delivery });
    }
    return out;
  }

  private depth(scope: Scope, recipient: string): number {
    return this.queue(scope, recipient).length;
  }

  /** Pending and claimable now: high priority first, then the recipient's own order. */
  private claimable(scope: Scope, recipient: string): { message: Message; delivery: PeerDelivery }[] {
    const now = this.clock();
    return this.queue(scope, recipient)
      .filter(
        ({ delivery }) =>
          delivery.state === "pending" && (!delivery.notBefore || Date.parse(delivery.notBefore) <= now),
      )
      .sort((a, b) => {
        const rank = (entry: { message: Message }) => (entry.message.envelope.priority === "high" ? 0 : 1);
        return rank(a) - rank(b) || a.delivery.seq - b.delivery.seq;
      });
  }

  private claimed(scope: Scope, recipient: string, claimId: string): PeerDelivery[] {
    const participant = scope.participants.get(recipient)!;
    return [...scope.messages.values()]
      .map((message) => message.deliveries.get(recipient))
      .filter(
        (delivery): delivery is PeerDelivery =>
          delivery?.state === "claimed" &&
          delivery.claim?.claimId === claimId &&
          delivery.claim.generation === participant.generation,
      );
  }

  private hand(scope: Scope, message: Message, delivery: PeerDelivery, recipient: PeerParticipant): PeerHandedMessage {
    const { envelope } = message;
    const sender = scope.participants.get(envelope.sender.participantId)!;
    const visible = this.options.artifactVisible ?? (() => true);
    const refs = envelope.artifactRefs.filter((ref) => visible(ref, recipient));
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

  private changed(scope: Scope, ...wake: string[]): void {
    scope.seq += 1;
    const change = { scopeId: scope.scope.scopeId, seq: scope.seq };
    for (const listener of this.listeners) listener(change);
    for (const waiter of [...this.waiters])
      if (waiter.scopeId === scope.scope.scopeId && (wake.length === 0 || wake.includes(waiter.participantId)))
        waiter.wake();
  }
}

const shared = (a: PeerParticipant, b: PeerParticipant): string[] =>
  a.groups.filter((group) => b.groups.includes(group));

const involves = (message: Message, participantId: string): boolean =>
  message.envelope.sender.participantId === participantId || message.deliveries.has(participantId);

const record = (message: Message, withBody: boolean): PeerMessageRecord => ({
  envelope: withBody ? { ...message.envelope } : { ...message.envelope, body: "" },
  deliveries: Object.fromEntries([...message.deliveries].map(([id, delivery]) => [id, { ...delivery }])),
});

/** A repeated registration must name what the first did; a mismatch is refused, never folded in. */
const sameRegistration = (existing: PeerParticipant, input: PeerRegistration): boolean => {
  const attributes = (p: PeerRegistration | PeerParticipant) => [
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
};

/** JSON with object keys sorted, so two spellings of one record compare equal. */
function canonical(value: unknown): string {
  return JSON.stringify(value, (_key, inner: unknown) =>
    inner && typeof inner === "object" && !Array.isArray(inner)
      ? Object.fromEntries(Object.entries(inner).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)))
      : inner,
  );
}

function paged<T>(items: readonly T[], cursor: string | undefined, limit: number): PeerPage<T> {
  if (cursor !== undefined && !/^(0|[1-9][0-9]*)$/.test(cursor))
    refuse("PEER_INVALID", "the cursor is not one this service gave");
  const start = cursor ? Number.parseInt(cursor, 10) : 0;
  const page = items.slice(start, start + limit);
  const next = start + page.length;
  return next < items.length ? { items: page, nextCursor: String(next) } : { items: page };
}
