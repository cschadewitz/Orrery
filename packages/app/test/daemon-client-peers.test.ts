/**
 * Peer collaboration's reads on `DaemonClient` (#377, experimental): each sends its params as given
 * and parses the answer against the protocol's schema. Tested at the client's `call` seam; the
 * daemon's own methods are tested in `@orrery/daemon` (peers-reads-377.test.ts).
 */
import { describe, expect, it, vi } from "vitest";
import {
  PEERS_MESSAGES_CANCEL_METHOD,
  PEERS_MESSAGES_GET_METHOD,
  PEERS_MESSAGES_LIST_METHOD,
  PEERS_PARTICIPANTS_LIST_METHOD,
} from "@orrery/protocol";
import { DaemonClient } from "../src/client/daemon-client.js";

const at = "2026-12-03T09:00:00.000Z";
const MSG = "msg_01JBVQ0B0A0000000000000001";
const summary = {
  messageId: MSG,
  sender: { participantId: "ppt_01JBVQ0B0A0000000000000002", generation: 1 },
  kind: "question",
  priority: "normal",
  intent: "inbox",
  createdAt: at,
  expiresAt: at,
  bodyBytes: 5,
  artifactRefCount: 0,
  group: "review",
  deliveries: [{ recipient: "ppt_01JBVQ0B0A0000000000000003", seq: 1, state: "pending", attempts: 0, updatedAt: at }],
};

describe("the peer reads", () => {
  it("send each method with its params as given, parsed against the protocol's schema", async () => {
    const client = new DaemonClient("ws://127.0.0.1:1");
    const answers: Record<string, unknown> = {
      [PEERS_PARTICIPANTS_LIST_METHOD]: { participants: [], observedAt: at },
      [PEERS_MESSAGES_LIST_METHOD]: { messages: [summary] },
      [PEERS_MESSAGES_GET_METHOD]: { message: { ...summary, body: "hello", artifactRefs: [] } },
      [PEERS_MESSAGES_CANCEL_METHOD]: { message: summary },
    };
    const seen: { method: string; params: unknown }[] = [];
    const call = vi
      .spyOn(client, "call")
      .mockImplementation((method: string, params: unknown, schema?: { parse: (v: unknown) => unknown }) => {
        seen.push({ method, params });
        return Promise.resolve().then(() => (schema ? schema.parse(answers[method]) : answers[method]));
      });
    expect((await client.peersParticipants({ runId: "run_1" })).observedAt).toBe(at);
    expect((await client.peersMessages({ runId: "run_1", state: "pending" })).messages).toHaveLength(1);
    expect((await client.peersMessage({ runId: "run_1", messageId: MSG })).message.body).toBe("hello");
    expect((await client.peersCancel({ runId: "run_1", messageId: MSG })).message.messageId).toBe(MSG);
    expect(seen).toEqual([
      { method: PEERS_PARTICIPANTS_LIST_METHOD, params: { runId: "run_1" } },
      { method: PEERS_MESSAGES_LIST_METHOD, params: { runId: "run_1", state: "pending" } },
      { method: PEERS_MESSAGES_GET_METHOD, params: { runId: "run_1", messageId: MSG } },
      { method: PEERS_MESSAGES_CANCEL_METHOD, params: { runId: "run_1", messageId: MSG } },
    ]);
    answers[PEERS_MESSAGES_LIST_METHOD] = { messages: "no" };
    await expect(client.peersMessages({ runId: "run_1" })).rejects.toThrow();
    call.mockRestore();
  });
});
