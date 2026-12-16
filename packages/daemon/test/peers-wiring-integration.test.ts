/**
 * The daemon's half of the peer collaboration integration (#1854, #1855): the `peers` toolset
 * routes a shim call to the handlers of the step session that holds the participant (and refuses
 * one whose step holds none as outside a turn), and every live delivery attempt is audited with
 * ids and counts, never its text. Synthetic ids only.
 */
import { describe, expect, it } from "vitest";
import {
  PEER_TOOL_REFUSALS,
  type PeerToolBinding,
  type PeerToolCallContext,
  type PeerToolHandlers,
} from "@orrery/agents";
import { peerRunScopeId } from "@orrery/core";
import {
  MemoryAuditSink,
  SessionTokenStore,
  peerLiveAuditSink,
  peerParticipantSubject,
  peersToolset,
} from "../src/index.js";

const binding: PeerToolBinding = {
  scopeId: peerRunScopeId("run_ROOT"),
  participantId: "ppt_0000000000000000000000000A",
  generation: 2,
  runId: "run_ROOT",
  stepRunId: "step_2",
  delegationId: "step_1",
};

describe("peersToolset with per-session handlers", () => {
  it("calls the handlers of the session that holds the binding, and refuses when none does", async () => {
    const tokens = new SessionTokenStore();
    const { claims } = tokens.issue({ toolset: "peers", subject: peerParticipantSubject(binding, ["receive"]) });
    const seen: PeerToolCallContext[] = [];
    const handlers = {
      inbox_read: async (_args: unknown, context: PeerToolCallContext) => (
        seen.push(context),
        { refused: false, value: { messages: [] } }
      ),
    } as unknown as PeerToolHandlers;
    let held: PeerToolHandlers | undefined = handlers;
    const asked: PeerToolBinding[] = [];
    const toolset = peersToolset({
      handlers: (b) => (asked.push(b), held),
      turnId: () => "turn-1",
    });
    const call = () =>
      toolset.call(
        claims,
        { tool: "inbox_read", callId: "c1", arguments: {} },
        new AbortController().signal,
        () => true,
      );
    expect(await call()).toEqual({ text: JSON.stringify({ messages: [] }), isError: false });
    expect(asked).toEqual([binding]);
    expect(seen[0]).toMatchObject({ binding, turnId: "turn-1" });
    held = undefined;
    expect(await call()).toEqual({ text: PEER_TOOL_REFUSALS.noTurn, isError: true });
    expect(seen).toHaveLength(1);
  });
});

describe("peerLiveAuditSink", () => {
  it("records an operator's attempt under its principal and a peer's without one, never the text", () => {
    const audit = new MemoryAuditSink();
    const sink = peerLiveAuditSink(audit);
    sink({
      stepRunId: "step_1",
      nodeId: "work",
      source: "operator",
      principalId: "op",
      turnId: "t1",
      outcome: "steered",
      messageIds: [],
      bytes: 12,
    });
    sink({
      stepRunId: "step_1",
      nodeId: "work",
      source: "peer",
      participantId: binding.participantId,
      outcome: "queued-for-checkpoint",
      reason: "no turn is running",
      messageIds: ["msg_1", "msg_2"],
      redeliveries: 1,
      bytes: 0,
    });
    sink({ stepRunId: "step_1", nodeId: "work", source: "operator", outcome: "refused", messageIds: [], bytes: 0 });
    expect(audit.records).toEqual([
      expect.objectContaining({
        event: "peer.mailbox",
        operation: "peers.steer.operator",
        actor: { principal: "op", kind: "credential" },
        target: { stepRunId: "step_1", nodeId: "work", turnId: "t1", outcome: "steered", messages: "0", bytes: "12" },
        outcome: "succeeded",
      }),
      expect.objectContaining({
        operation: "peers.steer.peer",
        target: expect.objectContaining({ participantId: binding.participantId, messages: "2", redeliveries: "1" }),
        outcome: "succeeded",
        reason: "no turn is running",
      }),
      expect.objectContaining({ operation: "peers.steer.operator", outcome: "denied" }),
    ]);
    expect(audit.records[1]!.actor).toBeUndefined();
  });
});
