// The mailbox journal's reducer (#375, pull request A1): every rule, every refusal typed, and a
// seeded property test over random event sequences.
import { describe, expect, it } from "vitest";
import {
  EMPTY_PEER_SCOPE_STATE,
  OrreryError,
  PEER_DELIVERY_TRANSITIONS,
  PEER_LIMIT_DEFAULTS,
  applyPeerEvent,
  claimablePeerDeliveries,
  duePeerSweep,
  foldPeerEvents,
  heldPeerIdempotencyKey,
  isPeerErrorCode,
  keyedId,
  nextPeerSweepAt,
  peerParticipantId,
  peerRunScopeId,
  replayPeerEvents,
  resolvePeerLimits,
  type PeerEnvelope,
  type PeerEvent,
  type PeerEventDraft,
  type PeerLimits,
  type PeerParticipant,
  type PeerScopeState,
} from "../src/index.js";

const T0 = Date.parse("2026-12-10T00:00:00.000Z");
const iso = (offsetMs: number) => new Date(T0 + offsetMs).toISOString();
const scopeId = peerRunScopeId("run_ROOT");
const pid = (name: string) => peerParticipantId(scopeId, `step_${name}`);
const msgId = (n: number | string) => keyedId("msg", "test", String(n));
const claimId = (n: number | string) => keyedId("pcl", "test", String(n));
const A = pid("A");
const B = pid("B");
const C = pid("C");
const OUTSIDER = pid("OUT");

function participant(id: string, overrides: Partial<PeerParticipant> = {}): PeerParticipant {
  return {
    participantId: id,
    scopeId,
    groups: ["team"],
    binding: { kind: "step", runId: "run_ROOT", delegationId: `d_${id}`, nodeId: "node" },
    label: id.slice(-4),
    ownerPrincipalId: "owner",
    generation: 1,
    attempt: { stepRunId: `s_${id}` },
    can: ["discover", "send", "receive"],
    deliveryMode: "tools",
    steer: false,
    inboxTurns: 1,
    state: "registered",
    registeredAt: iso(0),
    ...overrides,
  };
}

function envelope(n: number | string, from: string, to: string[], at: number, overrides: Partial<PeerEnvelope> = {}) {
  return {
    v: 1 as const,
    messageId: msgId(n),
    scopeId,
    sender: { participantId: from, generation: 1 },
    recipients: to,
    kind: "note" as const,
    priority: "normal" as const,
    intent: "inbox" as const,
    createdAt: iso(at),
    expiresAt: iso(at + 60 * 60_000),
    body: `body ${n}`,
    artifactRefs: [],
    idempotencyKey: `key-${n}`,
    contentHash: String(n)
      .padStart(64, "0")
      .replace(/[^0-9a-f]/g, "a")
      .slice(-64),
    provenance: { workflowId: "wf", workflowVersion: "1", configurationGeneration: "g1", group: "team" },
    ...overrides,
  } satisfies PeerEnvelope;
}

/** A journal under construction: `add` applies with the admission rules and keeps what it accepted. */
class Journal {
  state: PeerScopeState = EMPTY_PEER_SCOPE_STATE;
  events: PeerEvent[] = [];
  constructor(readonly limits: PeerLimits = resolvePeerLimits()) {}
  /** The event as its writer proposes it: the next seq, and an admission records the retention in force. */
  event(draft: PeerEventDraft): PeerEvent {
    const event = { ...draft, seq: this.state.nextSeq };
    return event.type === "message.admitted" && event.idempotencyRetentionMs === undefined
      ? { ...event, idempotencyRetentionMs: this.limits.idempotencyRetentionMs }
      : event;
  }
  try(draft: PeerEventDraft): PeerScopeState {
    return applyPeerEvent(this.state, this.event(draft), { limits: this.limits });
  }
  add(draft: PeerEventDraft): this {
    const event = this.event(draft);
    this.state = applyPeerEvent(this.state, event, { limits: this.limits });
    this.events.push(event);
    return this;
  }
  refused(draft: PeerEventDraft): string {
    const before = structuredClone(this.state);
    try {
      this.try(draft);
    } catch (error) {
      expect(error).toBeInstanceOf(OrreryError);
      const code = (error as OrreryError).code;
      expect(isPeerErrorCode(code)).toBe(true);
      expect(this.state).toEqual(before);
      return code;
    }
    throw new Error(`expected ${draft.type} to be refused`);
  }
  delivery(n: number | string, recipient: string) {
    return this.state.messages[msgId(n)]!.deliveries[recipient]!;
  }
}

const opened = (): PeerEventDraft => ({
  type: "scope.opened",
  at: iso(0),
  version: 1,
  scope: { kind: "run", scopeId, rootRunId: "run_ROOT" },
});
const register = (id: string, overrides: Partial<PeerParticipant> = {}): PeerEventDraft => ({
  type: "participant.registered",
  at: iso(0),
  participant: participant(id, overrides),
});
const admit = (
  n: number | string,
  from: string,
  to: string[],
  at = 1_000,
  overrides: Partial<PeerEnvelope> = {},
  seqs?: number[],
  journal?: Journal,
): PeerEventDraft => ({
  type: "message.admitted",
  at: iso(at),
  envelope: envelope(n, from, to, at, overrides),
  deliveries: to.map((recipient, i) => ({
    recipient,
    seq: seqs?.[i] ?? journal?.state.nextRecipientSeq[recipient] ?? 0,
  })),
});
const claim = (recipient: string, ids: (number | string)[], c: number | string, at = 2_000, generation = 1) =>
  ({
    type: "message.claimed",
    at: iso(at),
    recipient,
    generation,
    claimId: claimId(c),
    via: "tools",
    messageIds: ids.map(msgId),
    deadline: iso(at + 120_000),
  }) satisfies PeerEventDraft;
const receive = (recipient: string, ids: (number | string)[], c: number | string, at = 3_000, generation = 1) =>
  ({
    type: "message.received",
    at: iso(at),
    recipient,
    generation,
    claimId: claimId(c),
    messageIds: ids.map(msgId),
  }) satisfies PeerEventDraft;
const ack = (recipient: string, ids: (number | string)[], at = 4_000, generation = 1) =>
  ({
    type: "message.acknowledged",
    at: iso(at),
    recipient,
    generation,
    messageIds: ids.map(msgId),
  }) satisfies PeerEventDraft;

function team(limits?: PeerLimits): Journal {
  return new Journal(limits).add(opened()).add(register(A)).add(register(B)).add(register(C));
}

/** Admit message `n` from `from` to `to`, numbering each recipient's sequence from the state. */
function send(j: Journal, n: number | string, from: string, to: string[], at = 1_000, overrides = {}) {
  return j.add(admit(n, from, to, at, overrides, undefined, j));
}

describe("peer reducer: the journal's frame", () => {
  it("starts with scope.opened, once, and takes every seq in order", () => {
    const j = new Journal();
    expect(j.refused(register(A))).toBe("PEER_INVALID");
    j.add(opened());
    expect(j.refused(opened())).toBe("PEER_INVALID");
    expect(() => applyPeerEvent(j.state, { ...register(A), seq: 5 })).toThrow(/expected seq 1/);
  });

  it("refuses reserved kinds with PEER_UNSUPPORTED", () => {
    const j = new Journal();
    expect(
      j.refused({
        type: "scope.opened",
        at: iso(0),
        version: 1,
        scope: { kind: "workspace", scopeId, workspaceId: "w" },
      }),
    ).toBe("PEER_UNSUPPORTED");
    j.add(opened());
    expect(j.refused(register(A, { binding: { kind: "principal", principalId: "p" } }))).toBe("PEER_UNSUPPORTED");
  });

  it("keeps pull delivery to principal participants, and principals to pull (#1890)", () => {
    const j = new Journal();
    j.add(opened());
    const principal = { kind: "principal" as const, principalId: "p", threadId: "thr_1" };
    expect(j.refused(register(A, { deliveryMode: "pull" }))).toBe("PEER_INVALID");
    expect(j.refused(register(A, { binding: principal }))).toBe("PEER_INVALID");
    j.add(register(A, { binding: principal, deliveryMode: "pull" }));
    expect(j.state.participants[A]!.deliveryMode).toBe("pull");
    // It reads only through the daemon's tools, never at a checkpoint.
    j.add(register(B));
    expect(j.refused({ ...claim(A, [1], 1), via: "checkpoint" })).toBe("PEER_UNSUPPORTED");
  });

  it("never changes the state it is given", () => {
    const j = team();
    const before = structuredClone(j.state);
    const kept = j.state;
    send(j, 1, A, [B]);
    j.add(claim(B, [1], 1)).add(receive(B, [1], 1));
    expect(kept).toEqual(before);
    expect(kept.messages[msgId(1)]).toBeUndefined();
  });
});

describe("peer reducer: participants", () => {
  it("registers once, at generation 1, open, in the journal's scope", () => {
    const j = team();
    expect(j.state.participants[A]!.generation).toBe(1);
    expect(j.refused(register(A))).toBe("PEER_INVALID");
    expect(j.refused(register(pid("X"), { generation: 2 }))).toBe("PEER_INVALID");
    expect(j.refused(register(pid("X"), { state: "closed", closeReason: "cancelled" }))).toBe("PEER_INVALID");
    expect(j.refused(register(pid("X"), { scopeId: peerRunScopeId("other") }))).toBe("PEER_INVALID");
  });

  it("advances the generation by exactly one, and lapses the old generation's claims as possible duplicates", () => {
    const j = team();
    send(j, 1, A, [B]);
    j.add(claim(B, [1], 1));
    const advance = (generation: number): PeerEventDraft => ({
      type: "participant.generation",
      at: iso(2_500),
      participantId: B,
      generation,
      attempt: { stepRunId: "s_B2" },
      deliveryMode: "checkpoint",
    });
    expect(j.refused(advance(3))).toBe("PEER_STALE");
    expect(j.refused(advance(1))).toBe("PEER_STALE");
    j.add(advance(2));
    expect(j.state.participants[B]).toMatchObject({ generation: 2, deliveryMode: "checkpoint" });
    expect(j.delivery(1, B)).toMatchObject({ state: "pending", redelivery: true, attempts: 1 });
    expect(j.delivery(1, B).claim).toBeUndefined();
    // The old generation can no longer claim, confirm or acknowledge.
    expect(j.refused(receive(B, [1], 1))).toBe("PEER_STALE");
    expect(j.refused({ ...claim(B, [1], 2, 3_000), via: "checkpoint" })).toBe("PEER_STALE");
    j.add({ ...claim(B, [1], 2, 3_000, 2), via: "checkpoint" });
    expect(j.refused(receive(B, [1], 2, 3_500, 1))).toBe("PEER_STALE");
    j.add(receive(B, [1], 2, 3_500, 2));
    expect(j.refused(ack(B, [1], 4_000, 1))).toBe("PEER_STALE");
  });

  it("closes once; pending and claimed deliveries become undeliverable; a closed participant never reopens", () => {
    const j = team();
    send(j, 1, A, [B]);
    send(j, 2, A, [B], 1_100);
    j.add(claim(B, [1], 1));
    j.add({ type: "participant.closed", at: iso(5_000), participantId: B, reason: "step-completed" });
    expect(j.delivery(1, B)).toMatchObject({ state: "undeliverable", undeliverableReason: "recipient-closed" });
    expect(j.delivery(2, B)).toMatchObject({ state: "undeliverable", undeliverableReason: "recipient-closed" });
    expect(j.state.messages[msgId(1)]!.endedAt).toBe(iso(5_000));
    expect(j.refused({ type: "participant.closed", at: iso(5_001), participantId: B, reason: "cancelled" })).toBe(
      "PEER_CLOSED",
    );
    // A replayed registration cannot resurrect it.
    expect(j.refused({ ...register(B), at: iso(5_001) })).toBe("PEER_CLOSED");
    expect(
      j.refused({
        type: "participant.generation",
        at: iso(5_002),
        participantId: B,
        generation: 2,
        attempt: { stepRunId: "x" },
        deliveryMode: "tools",
      }),
    ).toBe("PEER_CLOSED");
    expect(j.refused(admit(3, A, [B], 6_000, {}, [2]))).toBe("PEER_CLOSED");
  });

  it("a revoked close says so on each undeliverable delivery", () => {
    const j = team();
    send(j, 1, A, [B]);
    j.add({ type: "participant.closed", at: iso(5_000), participantId: B, reason: "revoked" });
    expect(j.delivery(1, B).undeliverableReason).toBe("revoked");
  });
});

describe("peer reducer: admission", () => {
  it("gives each recipient its own gap-free sequence and starts every delivery pending", () => {
    const j = team();
    send(j, 1, A, [B, C]);
    send(j, 2, C, [B], 1_100);
    expect(j.delivery(1, B)).toMatchObject({ seq: 0, state: "pending", attempts: 0 });
    expect(j.delivery(2, B).seq).toBe(1);
    expect(j.delivery(1, C).seq).toBe(0);
    expect(j.state.admittedCount).toBe(2);
    expect(j.refused(admit(3, A, [B], 1_200, {}, [5]))).toBe("PEER_INVALID");
    expect(
      j.refused({ ...admit(3, A, [B], 1_200, {}, [2]), deliveries: [{ recipient: C, seq: 1 }] } as PeerEventDraft),
    ).toBe("PEER_INVALID");
  });

  it("refuses an unknown or stale sender, a sender without send, and a recipient outside the group", () => {
    const j = team()
      .add(register(OUTSIDER, { groups: ["other"] }))
      .add(register(pid("RO"), { can: ["receive"] }));
    j.add(register(pid("DEAF"), { can: ["discover", "send"] }));
    expect(j.refused(admit(1, pid("NOBODY"), [B]))).toBe("PEER_NOT_FOUND");
    expect(j.refused(admit(1, A, [B], 1_000, { sender: { participantId: A, generation: 2 } }))).toBe("PEER_STALE");
    expect(j.refused(admit(1, pid("RO"), [B]))).toBe("PEER_FORBIDDEN");
    expect(j.refused(admit(1, A, [OUTSIDER]))).toBe("PEER_NOT_FOUND");
    expect(j.refused(admit(1, A, [pid("NOBODY")]))).toBe("PEER_NOT_FOUND");
    expect(j.refused(admit(1, A, [pid("DEAF")]))).toBe("PEER_FORBIDDEN");
    expect(
      j.refused(admit(1, A, [B], 1_000, { provenance: { ...envelope(1, A, [B], 0).provenance, group: "other" } })),
    ).toBe("PEER_FORBIDDEN");
  });

  it("refuses a reply to a message that is not in the scope, and a second message under one id", () => {
    const j = team();
    expect(j.refused(admit(1, A, [B], 1_000, { inReplyTo: msgId(99) }))).toBe("PEER_NOT_FOUND");
    send(j, 1, A, [B]);
    expect(j.refused(admit(1, C, [B], 1_100, { idempotencyKey: "other" }, [1]))).toBe("PEER_INVALID");
    send(j, 2, B, [A], 1_200, { inReplyTo: msgId(1), threadId: msgId(1) });
  });

  it("names each limit it refuses under, and a replay without limits accepts what was admitted under higher ones", () => {
    const tight = resolvePeerLimits({
      maxFanOut: 1,
      maxBodyBytes: 4,
      maxArtifactRefs: 1,
      ttlMs: 1_000,
      maxMessagesPerScope: 2,
      sendsPerMinute: 1,
      mailboxDepth: 1,
    });
    const limited = (draft: PeerEventDraft) => {
      try {
        applyPeerEvent(j.state, { ...draft, seq: j.state.nextSeq }, { limits: tight });
      } catch (error) {
        return (error as OrreryError).details?.limit;
      }
      return undefined;
    };
    const j = team();
    const short = { body: "hi", expiresAt: iso(1_500) };
    expect(limited(admit(1, A, [B, C], 1_000, short))).toBe("maxFanOut");
    expect(limited(admit(1, A, [B], 1_000, { ...short, body: "too long" }))).toBe("maxBodyBytes");
    expect(
      limited(admit(1, A, [B], 1_000, { ...short, artifactRefs: [{ artifactId: "a" }, { artifactId: "b" }] })),
    ).toBe("maxArtifactRefs");
    expect(limited(admit(1, A, [B], 1_000, { body: "hi" }))).toBe("ttlMs");
    j.state = applyPeerEvent(
      j.state,
      { ...admit(1, A, [B], 1_000, short), seq: j.state.nextSeq },
      {
        limits: tight,
      },
    );
    expect(limited(admit(2, A, [C], 2_000, { body: "hi", expiresAt: iso(2_500) }))).toBe("sendsPerMinute");
    expect(limited(admit(2, C, [B], 2_000, { body: "hi", expiresAt: iso(2_500) }, [1]))).toBe("mailboxDepth");
    // A minute later the sender may send again; the scope's lifetime cap still counts.
    j.state = applyPeerEvent(
      j.state,
      { ...admit(2, A, [C], 70_000, { body: "hi", expiresAt: iso(70_500) }), seq: j.state.nextSeq },
      { limits: tight },
    );
    expect(limited(admit(3, C, [A], 71_000, { body: "hi", expiresAt: iso(71_500) }))).toBe("maxMessagesPerScope");
    // Without limits (a replay) the same events apply.
    expect(() =>
      applyPeerEvent(j.state, { ...admit(3, C, [A, B], 71_000, {}, undefined, j), seq: j.state.nextSeq }, {}),
    ).not.toThrow();
  });

  it("holds an idempotency key while its message is live and for the retention after, then forgets it", () => {
    const j = team(resolvePeerLimits({ idempotencyRetentionMs: 10_000 }));
    send(j, 1, A, [B], 1_000, { idempotencyKey: "k" });
    expect(j.refused(admit(2, A, [B], 1_100, { idempotencyKey: "k" }, [1]))).toBe("PEER_IDEMPOTENCY_CONFLICT");
    expect(j.state.idempotency[A]!.k).toMatchObject({ messageId: msgId(1) });
    j.add(claim(B, [1], 1)).add(receive(B, [1], 1, 3_000));
    expect(j.state.messages[msgId(1)]!.endedAt).toBe(iso(3_000));
    // Still within retention.
    expect(j.refused(admit(2, A, [B], 12_000, { idempotencyKey: "k" }, [1]))).toBe("PEER_IDEMPOTENCY_CONFLICT");
    // After it, the key is forgotten and may name a new message.
    send(j, 2, A, [B], 13_001, { idempotencyKey: "k" });
    expect(j.state.idempotency[A]!.k).toMatchObject({ messageId: msgId(2) });
  });
});

describe("peer reducer: claim, receipt, acknowledgment", () => {
  it("claims pending deliveries for the current generation and fences receipt by claim id and deadline", () => {
    const j = team();
    send(j, 1, A, [B]);
    send(j, 2, A, [B], 1_100);
    expect(j.refused(claim(B, [1], 1, 2_000, 2))).toBe("PEER_STALE");
    expect(j.refused(claim(B, [1, 1], 1))).toBe("PEER_INVALID");
    expect(j.refused(claim(B, [99], 1))).toBe("PEER_NOT_FOUND");
    expect(j.refused({ ...claim(B, [1], 1), deadline: iso(1_000) })).toBe("PEER_INVALID");
    j.add(claim(B, [1], 1));
    expect(j.delivery(1, B)).toMatchObject({ state: "claimed", attempts: 1, claim: { claimId: claimId(1) } });
    expect(j.refused(claim(B, [1], 2))).toBe("PEER_STATE");
    expect(j.refused(claim(B, [2], 1))).toBe("PEER_INVALID"); // claim id in use
    expect(j.refused(receive(B, [1], 9))).toBe("PEER_STALE");
    expect(j.refused(receive(B, [2], 1))).toBe("PEER_STALE");
    expect(j.refused(receive(B, [1], 1, 2_000 + 120_000))).toBe("PEER_STALE"); // past the deadline
    expect(j.refused(ack(B, [1]))).toBe("PEER_STATE");
    j.add(receive(B, [1], 1));
    expect(j.delivery(1, B)).toMatchObject({ state: "received", receivedVia: "tools" });
    expect(j.refused(receive(B, [1], 1))).toBe("PEER_STALE");
    j.add(ack(B, [1]));
    expect(j.delivery(1, B).state).toBe("acknowledged");
    expect(j.refused(ack(B, [1]))).toBe("PEER_STATE");
  });

  it("claims by tools only for a tools participant", () => {
    const j = team().add(register(pid("CP"), { deliveryMode: "checkpoint", can: ["receive"] }));
    send(j, 1, A, [pid("CP")]);
    expect(j.refused(claim(pid("CP"), [1], 1))).toBe("PEER_UNSUPPORTED");
    j.add({ ...claim(pid("CP"), [1], 1), via: "checkpoint" });
  });

  it("lapses a claim back to pending with its backoff, and refuses a claim before it", () => {
    const j = team();
    send(j, 1, A, [B]);
    j.add(claim(B, [1], 1));
    expect(
      j.refused({
        type: "message.claim-lapsed",
        at: iso(3_000),
        recipient: B,
        claimId: claimId(9),
        notBefore: iso(4_000),
        mayHaveReached: false,
      }),
    ).toBe("PEER_STALE");
    j.add({
      type: "message.claim-lapsed",
      at: iso(3_000),
      recipient: B,
      claimId: claimId(1),
      notBefore: iso(9_000),
      mayHaveReached: false,
    });
    expect(j.delivery(1, B)).toMatchObject({ state: "pending", notBefore: iso(9_000) });
    expect(j.delivery(1, B).redelivery).toBeUndefined();
    expect(j.refused(claim(B, [1], 2, 5_000))).toBe("PEER_STATE");
    expect(claimablePeerDeliveries(j.state, B, T0 + 5_000)).toHaveLength(0);
    j.add(claim(B, [1], 2, 9_000));
    expect(j.delivery(1, B).attempts).toBe(2);
  });

  it("fails a delivery only when its attempts are spent, and refuses a claim past them", () => {
    const j = team(resolvePeerLimits({ maxDeliveryAttempts: 1 }));
    send(j, 1, A, [B]);
    expect(j.refused({ type: "message.failed", at: iso(1_500), messageId: msgId(1), recipient: B })).toBe("PEER_STATE");
    j.add(claim(B, [1], 1));
    j.add({
      type: "message.claim-lapsed",
      at: iso(3_000),
      recipient: B,
      claimId: claimId(1),
      notBefore: iso(3_000),
      mayHaveReached: true,
    });
    expect(j.refused(claim(B, [1], 2, 4_000))).toBe("PEER_LIMIT");
    j.add({ type: "message.failed", at: iso(4_000), messageId: msgId(1), recipient: B });
    expect(j.delivery(1, B).state).toBe("failed");
  });
});

describe("peer reducer: cancel, expiry, undeliverable", () => {
  it("cancel and receipt: exactly one wins", () => {
    const received = team();
    send(received, 1, A, [B]);
    received.add(claim(B, [1], 1)).add(receive(B, [1], 1));
    const cancel = { type: "message.cancelled", at: iso(5_000), messageId: msgId(1), by: "sender" } as const;
    expect(received.refused(cancel)).toBe("PEER_STATE");

    const cancelled = team();
    send(cancelled, 1, A, [B]);
    cancelled.add(claim(B, [1], 1)).add(cancel);
    expect(cancelled.delivery(1, B)).toMatchObject({ state: "cancelled", cancelledBy: "sender" });
    expect(cancelled.delivery(1, B).claim).toBeUndefined();
    expect(cancelled.refused(receive(B, [1], 1, 6_000))).toBe("PEER_STALE");
  });

  it("cancels named recipients only, and an operator's cancel names the operator", () => {
    const j = team();
    send(j, 1, A, [B, C]);
    expect(j.refused({ type: "message.cancelled", at: iso(2_000), messageId: msgId(1), by: "operator" })).toBe(
      "PEER_INVALID",
    );
    j.add({
      type: "message.cancelled",
      at: iso(2_000),
      messageId: msgId(1),
      by: "operator",
      principalId: "op",
      recipients: [C],
    });
    expect(j.delivery(1, C).state).toBe("cancelled");
    expect(j.delivery(1, B).state).toBe("pending");
    expect(
      j.refused({ type: "message.cancelled", at: iso(2_100), messageId: msgId(1), by: "sender", recipients: [C] }),
    ).toBe("PEER_STATE");
    expect(j.refused({ type: "message.cancelled", at: iso(2_100), messageId: msgId(99), by: "sender" })).toBe(
      "PEER_NOT_FOUND",
    );
  });

  it("expires only after the message's time, and a claim after it is refused", () => {
    const j = team();
    send(j, 1, A, [B], 1_000, { expiresAt: iso(10_000) });
    const expire = (at: number): PeerEventDraft => ({
      type: "message.expired",
      at: iso(at),
      messageId: msgId(1),
      recipients: [B],
    });
    expect(j.refused(expire(9_999))).toBe("PEER_STATE");
    expect(j.refused(claim(B, [1], 1, 10_000))).toBe("PEER_STATE");
    expect(duePeerSweep(j.state, T0 + 10_000).expired.get(msgId(1))).toEqual([B]);
    expect(nextPeerSweepAt(j.state, T0 + 1_000)).toBe(T0 + 10_000);
    j.add(expire(10_000));
    expect(j.delivery(1, B).state).toBe("expired");
    expect(j.refused(expire(10_001))).toBe("PEER_STATE");
    expect(nextPeerSweepAt(j.state, T0 + 10_000)).toBeUndefined();
  });

  it("marks one recipient undeliverable", () => {
    const j = team();
    send(j, 1, A, [B]);
    j.add({
      type: "message.undeliverable",
      at: iso(2_000),
      messageId: msgId(1),
      recipient: B,
      reason: "bridge-refused",
    });
    expect(j.delivery(1, B)).toMatchObject({ state: "undeliverable", undeliverableReason: "bridge-refused" });
    expect(
      j.refused({
        type: "message.undeliverable",
        at: iso(2_100),
        messageId: msgId(1),
        recipient: B,
        reason: "revoked",
      }),
    ).toBe("PEER_STATE");
  });

  it("hands high priority out first, then each recipient's own order", () => {
    const j = team();
    send(j, 1, A, [B]);
    send(j, 2, C, [B], 1_100, { priority: "high" });
    send(j, 3, A, [B], 1_200);
    expect(claimablePeerDeliveries(j.state, B, T0 + 2_000).map((q) => q.message.envelope.messageId)).toEqual([
      msgId(2),
      msgId(1),
      msgId(3),
    ]);
  });
});

// ------------------------------------------------------------ the property test

/** mulberry32: a small seeded generator, so a failing sequence is reproducible from its seed. */
function rng(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function propose(random: () => number, state: PeerScopeState, step: number): PeerEventDraft {
  const pick = <T>(items: readonly T[]): T => items[Math.floor(random() * items.length)]!;
  const people = [A, B, C, pid("D"), OUTSIDER];
  const at = step * 7_000;
  const known = Object.keys(state.messages);
  const anyMessage = () => (known.length > 0 && random() < 0.9 ? pick(known) : msgId(`x${step}`));
  const gen = (id: string) => (state.participants[id]?.generation ?? 1) + (random() < 0.15 ? 1 : 0);
  const heldClaim = (id: string) => {
    for (const record of Object.values(state.messages)) {
      const claimed = record.deliveries[id]?.claim;
      if (claimed && random() < 0.8) return claimed.claimId;
    }
    return claimId(`y${step}`);
  };
  const choice = random();
  if (choice < 0.08) {
    const id = pick(people);
    return register(id, id === OUTSIDER ? { groups: ["other"] } : {});
  }
  if (choice < 0.13)
    return {
      type: "participant.generation",
      at: iso(at),
      participantId: pick(people),
      generation: 1 + Math.floor(random() * 3),
      attempt: { stepRunId: `s${step}` },
      deliveryMode: pick(["tools", "checkpoint"] as const),
    };
  if (choice < 0.16)
    return {
      type: "participant.closed",
      at: iso(at),
      participantId: pick(people),
      reason: pick(["step-completed", "revoked"] as const),
    };
  if (choice < 0.4) {
    const from = pick(people);
    const to = [...new Set([pick(people), ...(random() < 0.3 ? [pick(people)] : [])])].filter((p) => p !== from);
    if (to.length === 0) to.push(from === A ? B : A);
    const draft = admit(`m${step}`, from, to, at, {
      sender: { participantId: from, generation: gen(from) },
      idempotencyKey: random() < 0.2 ? "shared" : `k${step}`,
      expiresAt: iso(at + pick([5_000, 30_000, 600_000])),
      priority: pick(["normal", "high"] as const),
      ...(known.length > 0 && random() < 0.3 ? { inReplyTo: pick(known) } : {}),
    });
    return {
      ...draft,
      deliveries: to.map((recipient) => ({
        recipient,
        seq: (state.nextRecipientSeq[recipient] ?? 0) + (random() < 0.05 ? 1 : 0),
      })),
    } as PeerEventDraft;
  }
  const who = pick(people);
  if (choice < 0.55) {
    const queue = claimablePeerDeliveries(state, who, T0 + at).map((q) => q.message.envelope.messageId);
    const ids =
      queue.length > 0 && random() < 0.85 ? queue.slice(0, 1 + Math.floor(random() * queue.length)) : [anyMessage()];
    return {
      type: "message.claimed",
      at: iso(at),
      recipient: who,
      generation: gen(who),
      claimId: claimId(`c${step}`),
      via: pick(["tools", "checkpoint"] as const),
      messageIds: ids,
      deadline: iso(at + pick([3_000, 20_000])),
    };
  }
  if (choice < 0.62)
    return {
      type: "message.claim-lapsed",
      at: iso(at),
      recipient: who,
      claimId: heldClaim(who),
      notBefore: iso(at + 1_000),
      mayHaveReached: random() < 0.5,
    };
  if (choice < 0.75) {
    const c = heldClaim(who);
    const ids = Object.values(state.messages)
      .filter((m) => m.deliveries[who]?.claim?.claimId === c)
      .map((m) => m.envelope.messageId);
    return {
      type: "message.received",
      at: iso(at),
      recipient: who,
      generation: gen(who),
      claimId: c,
      messageIds: ids.length > 0 ? ids : [anyMessage()],
    };
  }
  if (choice < 0.83)
    return {
      type: "message.acknowledged",
      at: iso(at),
      recipient: who,
      generation: gen(who),
      messageIds: [anyMessage()],
    };
  if (choice < 0.9) return { type: "message.cancelled", at: iso(at), messageId: anyMessage(), by: "sender" };
  if (choice < 0.95) {
    const id = anyMessage();
    return {
      type: "message.expired",
      at: iso(at),
      messageId: id,
      recipients: Object.keys(state.messages[id]?.deliveries ?? { [who]: 1 }),
    };
  }
  if (choice < 0.98)
    return {
      type: "message.undeliverable",
      at: iso(at),
      messageId: anyMessage(),
      recipient: who,
      reason: "recipient-closed",
    };
  return { type: "message.failed", at: iso(at), messageId: anyMessage(), recipient: who };
}

describe("peer reducer: random event sequences", () => {
  it("refuses with a typed peer code and changes nothing, or applies; a replay always gives the same state", () => {
    const limits = resolvePeerLimits({ maxDeliveryAttempts: 3, mailboxDepth: 6, sendsPerMinute: 20 });
    for (let seed = 1; seed <= 60; seed++) {
      const random = rng(seed);
      const j = new Journal(limits).add(opened());
      const refusals = new Map<string, number>();
      for (let step = 1; step <= 250; step++) {
        const draft = propose(random, j.state, step);
        const before = j.state;
        // JSON, not structuredClone: the key maps have no prototype, and a refusal must change no byte.
        const snapshot = JSON.stringify(before);
        let next: PeerScopeState;
        try {
          next = j.try(draft);
        } catch (error) {
          if (!(error instanceof OrreryError) || !isPeerErrorCode(error.code))
            throw new Error(`seed ${seed} step ${step}: untyped refusal`, { cause: error });
          refusals.set(error.code, (refusals.get(error.code) ?? 0) + 1);
          expect(JSON.stringify(before) === snapshot).toBe(true);
          continue;
        }
        expect(JSON.stringify(before) === snapshot).toBe(true);
        // Every delivery moved along an allowed edge; a closed participant stayed closed.
        for (const [id, record] of Object.entries(next.messages))
          for (const [recipient, delivery] of Object.entries(record.deliveries)) {
            const was = before.messages[id]?.deliveries[recipient]?.state;
            if (was && was !== delivery.state)
              expect(PEER_DELIVERY_TRANSITIONS[was], `seed ${seed} step ${step}`).toContain(delivery.state);
          }
        for (const [id, p] of Object.entries(before.participants))
          if (p.state === "closed") expect(next.participants[id]!.state).toBe("closed");
        j.add(draft);
      }
      expect(j.state.nextSeq).toBe(j.events.length);
      expect(replayPeerEvents(j.events)).toEqual(j.state);
      expect(foldPeerEvents(applyPeerEvent, j.events)).toEqual(j.state);
      // Folding in two halves from a kept state gives the same as one replay.
      const half = Math.floor(j.events.length / 2);
      expect(replayPeerEvents(j.events.slice(half), replayPeerEvents(j.events.slice(0, half)))).toEqual(j.state);
      expect(refusals.size).toBeGreaterThan(2);
    }
  });

  it("the defaults are the reducer's retention", () => {
    expect(PEER_LIMIT_DEFAULTS.idempotencyRetentionMs).toBe(24 * 60 * 60_000);
  });
});

describe("peer reducer: idempotency keys are journal data", () => {
  const DAY = 24 * 60 * 60_000;
  const week = resolvePeerLimits({ idempotencyRetentionMs: 7 * DAY });

  it("replays a non-default retention exactly as the writer held it, whole, split or after a reopen", () => {
    const j = team(week);
    send(j, 1, A, [B], 1_000, { idempotencyKey: "k" });
    j.add(claim(B, [1], 1)).add(receive(B, [1], 1, 3_000));
    // Day 2: the same sender sends under another key. The writer still holds "k" (7 days).
    send(j, 2, A, [B], 2 * DAY, { idempotencyKey: "other" });
    expect(heldPeerIdempotencyKey(j.state, A, "k", T0 + 2 * DAY)).toMatchObject({ messageId: msgId(1) });
    expect(replayPeerEvents(j.events)).toEqual(j.state);
    expect(foldPeerEvents(applyPeerEvent, j.events)).toEqual(j.state);
    for (let cut = 1; cut < j.events.length; cut++)
      expect(replayPeerEvents(j.events.slice(cut), replayPeerEvents(j.events.slice(0, cut)))).toEqual(j.state);
    // Reopened under today's configuration (the default 24 hours): the key still conflicts.
    const reopened = new Journal(resolvePeerLimits());
    reopened.state = replayPeerEvents(j.events);
    expect(reopened.refused(admit(3, A, [B], 2 * DAY + 1_000, { idempotencyKey: "k" }, [2]))).toBe(
      "PEER_IDEMPOTENCY_CONFLICT",
    );
    // After the recorded week it is free again.
    send(reopened, 3, A, [B], 3_000 + 7 * DAY, { idempotencyKey: "k" });
    expect(heldPeerIdempotencyKey(reopened.state, A, "k", T0 + 7 * DAY + 3_000)).toMatchObject({
      messageId: msgId(3),
    });
  });

  it("refuses a writer's admission that does not record the retention in force", () => {
    const j = team(week);
    const event = { ...admit(1, A, [B]), seq: j.state.nextSeq };
    expect(() => applyPeerEvent(j.state, event, { limits: week })).toThrow(/retention in force/);
    expect(() =>
      applyPeerEvent(j.state, { ...event, idempotencyRetentionMs: 7 * DAY } as PeerEvent, { limits: week }),
    ).not.toThrow();
  });

  it.each(["__proto__", "constructor", "toString", "hasOwnProperty", "messageId", "contentHash"])(
    "treats the key %j as data, on write, on replay and after a JSON round trip",
    (key) => {
      const j = team();
      send(j, 1, A, [B], 1_000, { idempotencyKey: key });
      const conflict = (journal: Journal, content: string, n = 2, seq = 1, at = 1_100) => {
        try {
          journal.try(admit(n, A, [B], at, { idempotencyKey: key, contentHash: content }, [seq]));
        } catch (error) {
          return { code: (error as OrreryError).code, ...(error as OrreryError).details };
        }
        return undefined;
      };
      const same = envelope(1, A, [B], 1_000).contentHash;
      expect(conflict(j, same)).toMatchObject({ code: "PEER_IDEMPOTENCY_CONFLICT", sameContent: true });
      expect(conflict(j, "f".repeat(64))).toMatchObject({ code: "PEER_IDEMPOTENCY_CONFLICT", sameContent: false });
      // A normal key is unaffected by the odd one.
      send(j, 2, A, [B], 1_200, { idempotencyKey: "normal" });
      const replayed = new Journal();
      replayed.state = replayPeerEvents(j.events);
      expect(replayed.state).toEqual(j.state);
      expect(conflict(replayed, "f".repeat(64), 3, 2, 1_300)).toMatchObject({ sameContent: false });
      const roundTrip = new Journal();
      roundTrip.state = JSON.parse(JSON.stringify(j.state)) as PeerScopeState;
      expect(heldPeerIdempotencyKey(roundTrip.state, A, key, T0 + 1_300)).toMatchObject({ messageId: msgId(1) });
      expect(conflict(roundTrip, "f".repeat(64), 3, 2, 1_300)).toMatchObject({ sameContent: false });
      expect(heldPeerIdempotencyKey(j.state, A, "valueOf", T0)).toBeUndefined();
    },
  );

  it("answers a same-content retry as the admitted message, before any limit the original fills", () => {
    const j = team(resolvePeerLimits({ mailboxDepth: 1, sendsPerMinute: 1, maxMessagesPerScope: 1 }));
    send(j, 1, A, [B], 1_000, { idempotencyKey: "k" });
    try {
      j.try(admit(2, A, [B], 1_100, { idempotencyKey: "k", contentHash: envelope(1, A, [B], 0).contentHash }, [1]));
      expect.unreachable("the retry was admitted");
    } catch (error) {
      expect((error as OrreryError).code).toBe("PEER_IDEMPOTENCY_CONFLICT");
      expect((error as OrreryError).details).toMatchObject({ messageId: msgId(1), sameContent: true });
    }
  });
});

describe("peer reducer: time and leases", () => {
  it("refuses event time that goes backwards", () => {
    const j = team();
    send(j, 1, A, [B], 5_000);
    expect(j.refused(admit(2, A, [B], 4_999, {}, [1]))).toBe("PEER_INVALID");
    send(j, 2, A, [B], 5_000);
  });

  it("admits under limits only a message created by its admission and not yet expired", () => {
    const j = team();
    expect(j.refused(admit(1, A, [B], 1_000, { createdAt: iso(1_001), expiresAt: iso(60_000) }))).toBe("PEER_INVALID");
    expect(j.refused(admit(1, A, [B], 1_000, { createdAt: iso(0), expiresAt: iso(1_000) }))).toBe("PEER_INVALID");
    send(j, 1, A, [B], 1_000, { createdAt: iso(500), expiresAt: iso(30_000) });
    expect(j.state.messages[msgId(1)]!.admittedAt).toBe(iso(1_000));
  });

  it("bounds a claim's lease by claimTtlMs under limits, and a lapse's backoff by its own time", () => {
    const j = team(resolvePeerLimits({ claimTtlMs: 60_000 }));
    send(j, 1, A, [B]);
    expect(j.refused({ ...claim(B, [1], 1), deadline: iso(2_000 + 60_001) })).toBe("PEER_LIMIT");
    j.add({ ...claim(B, [1], 1), deadline: iso(2_000 + 60_000) });
    expect(
      j.refused({
        type: "message.claim-lapsed",
        at: iso(3_000),
        recipient: B,
        claimId: claimId(1),
        notBefore: iso(2_999),
        mayHaveReached: false,
      }),
    ).toBe("PEER_INVALID");
  });

  it("refuses a send from a checkpoint participant, which has no tools", () => {
    const j = team().add(register(pid("CP"), { deliveryMode: "checkpoint" }));
    expect(j.refused(admit(1, pid("CP"), [B]))).toBe("PEER_FORBIDDEN");
  });

  it("keeps a delivery with spent attempts out of the claimable queue and owes it a message.failed", () => {
    const j = team(resolvePeerLimits({ maxDeliveryAttempts: 1 }));
    send(j, 1, A, [B]);
    send(j, 2, A, [B], 1_100);
    j.add(claim(B, [1], 1)).add({
      type: "message.claim-lapsed",
      at: iso(3_000),
      recipient: B,
      claimId: claimId(1),
      notBefore: iso(3_000),
      mayHaveReached: false,
    });
    const options = { maxDeliveryAttempts: 1 };
    const queue = claimablePeerDeliveries(j.state, B, T0 + 4_000, options).map((q) => q.message.envelope.messageId);
    expect(queue).toEqual([msgId(2)]);
    expect(duePeerSweep(j.state, T0 + 4_000, options).failed).toEqual([{ messageId: msgId(1), recipient: B }]);
    expect(duePeerSweep(j.state, T0 + 4_000).failed).toEqual([]);
  });
});

describe("peer reducer: replay cost", () => {
  /** A journal of `n` messages, each admitted, claimed and received, written without applying it. */
  function journal(n: number): PeerEvent[] {
    const drafts: PeerEventDraft[] = [opened(), register(A), register(B), register(C)];
    for (let i = 0; i < n; i++) {
      const at = 1_000 + i * 10;
      drafts.push(admit(i, A, [B], at, {}, [i]), claim(B, [i], i, at + 1), receive(B, [i], i, at + 2));
    }
    return drafts.map((draft, seq) => ({ ...draft, seq }));
  }
  const best = (events: PeerEvent[]) => {
    let fastest = Number.POSITIVE_INFINITY;
    for (let run = 0; run < 3; run++) {
      const start = performance.now();
      replayPeerEvents(events);
      fastest = Math.min(fastest, performance.now() - start);
    }
    return fastest;
  };

  it("grows in proportion to the journal, not its square", () => {
    const small = journal(1_000);
    const large = journal(4_000);
    best(small);
    // Four times the events: a linear replay takes about four times as long, a quadratic one sixteen.
    expect(best(large) / Math.max(best(small), 1)).toBeLessThan(9);
  });
});
