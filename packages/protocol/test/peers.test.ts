// Peer collaboration's wire shapes (#1853, ADR 0013): parse, bound and stay unregistered until the
// pull request that serves each method (the reads and `peers.changed` at 2.100, #377).
import { describe, expect, it } from "vitest";
import { PEER_ERROR_CODES } from "@orrery/core";
import {
  EVENT_TYPES_SINCE,
  eventTypeReadable,
  parseNotification,
  NOTIFICATION_METHODS,
  PEERS_CHANGED,
  PEER_CONTROL_METHODS,
  PEER_READ_METHODS,
  PEER_WIRE_ERROR_CODES,
  isPeerWireError,
  PeerMessageSummaryViewSchema,
  PeerMessageViewSchema,
  PeerParticipantViewSchema,
  PeersMessagesListParamsSchema,
  PeersToolCallParamsSchema,
} from "../src/index.js";

const ppt = "ppt_" + "A".repeat(26);
const msg = "msg_" + "B".repeat(26);

const summary = {
  messageId: msg,
  sender: { participantId: ppt, generation: 1 },
  kind: "question",
  priority: "normal",
  intent: "inbox",
  createdAt: "2026-12-10T00:00:00.000Z",
  expiresAt: "2026-12-10T01:00:00.000Z",
  bodyBytes: 12,
  artifactRefCount: 0,
  group: "build-team",
  deliveries: [
    {
      recipient: "ppt_" + "C".repeat(26),
      seq: 0,
      state: "pending",
      attempts: 0,
      updatedAt: "2026-12-10T00:00:00.000Z",
    },
  ],
};

describe("peer views", () => {
  it("parse a participant whose queue this daemon cannot know as null, not 0", () => {
    const view = PeerParticipantViewSchema.parse({
      participantId: ppt,
      label: "API",
      groups: ["build-team"],
      runId: "run_1",
      nodeId: "api",
      stepRunId: "step_1",
      generation: 1,
      deliveryMode: "checkpoint",
      presence: "unknown",
      state: "registered",
      steer: false,
      queueDepth: null,
      oldestPendingAt: null,
    });
    expect(view.queueDepth).toBeNull();
  });

  it("keep the body out of a summary and in the full view", () => {
    expect(PeerMessageSummaryViewSchema.parse({ ...summary, body: "secret" })).not.toHaveProperty("body");
    expect(PeerMessageViewSchema.parse({ ...summary, body: "hi", artifactRefs: [] }).body).toBe("hi");
  });

  it("bound list params and refuse unknown fields", () => {
    expect(PeersMessagesListParamsSchema.safeParse({ runId: "run_1", limit: 50 }).success).toBe(true);
    expect(PeersMessagesListParamsSchema.safeParse({ runId: "run_1", limit: 1000 }).success).toBe(false);
    expect(PeersMessagesListParamsSchema.safeParse({ runId: "run_1", body: true }).success).toBe(false);
  });

  it("take no participant in the shim's tool call: the token names it", () => {
    expect(PeersToolCallParamsSchema.safeParse({ tool: "peer_send", callId: "c1", arguments: {} }).success).toBe(true);
    expect(
      PeersToolCallParamsSchema.safeParse({ tool: "peer_send", callId: "c1", arguments: {}, participantId: ppt })
        .success,
    ).toBe(false);
    expect(PeersToolCallParamsSchema.safeParse({ tool: "runs.list", callId: "c1", arguments: {} }).success).toBe(false);
  });
});

describe("registration", () => {
  it("registers peers.changed at 2.100 and keeps every peer method under peers.", () => {
    expect(NOTIFICATION_METHODS as readonly string[]).toContain(PEERS_CHANGED);
    expect(EVENT_TYPES_SINCE["agent.peer.delivered"]).toEqual({ major: 2, minor: 100 });
    expect(eventTypeReadable("agent.peer.delivered", { major: 2, minor: 99 })).toBe(false);
    expect(
      parseNotification({ method: PEERS_CHANGED, params: { subscriptionId: "s", runId: "r", mailboxSeq: 3 } }),
    ).toEqual({
      method: PEERS_CHANGED,
      params: { subscriptionId: "s", runId: "r", mailboxSeq: 3 },
    });
    // The mailbox's sequence is never a run's `seq`, which a resuming client takes as its cursor.
    expect(parseNotification({ method: PEERS_CHANGED, params: { subscriptionId: "s", runId: "r", seq: 3 } })).toBe(
      undefined,
    );
    expect([...PEER_READ_METHODS, ...PEER_CONTROL_METHODS].every((method) => method.startsWith("peers."))).toBe(true);
  });
});

describe("presence-only peers.changed (2.166, #2254)", () => {
  it("carries an optional reason; a frame without one, or with a later one, still parses", () => {
    const base = { subscriptionId: "s", runId: "r", mailboxSeq: 3 };
    expect(parseNotification({ method: PEERS_CHANGED, params: { ...base, reason: "presence" } })).toEqual({
      method: PEERS_CHANGED,
      params: { ...base, reason: "presence" },
    });
    // A value a later minor adds is kept, so the client can read it as "re-read everything".
    expect(parseNotification({ method: PEERS_CHANGED, params: { ...base, reason: "later" } })?.params).toEqual({
      ...base,
      reason: "later",
    });
    expect(parseNotification({ method: PEERS_CHANGED, params: base })?.params).toEqual(base);
    expect(parseNotification({ method: PEERS_CHANGED, params: { ...base, reason: "x".repeat(65) } })).toBe(undefined);
  });
});

describe("peer refusals on the wire (2.101)", () => {
  it("are core's peer codes, and only those", () => {
    expect(PEER_WIRE_ERROR_CODES).toEqual(PEER_ERROR_CODES);
    expect(PEER_WIRE_ERROR_CODES).toContain("PEER_NOT_FOUND");
    expect(PEER_WIRE_ERROR_CODES).toContain("PEER_STATE");
    expect(isPeerWireError({ code: "PEER_STATE" })).toBe(true);
    expect(isPeerWireError({ code: "RUN_NOT_FOUND" })).toBe(false);
    expect(isPeerWireError({ code: "AUTH_FORBIDDEN" })).toBe(false);
  });
});
