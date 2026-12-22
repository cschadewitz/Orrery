// Peer collaboration's contract (#1853, ADR 0013): ids, scope, participant, envelope, limits,
// journal events, reserved kinds, address derivation, tool arguments and the flag.
import { describe, expect, it } from "vitest";
import {
  EMPTY_PEER_SCOPE_STATE,
  FEATURES,
  InboxWaitArgsSchema,
  OrreryError,
  PEER_ERROR_CODES,
  PEER_LIMIT_CEILINGS,
  PEER_LIMIT_DEFAULTS,
  PEER_TERMINAL_DELIVERY_STATES,
  PEER_TOKEN_TTL_MS,
  PEER_TOOL_NAMES,
  PeerEnvelopeSchema,
  PeerEventSchema,
  PeerLimitsSchema,
  PeerMessageIdSchema,
  PeerParticipantIdSchema,
  PeerParticipantSchema,
  PeerSendArgsSchema,
  PeerTokenClaimsSchema,
  assertPeerEventSupported,
  bridgedPeerParticipantId,
  derivedPeerIdempotencyKey,
  featureRegistry,
  foldPeerEvents,
  isPeerErrorCode,
  isTerminalPeerDelivery,
  newId,
  peerBodyBytes,
  peerContentHash,
  peerParticipantId,
  peerRunScopeId,
  peerToolInputSchema,
  resolvePeerLimits,
  type PeerEnvelope,
  type PeerEvent,
  type PeerParticipant,
} from "../src/index.js";
import * as schemas from "../src/schemas.js";

const scopeId = peerRunScopeId("run_ROOT");
const alice = peerParticipantId(scopeId, "step_ALICE");
const bob = peerParticipantId(scopeId, "step_BOB");

const participant = (overrides: Partial<PeerParticipant> = {}): PeerParticipant => ({
  participantId: alice,
  scopeId,
  groups: ["build-team"],
  binding: { kind: "step", runId: "run_ROOT", delegationId: "step_ALICE", nodeId: "api" },
  label: "API",
  ownerPrincipalId: "owner",
  generation: 1,
  attempt: { stepRunId: "step_ALICE" },
  can: ["discover", "send", "receive"],
  deliveryMode: "tools",
  steer: false,
  inboxTurns: 1,
  state: "registered",
  registeredAt: "2026-12-10T00:00:00.000Z",
  ...overrides,
});

const envelope = (overrides: Partial<PeerEnvelope> = {}): PeerEnvelope => ({
  v: 1,
  messageId: newId("msg"),
  scopeId,
  sender: { participantId: alice, generation: 1 },
  recipients: [bob],
  kind: "question",
  priority: "normal",
  intent: "inbox",
  createdAt: "2026-12-10T00:00:00.000Z",
  expiresAt: "2026-12-10T01:00:00.000Z",
  body: "Which port does the API listen on?",
  artifactRefs: [],
  idempotencyKey: "k1",
  contentHash: "0".repeat(64),
  provenance: { workflowId: "wf", workflowVersion: "1", configurationGeneration: "g1", group: "build-team" },
  ...overrides,
});

describe("the peer-collaboration flag", () => {
  it("is registered as experimental under the tracking issue, and off by default", () => {
    const flag = FEATURES.find((f) => f.name === "peer-collaboration");
    expect(flag).toMatchObject({ stage: "experimental", issue: 1853 });
    const registry = featureRegistry(FEATURES);
    expect(registry.enabled("peer-collaboration", { env: {} })).toBe(false);
    expect(registry.enabled("peer-collaboration", { env: { ORRERY_EXPERIMENTAL: "peer-collaboration" } })).toBe(true);
    expect(registry.enabled("peer-collaboration", { env: { ORRERY_INCUBATING: "peer-collaboration" } })).toBe(false);
  });
});

describe("peer ids and addresses", () => {
  it("derives one stable address per scope and delegation", () => {
    expect(PeerParticipantIdSchema.safeParse(alice).success).toBe(true);
    expect(peerParticipantId(scopeId, "step_ALICE")).toBe(alice);
    expect(peerParticipantId(peerRunScopeId("run_OTHER"), "step_ALICE")).not.toBe(alice);
    expect(bridgedPeerParticipantId(scopeId, "ws", alice)).not.toBe(alice);
    expect(PeerMessageIdSchema.safeParse(newId("msg")).success).toBe(true);
    expect(PeerMessageIdSchema.safeParse(newId("run")).success).toBe(false);
    expect(PeerParticipantIdSchema.safeParse("ppt_short").success).toBe(false);
  });

  it("hashes content with recipients as a set, and derives a key per participant, generation and call", () => {
    const base = { kind: "note", priority: "normal", intent: "inbox", body: "hi", artifactRefs: [] } as const;
    expect(peerContentHash({ ...base, recipients: [alice, bob] })).toBe(
      peerContentHash({ ...base, recipients: [bob, alice] }),
    );
    expect(peerContentHash({ ...base, recipients: [bob] })).not.toBe(
      peerContentHash({ ...base, recipients: [bob], body: "hi!" }),
    );
    expect(derivedPeerIdempotencyKey(alice, 1, "call-1")).toBe(derivedPeerIdempotencyKey(alice, 1, "call-1"));
    expect(derivedPeerIdempotencyKey(alice, 2, "call-1")).not.toBe(derivedPeerIdempotencyKey(alice, 1, "call-1"));
    // The same per-connection call id in another turn is another key, not a replay.
    expect(derivedPeerIdempotencyKey(alice, 1, "1", "turn-a")).not.toBe(
      derivedPeerIdempotencyKey(alice, 1, "1", "turn-b"),
    );
    expect(derivedPeerIdempotencyKey(alice, 1, "1", "turn-a")).toBe(derivedPeerIdempotencyKey(alice, 1, "1", "turn-a"));
  });
});

describe("the participant", () => {
  it("parses a step participant and refuses one with no group or a generation below 1", () => {
    expect(PeerParticipantSchema.parse(participant())).toMatchObject({ generation: 1 });
    expect(PeerParticipantSchema.safeParse(participant({ groups: [] })).success).toBe(false);
    expect(PeerParticipantSchema.safeParse(participant({ generation: 0 })).success).toBe(false);
    expect(PeerParticipantSchema.safeParse(participant({ groups: ["Build Team"] })).success).toBe(false);
  });
});

describe("the envelope", () => {
  it("accepts a valid message", () => {
    expect(PeerEnvelopeSchema.safeParse(envelope()).success).toBe(true);
    expect(PeerEnvelopeSchema.safeParse(envelope({ intent: "steer" })).success).toBe(true);
  });

  it.each([
    ["a recipient listed twice", { recipients: [bob, bob] }],
    ["a message to its own sender", { recipients: [alice] }],
    ["no recipient", { recipients: [] }],
    ["an expiry before creation", { expiresAt: "2026-12-09T00:00:00.000Z" }],
    ["a time to live past the ceiling", { expiresAt: "2026-12-12T00:00:00.000Z" }],
    ["a body past the ceiling", { body: "é".repeat(PEER_LIMIT_CEILINGS.maxBodyBytes / 2 + 1) }],
    ["an unknown intent", { intent: "interrupt" as never }],
    ["a content hash that is not sha256 hex", { contentHash: "abc" }],
  ])("refuses %s", (_what, overrides) => {
    expect(PeerEnvelopeSchema.safeParse(envelope(overrides as Partial<PeerEnvelope>)).success).toBe(false);
  });

  it("counts a body in UTF-8 bytes", () => {
    expect(peerBodyBytes("é")).toBe(2);
  });
});

describe("limits", () => {
  it("defaults to the conservative values and lets a node only lower the workspace's", () => {
    expect(resolvePeerLimits()).toEqual(PEER_LIMIT_DEFAULTS);
    const limits = resolvePeerLimits({ mailboxDepth: 10 }, { mailboxDepth: 100, sendsPerMinute: 5 });
    expect(limits.mailboxDepth).toBe(10);
    expect(limits.sendsPerMinute).toBe(5);
  });

  it("refuses a value past its ceiling, a 0 where 0 means nothing, and an unknown key", () => {
    expect(PeerLimitsSchema.safeParse({ ttlMs: PEER_LIMIT_CEILINGS.ttlMs + 1 }).success).toBe(false);
    expect(PeerLimitsSchema.safeParse({ mailboxDepth: 0 }).success).toBe(false);
    expect(PeerLimitsSchema.safeParse({ inboxTurns: 0 }).success).toBe(true);
    expect(PeerLimitsSchema.safeParse({ maxBody: 1 }).success).toBe(false);
    expect(PeerLimitsSchema.safeParse({ inboxWaitDefaultMs: 200_000, inboxWaitMaxMs: 100_000 }).success).toBe(false);
  });

  it("shortens the default wait with a node's shorter longest wait", () => {
    expect(resolvePeerLimits(undefined, { inboxWaitMaxMs: 10_000 }).inboxWaitDefaultMs).toBe(10_000);
    expect(resolvePeerLimits({ inboxWaitMaxMs: 20_000 }).inboxWaitDefaultMs).toBe(20_000);
  });
});

describe("delivery states", () => {
  it("are terminal only where nothing can follow", () => {
    expect(isTerminalPeerDelivery("received")).toBe(false);
    expect(isTerminalPeerDelivery("acknowledged")).toBe(true);
    expect(PEER_TERMINAL_DELIVERY_STATES).not.toContain("pending");
  });
});

describe("journal events and reserved kinds", () => {
  const at = "2026-12-10T00:00:00.000Z";
  const opened: PeerEvent = {
    seq: 0,
    at,
    type: "scope.opened",
    version: 1,
    scope: { kind: "run", scopeId, rootRunId: "run_ROOT" },
  };
  const registered: PeerEvent = { seq: 1, at, type: "participant.registered", participant: participant() };

  it("parses every event shape the contract names", () => {
    expect(PeerEventSchema.parse(opened)).toEqual(opened);
    expect(PeerEventSchema.parse(registered)).toEqual(registered);
    const admitted = {
      seq: 2,
      at,
      type: "message.admitted",
      envelope: envelope(),
      deliveries: [{ recipient: bob, seq: 0 }],
    };
    expect(PeerEventSchema.safeParse(admitted).success).toBe(true);
    expect(PeerEventSchema.safeParse({ seq: 3, at, type: "message.vanished" }).success).toBe(false);
  });

  it("checks every journal time instead of trusting it", () => {
    expect(PeerEventSchema.safeParse({ ...opened, at: "Dec 10 2026" }).success).toBe(false);
    expect(PeerEventSchema.safeParse({ ...opened, at: "2026-12-10T00:00:00" }).success).toBe(false);
    expect(
      PeerEventSchema.safeParse({ ...registered, participant: participant({ registeredAt: "now" }) }).success,
    ).toBe(false);
    expect(PeerEnvelopeSchema.safeParse(envelope({ createdAt: "Dec 10 2026" })).success).toBe(false);
  });

  it("binds an operator's cancel to the operator, and a sender's to no principal", () => {
    const messageId = newId("msg");
    const cancel = { seq: 2, at, type: "message.cancelled", messageId } as const;
    expect(PeerEventSchema.safeParse({ ...cancel, by: "operator", principalId: "ops" }).success).toBe(true);
    expect(PeerEventSchema.safeParse({ ...cancel, by: "operator" }).success).toBe(false);
    expect(PeerEventSchema.safeParse({ ...cancel, by: "sender" }).success).toBe(true);
    expect(PeerEventSchema.safeParse({ ...cancel, by: "sender", principalId: "ops" }).success).toBe(false);
  });

  it("accepts the implemented kinds", () => {
    expect(() => assertPeerEventSupported(opened)).not.toThrow();
    expect(() => assertPeerEventSupported(registered)).not.toThrow();
  });

  it("accepts a principal participant bound to a coordinator thread, receiving by pull (#1890)", () => {
    const principal: PeerEvent = {
      ...registered,
      participant: participant({
        binding: { kind: "principal", principalId: "casey", threadId: "thr_01" },
        deliveryMode: "pull",
      }),
    };
    expect(PeerEventSchema.safeParse(principal).success).toBe(true);
    expect(() => assertPeerEventSupported(principal)).not.toThrow();
  });

  it.each<[string, PeerEvent]>([
    ["a workspace scope", { ...opened, scope: { kind: "workspace", scopeId, workspaceId: "ws" } }],
    [
      "a principal-bound participant",
      { ...registered, participant: participant({ binding: { kind: "principal", principalId: "coordinator" } }) },
    ],
  ])("parses but refuses %s as PEER_UNSUPPORTED", (_what, event) => {
    expect(PeerEventSchema.safeParse(event).success).toBe(true);
    try {
      assertPeerEventSupported(event);
      expect.unreachable("a reserved kind was accepted");
    } catch (error) {
      expect(error).toBeInstanceOf(OrreryError);
      expect((error as OrreryError).code).toBe("PEER_UNSUPPORTED");
    }
  });

  it("folds with the applier it is given, from the empty state", () => {
    const seen: number[] = [];
    const state = foldPeerEvents(
      (current, event) => {
        seen.push(event.seq);
        return { ...current, nextSeq: event.seq + 1 };
      },
      [opened, registered],
    );
    expect(seen).toEqual([0, 1]);
    expect(state.nextSeq).toBe(2);
    expect(EMPTY_PEER_SCOPE_STATE.nextSeq).toBe(0);
  });
});

describe("error codes", () => {
  it("are OrreryError codes, each named once", () => {
    expect(new Set(PEER_ERROR_CODES).size).toBe(PEER_ERROR_CODES.length);
    expect(new OrreryError("PEER_LIMIT", "x", { limit: "mailboxDepth" }).code).toBe("PEER_LIMIT");
    expect(isPeerErrorCode("PEER_STALE")).toBe(true);
    expect(isPeerErrorCode("RUN_STATE")).toBe(false);
  });
});

describe("the participant capability token", () => {
  it("is scoped to the peer tools and carries a digest, never a secret", () => {
    const claims = {
      tokenId: newId("ptk"),
      scope: "peer-tools",
      scopeId,
      participantId: alice,
      generation: 2,
      stepRunId: "step_2",
      issuedAt: "2026-12-10T00:00:00.000Z",
      expiresAt: "2026-12-10T00:10:00.000Z",
      secretDigest: "a".repeat(64),
    };
    expect(PeerTokenClaimsSchema.safeParse(claims).success).toBe(true);
    expect(PeerTokenClaimsSchema.safeParse({ ...claims, scope: "runs.read" }).success).toBe(false);
    expect(PeerTokenClaimsSchema.safeParse({ ...claims, secretDigest: "plain-secret" }).success).toBe(false);
  });

  it("refuses a record whose times are malformed, reversed or further apart than the token lifetime", () => {
    const claims = {
      tokenId: newId("ptk"),
      scope: "peer-tools",
      scopeId,
      participantId: alice,
      generation: 1,
      stepRunId: "step_1",
      issuedAt: "2026-12-10T00:00:00.000Z",
      expiresAt: "2026-12-10T00:10:00.000Z",
      secretDigest: "a".repeat(64),
    };
    const refused = (changes: Record<string, string>) => PeerTokenClaimsSchema.safeParse({ ...claims, ...changes });
    // Exactly the lifetime is allowed; one millisecond more is not.
    expect(PeerTokenClaimsSchema.safeParse(claims).success).toBe(true);
    expect(refused({ expiresAt: "2026-12-10T00:10:00.001Z" }).success).toBe(false);
    // Malformed: not ISO 8601, or no offset.
    expect(refused({ issuedAt: "Dec 10 2026" }).success).toBe(false);
    expect(refused({ expiresAt: "soon" }).success).toBe(false);
    expect(refused({ issuedAt: "2026-12-10T00:00:00" }).success).toBe(false);
    // Reversed, and zero length.
    expect(refused({ issuedAt: "2026-12-10T00:10:00.000Z", expiresAt: "2026-12-10T00:00:00.000Z" }).success).toBe(
      false,
    );
    expect(refused({ expiresAt: claims.issuedAt }).success).toBe(false);
    // An offset is compared as the instant it names.
    expect(refused({ issuedAt: "2026-12-10T01:00:00+01:00" }).success).toBe(true);
    expect(PEER_TOKEN_TTL_MS).toBe(10 * 60_000);
  });
});

describe("peer tool arguments", () => {
  it("names five tools, each with an object JSON Schema", () => {
    expect(PEER_TOOL_NAMES).toEqual(["peers_list", "peer_send", "inbox_read", "inbox_wait", "inbox_ack"]);
    for (const name of PEER_TOOL_NAMES) expect(peerToolInputSchema(name)).toMatchObject({ type: "object" });
    expect(peerToolInputSchema("peer_send")).toMatchObject({ required: expect.arrayContaining(["to", "body"]) });
  });

  it("bounds what an agent may pass and takes no sender", () => {
    expect(PeerSendArgsSchema.safeParse({ to: [bob], body: "hi" }).success).toBe(true);
    expect(PeerSendArgsSchema.safeParse({ to: [bob], body: "hi", from: alice }).success).toBe(false);
    expect(PeerSendArgsSchema.safeParse({ to: [], body: "hi" }).success).toBe(false);
    expect(PeerSendArgsSchema.safeParse({ to: ["anyone"], body: "hi" }).success).toBe(false);
    expect(InboxWaitArgsSchema.safeParse({ timeout_ms: PEER_LIMIT_CEILINGS.inboxWaitMaxMs + 1 }).success).toBe(false);
    const tooLong = "x".repeat(PEER_LIMIT_CEILINGS.maxBodyBytes + 1);
    expect(PeerSendArgsSchema.safeParse({ to: [bob], body: tooLong }).success).toBe(false);
    expect(peerToolInputSchema("peer_send")).toMatchObject({
      properties: { body: { maxLength: PEER_LIMIT_CEILINGS.maxBodyBytes } },
    });
  });
});

describe("the node-free subpath", () => {
  it("carries the schemas the protocol builds on, and not the node:crypto derivations", () => {
    expect(schemas.PeerEnvelopeSchema).toBe(PeerEnvelopeSchema);
    expect("peerParticipantId" in schemas).toBe(false);
  });
});
