// The mailbox journal's reducer over made-up event sequences: every refusal with its message and
// details, and the state the journal folds to.
import {
  applyPeerEvent,
  claimablePeerDeliveries,
  duePeerSweep,
  EMPTY_PEER_SCOPE_STATE,
  keyedId,
  nextPeerSweepAt,
  OrreryError,
  peerContentHash,
  peerParticipantId,
  peerRunScopeId,
  replayPeerEvents,
  resolvePeerLimits,
} from "@orrery/core";

const T0 = Date.parse("2026-12-10T00:00:00.000Z");
const iso = (ms) => new Date(T0 + ms).toISOString();
const scopeId = peerRunScopeId("run_ROOT");
const pid = (name) => peerParticipantId(scopeId, `step_${name}`);
const msgId = (n) => keyedId("msg", "test", String(n));
const claimId = (n) => keyedId("pcl", "test", String(n));
const people = ["A", "B", "C", "D", "OUT"].map(pid);
const [A, B, , , OUTSIDER] = people;

const opened = () => ({
  type: "scope.opened",
  at: iso(0),
  version: 1,
  scope: { kind: "run", scopeId, rootRunId: "run_ROOT" },
});

const participant = (id, over = {}) => ({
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
  ...over,
});

/** One event that may or may not apply to `state`, leaning towards ones that do. */
function propose(random, state, step) {
  const pick = (items) => items[Math.floor(random() * items.length)];
  const at = step * 7_000 - (random() < 0.02 ? 20_000 : 0);
  const known = Object.keys(state.messages);
  const anyMessage = () => (known.length > 0 && random() < 0.9 ? pick(known) : msgId(`x${step}`));
  const gen = (id) => (state.participants[id]?.generation ?? 1) + (random() < 0.1 ? 1 : 0);
  const heldClaim = (id) => {
    for (const record of Object.values(state.messages)) {
      const claimed = record.deliveries[id]?.claim;
      if (claimed && random() < 0.8) return claimed.claimId;
    }
    return claimId(`y${step}`);
  };
  const who = pick(people);
  const choice = random();
  if (choice < 0.1) {
    const odd = random();
    return {
      type: "participant.registered",
      at: iso(at),
      participant: participant(who, {
        ...(who === OUTSIDER ? { groups: ["other"] } : {}),
        ...(odd < 0.05 ? { deliveryMode: "pull" } : {}),
        ...(odd > 0.05 && odd < 0.1 ? { generation: 2 } : {}),
        ...(odd > 0.1 && odd < 0.15 ? { can: ["receive"] } : {}),
        ...(odd > 0.15 && odd < 0.2 ? { groups: ["team", "team"] } : {}),
        ...(odd > 0.2 && odd < 0.3
          ? { binding: { kind: "principal", principalId: "p", threadId: "thr_1" }, deliveryMode: "pull" }
          : {}),
        ...(odd > 0.3 && odd < 0.35 ? { binding: { kind: "principal", principalId: "p" } } : {}),
        ...(odd > 0.35 && odd < 0.4 ? { state: "closed", closeReason: "revoked" } : {}),
        ...(odd > 0.4 && odd < 0.45 ? { scopeId: peerRunScopeId("other") } : {}),
      }),
    };
  }
  if (choice < 0.13)
    return {
      type: "participant.generation",
      at: iso(at),
      participantId: who,
      generation: (state.participants[who]?.generation ?? 1) + pick([0, 1, 1, 1, 2]),
      attempt: { stepRunId: `s${step}` },
      deliveryMode: pick(["tools", "tools", "tools", "checkpoint"]),
    };
  if (choice < 0.145)
    return { type: "participant.closed", at: iso(at), participantId: who, reason: pick(["step-completed", "revoked"]) };
  if (choice < 0.4) {
    const to = [...new Set([pick(people), ...(random() < 0.3 ? [pick(people)] : [])])].filter((p) => p !== who);
    if (to.length === 0) to.push(who === A ? B : A);
    const body = pick(["short", "é".repeat(20), "x".repeat(60)]);
    const content = { recipients: to, kind: "note", priority: "normal", intent: "inbox", body, artifactRefs: [] };
    return {
      type: "message.admitted",
      at: iso(at),
      envelope: {
        v: 1,
        messageId: random() < 0.02 ? anyMessage() : msgId(`m${step}`),
        scopeId: random() < 0.02 ? peerRunScopeId("other") : scopeId,
        sender: { participantId: who, generation: gen(who) },
        recipients: to,
        ...(known.length > 0 && random() < 0.3 ? { inReplyTo: anyMessage() } : {}),
        kind: "note",
        priority: pick(["normal", "high"]),
        intent: "inbox",
        createdAt: iso(at + pick([0, 0, 0, 0, 0, 0, 0, 1])),
        expiresAt: iso(at + pick([0, 5_000, 30_000, 600_000, 600_000, 7_200_000])),
        body,
        artifactRefs: random() < 0.1 ? [{ artifactId: "a" }, { artifactId: "b", runId: "r" }] : [],
        idempotencyKey: random() < 0.3 ? pick(["shared", "__proto__", "17"]) : `k${step}`,
        contentHash: peerContentHash(content),
        provenance: {
          workflowId: "wf",
          workflowVersion: "1",
          configurationGeneration: "g1",
          group: random() < 0.95 ? "team" : "other",
        },
      },
      deliveries: to.map((recipient) => ({
        recipient,
        seq: (state.nextRecipientSeq[recipient] ?? 0) + (random() < 0.03 ? 1 : 0),
      })),
      ...(random() < 0.95 ? { idempotencyRetentionMs: 100_000 } : {}),
    };
  }
  if (choice < 0.58) {
    const queue = claimablePeerDeliveries(state, who, T0 + at).map((q) => q.message.envelope.messageId);
    const ids =
      queue.length > 0 && random() < 0.9 ? queue.slice(0, 1 + Math.floor(random() * queue.length)) : [anyMessage()];
    return {
      type: "message.claimed",
      at: iso(at),
      recipient: who,
      generation: gen(who),
      claimId: random() < 0.95 ? claimId(`c${step}`) : heldClaim(who),
      via: pick(["tools", "tools", "tools", "checkpoint"]),
      messageIds: random() < 0.97 ? ids : [...ids, ids[0]],
      deadline: iso(at + pick([0, 20_000, 60_000, 60_000, 120_001])),
    };
  }
  if (choice < 0.65)
    return {
      type: "message.claim-lapsed",
      at: iso(at),
      recipient: who,
      claimId: heldClaim(who),
      notBefore: iso(at + pick([-1, 0, 1_000, 10_000])),
      mayHaveReached: random() < 0.5,
    };
  if (choice < 0.77) {
    const held = heldClaim(who);
    const ids = Object.values(state.messages)
      .filter((m) => m.deliveries[who]?.claim?.claimId === held)
      .map((m) => m.envelope.messageId);
    return {
      type: "message.received",
      at: iso(at),
      recipient: who,
      generation: gen(who),
      claimId: held,
      messageIds: ids.length > 0 ? ids : [anyMessage()],
    };
  }
  if (choice < 0.84)
    return {
      type: "message.acknowledged",
      at: iso(at),
      recipient: who,
      generation: gen(who),
      messageIds: [anyMessage()],
    };
  if (choice < 0.91) {
    const messageId = anyMessage();
    return {
      type: "message.cancelled",
      at: iso(at),
      messageId,
      ...pick([{ by: "sender" }, { by: "operator", principalId: "op" }, { by: "operator" }]),
      ...(random() < 0.3 ? { recipients: Object.keys(state.messages[messageId]?.deliveries ?? { [who]: 1 }) } : {}),
    };
  }
  if (choice < 0.96) {
    const messageId = anyMessage();
    return {
      type: "message.expired",
      at: iso(at),
      messageId,
      recipients: Object.keys(state.messages[messageId]?.deliveries ?? { [who]: 1 }),
    };
  }
  if (choice < 0.98)
    return {
      type: "message.undeliverable",
      at: iso(at),
      messageId: anyMessage(),
      recipient: who,
      reason: "bridge-refused",
    };
  return { type: "message.failed", at: iso(at), messageId: anyMessage(), recipient: who };
}

const LIMITS = resolvePeerLimits({
  maxDeliveryAttempts: 3,
  mailboxDepth: 6,
  sendsPerMinute: 4,
  maxFanOut: 1,
  maxBodyBytes: 50,
  maxArtifactRefs: 1,
  ttlMs: 600_000,
  claimTtlMs: 60_000,
  idempotencyRetentionMs: 100_000,
  maxMessagesPerScope: 30,
});
const ROOMY = resolvePeerLimits({ idempotencyRetentionMs: 100_000, maxDeliveryAttempts: 4 });

/** What each event is answered with, given the state the ones before it left. */
function walk(events, limits) {
  let state = EMPTY_PEER_SCOPE_STATE;
  const applied = [];
  const answers = events.map((draft) => {
    const event = { ...draft, seq: draft.seq ?? state.nextSeq };
    try {
      state = applyPeerEvent(state, event, limits ? { limits } : {});
      applied.push(event);
      return null;
    } catch (error) {
      if (!(error instanceof OrreryError)) throw error;
      return { code: error.code, message: error.message, details: error.details };
    }
  });
  return { state, applied, answers };
}

export default {
  walk: {
    run: ({ limits, events }) => {
      const { state, applied, answers } = walk(events, limits);
      const last = state.lastAt ? Date.parse(state.lastAt) : 0;
      const options = { maxDeliveryAttempts: 3 };
      const sweep = duePeerSweep(state, last + 30_000, options);
      return {
        answers,
        state,
        replayed: JSON.stringify(replayPeerEvents(applied)) === JSON.stringify(state),
        claimable: people.map((id) =>
          claimablePeerDeliveries(state, id, last + 5_000, options).map((q) => q.message.envelope.messageId),
        ),
        sweep: { expired: Object.fromEntries(sweep.expired), lapsed: sweep.lapsed, failed: sweep.failed },
        next: nextPeerSweepAt(state, last) ?? null,
      };
    },
    *cases({ random }) {
      for (const [name, limits] of [
        ["tight limits", LIMITS],
        ["roomy limits", ROOMY],
        ["a replay", undefined],
      ])
        for (let i = 0; i < 4; i++) {
          let state = EMPTY_PEER_SCOPE_STATE;
          const events =
            random() < 0.5 ? [] : [{ type: "participant.registered", at: iso(0), participant: participant(A) }];
          events.push(
            opened(),
            ...people.slice(0, i % 2 ? 4 : 2).map((id) => ({
              type: "participant.registered",
              at: iso(0),
              participant: participant(id),
            })),
          );
          state = walk(events, limits).state;
          for (let step = 1; step <= 90; step++) {
            const event = propose(random, state, step);
            if (random() < 0.01) event.seq = 3;
            events.push(event);
            try {
              state = applyPeerEvent(state, { ...event, seq: event.seq ?? state.nextSeq }, limits ? { limits } : {});
            } catch {
              // Refused: the next event is proposed from the same state.
            }
          }
          yield { name: `${name} ${i + 1}`, input: { ...(limits ? { limits } : {}), events } };
        }
    },
  },
  "content-hash": {
    run: peerContentHash,
    cases: [
      {
        recipients: ["b", "a", "b"],
        kind: "note",
        priority: "normal",
        intent: "inbox",
        body: "hé\n",
        artifactRefs: [],
      },
      {
        recipients: ["\u{1F600}", "\uFFFD"],
        kind: "answer",
        priority: "high",
        intent: "steer",
        body: "",
        inReplyTo: "msg_1",
        threadId: "msg_2",
        artifactRefs: [{ artifactId: "x" }, { artifactId: "y", runId: "run_1" }],
      },
    ].map((input) => ({ input })),
  },
};
