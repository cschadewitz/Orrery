// Peer collaboration's wire shapes (#1853, ADR 0013): parse, bound and stay unregistered until the
// pull request that serves each method.
import { describe, expect, it } from "vitest";
import {
  NOTIFICATION_METHODS,
  PEERS_CHANGED,
  PEER_CONTROL_METHODS,
  PEER_READ_METHODS,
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
  it("is not done yet: peers.changed is not a notification method in pull request 0", () => {
    expect(NOTIFICATION_METHODS as readonly string[]).not.toContain(PEERS_CHANGED);
    expect([...PEER_READ_METHODS, ...PEER_CONTROL_METHODS].every((method) => method.startsWith("peers."))).toBe(true);
  });
});
