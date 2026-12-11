// The peer tools' handlers over PeerService (#376): the binding is the engine's, refusals are fixed
// texts chosen by code, a limit is named, and a batch `inbox_read` hands back is received only at
// the receipt of that very answer.
import { describe, expect, it } from "vitest";
import { derivedPeerIdempotencyKey, peerRunScopeId, type PeerCaller, type PeerScope } from "@orrery/core";
import {
  callPeerTool,
  PEER_MESSAGE_NOTICE,
  PEER_TOOL_REFUSALS,
  peerLimitRefusal,
  peerToolHandlers,
  type PeerToolCallContext,
} from "@orrery/agents";
import { FakePeerService } from "@orrery/testing";

const rootRunId = "run_ROOT";
const scope: PeerScope = { kind: "run", scopeId: peerRunScopeId(rootRunId), rootRunId };

async function setup(limits = {}) {
  const service = new FakePeerService({ limits });
  const join = async (name: string): Promise<PeerCaller> => {
    const p = await service.register({
      scope,
      binding: { kind: "step", runId: rootRunId, delegationId: `step_${name}`, nodeId: name },
      groups: ["g"],
      label: name,
      ownerPrincipalId: "owner",
      attempt: { stepRunId: `step_${name}` },
      can: ["discover", "send", "receive"],
      deliveryMode: "tools",
      steer: false,
      inboxTurns: 1,
    });
    return { scopeId: scope.scopeId, participantId: p.participantId, generation: p.generation };
  };
  const a = await join("a");
  const b = await join("b");
  const ctx = (caller: PeerCaller | undefined, extra: Partial<PeerToolCallContext> = {}): PeerToolCallContext => ({
    binding: caller ? { ...caller, runId: rootRunId, stepRunId: "s", delegationId: "s" } : undefined,
    toolCallId: "call-1",
    turnId: "turn-1",
    signal: new AbortController().signal,
    ...extra,
  });
  return { service, a, b, ctx, handlers: peerToolHandlers(service) };
}

describe("peerToolHandlers", () => {
  it("refuses outside a live turn and for a session with no participant", async () => {
    const { a, ctx, handlers } = await setup();
    expect(await handlers.peers_list({}, ctx(a, { turnId: undefined }))).toMatchObject({
      refused: true,
      text: PEER_TOOL_REFUSALS.noTurn,
    });
    expect(await handlers.peers_list({}, ctx(undefined))).toMatchObject({
      refused: true,
      text: PEER_TOOL_REFUSALS.notParticipant,
    });
  });

  it("refuses arguments that do not parse, including a sender, with the fixed text", async () => {
    const { a, b, ctx, handlers } = await setup();
    const forged = await callPeerTool(
      handlers,
      "peer_send",
      { to: [b.participantId], body: "x", from: b.participantId },
      ctx(a),
    );
    expect(forged).toMatchObject({ refused: true, code: "PEER_BAD_INPUT", text: PEER_TOOL_REFUSALS.badInput });
  });

  it("derives the key from the tool call, so a repeated transport call sends once", async () => {
    const { service, a, b, ctx, handlers } = await setup();
    const args = { to: [b.participantId], body: "hi" };
    const first = await handlers.peer_send(args, ctx(a));
    const again = await handlers.peer_send(args, ctx(a));
    expect(first.refused || again.refused).toBe(false);
    if (!first.refused && !again.refused) {
      expect(again.value.message_id).toBe(first.value.message_id);
      expect(again.value.replayed).toBe(true);
    }
    expect((await service.claim(b, { via: "tools" })).messages).toHaveLength(1);
  });

  it("refuses a session with no participant as PEER_NOT_PARTICIPANT (integration)", async () => {
    const { ctx, handlers } = await setup();
    expect(await handlers.inbox_read({}, ctx(undefined))).toMatchObject({
      refused: true,
      code: "PEER_NOT_PARTICIPANT",
      text: PEER_TOOL_REFUSALS.notParticipant,
    });
  });

  it("derives a send's key from the turn too: one call id repeated in another turn is a new send", async () => {
    const { a, b, ctx, handlers } = await setup();
    const first = await handlers.peer_send({ to: [b.participantId], body: "1" }, ctx(a, { toolCallId: "7" }));
    const again = await handlers.peer_send({ to: [b.participantId], body: "1" }, ctx(a, { toolCallId: "7" }));
    const next = await handlers.peer_send(
      { to: [b.participantId], body: "2" },
      ctx(a, { toolCallId: "7", turnId: "turn-2" }),
    );
    if (first.refused || again.refused || next.refused) throw new Error("refused");
    expect(again.value).toMatchObject({ message_id: first.value.message_id, replayed: true });
    expect(next.value.replayed).toBe(false);
    expect(next.value.message_id).not.toBe(first.value.message_id);
  });

  it("names the limit it hit", async () => {
    const { a, b, ctx, handlers } = await setup({ sendsPerMinute: 1 });
    await handlers.peer_send({ to: [b.participantId], body: "1" }, ctx(a, { toolCallId: "c1" }));
    const second = await handlers.peer_send({ to: [b.participantId], body: "2" }, ctx(a, { toolCallId: "c2" }));
    expect(second).toMatchObject({ refused: true, code: "PEER_LIMIT", text: peerLimitRefusal("sendsPerMinute") });
  });

  it("hands messages back framed; a call that ended first hands nothing", async () => {
    const { service, a, b, ctx, handlers } = await setup();
    await service.send(b, {
      to: [a.participantId],
      body: "q",
      idempotencyKey: derivedPeerIdempotencyKey(b.participantId, 1, "x"),
    });
    const ended = new AbortController();
    ended.abort();
    expect(await handlers.inbox_read({}, ctx(a, { signal: ended.signal }))).toMatchObject({ refused: true });
    const read = await handlers.inbox_read({}, ctx(a));
    expect(read).toMatchObject({ refused: false, value: { notice: PEER_MESSAGE_NOTICE, remaining: 0 } });
    if (!read.refused)
      expect(read.value.messages.map((m) => [m.from.id, m.body, m.redelivery])).toEqual([
        [b.participantId, "q", undefined],
      ]);
  });

  it("counts a batch received only at its own answer's receipt, never when the answer is handed out", async () => {
    const { service, a, b, ctx, handlers } = await setup();
    const sent = await service.send(b, {
      to: [a.participantId],
      body: "q",
      idempotencyKey: derivedPeerIdempotencyKey(b.participantId, 1, "x"),
    });
    const state = async () =>
      (await service.message(scope.scopeId, sent.messageId))?.deliveries[a.participantId]?.state;
    const read = await handlers.inbox_read({}, ctx(a));
    if (read.refused) throw new Error("refused");
    expect(read.value.receipt).toMatch(/^[A-Za-z0-9_-]{24}$/);
    // Handed out, but the answer may yet be lost on its way: still claimed.
    expect(await state()).toBe("claimed");
    await expect(
      handlers.inbox_ack({ message_ids: [sent.messageId], receipt: read.value.receipt }, ctx(a)),
    ).resolves.toMatchObject({ refused: false, value: { acknowledged: [sent.messageId] } });
    expect(await state()).toBe("acknowledged");
  });

  it("an id alone, a stale receipt or another generation's receipt confirms nothing", async () => {
    const { service, a, b, ctx, handlers } = await setup();
    const sent = await service.send(b, {
      to: [a.participantId],
      body: "q",
      idempotencyKey: derivedPeerIdempotencyKey(b.participantId, 1, "x"),
    });
    const state = async () =>
      (await service.message(scope.scopeId, sent.messageId))?.deliveries[a.participantId]?.state;
    // The first answer is lost; the agent knows the id from it (say, an earlier attempt), not its receipt.
    const first = await handlers.inbox_read({}, ctx(a));
    if (first.refused) throw new Error("refused");
    expect(await handlers.inbox_ack({ message_ids: [sent.messageId] }, ctx(a))).toMatchObject({
      value: { acknowledged: [], not_acknowledged: [sent.messageId] },
    });
    expect(await state()).toBe("claimed");
    // The same receipt from a session enrolled with another generation: not this caller's.
    const other = { ...a, generation: a.generation + 1 };
    await handlers
      .inbox_ack({ message_ids: [sent.messageId], receipt: first.value.receipt }, ctx(other))
      .catch(() => undefined);
    expect(await state()).toBe("claimed");
    // The turn ends: the unreceipted batch goes back as possibly delivered, and its receipt dies.
    await handlers.settleReceipts(a);
    expect(
      await handlers.inbox_ack({ message_ids: [sent.messageId], receipt: first.value.receipt }, ctx(a)),
    ).toMatchObject({ value: { not_acknowledged: [sent.messageId] } });
    expect(await state()).toBe("pending");
    // The next answer carries a new receipt, used once.
    const again = await handlers.inbox_read({}, ctx(a));
    if (again.refused) throw new Error("refused");
    expect(again.value.receipt).not.toBe(first.value.receipt);
    expect(again.value.messages.map((m) => m.redelivery)).toEqual([true]);
    await handlers.inbox_ack({ message_ids: [sent.messageId], receipt: again.value.receipt }, ctx(a));
    expect(await state()).toBe("acknowledged");
  });

  it("releases what the agent never acknowledged at the turn's end, as a possible repeat", async () => {
    const { service, a, b, ctx, handlers } = await setup();
    await service.send(b, {
      to: [a.participantId],
      body: "lost on the way",
      idempotencyKey: derivedPeerIdempotencyKey(b.participantId, 1, "x"),
    });
    // The answer is handed to the relay, and lost: the agent never sees it.
    await handlers.inbox_read({}, ctx(a));
    await handlers.settleReceipts(a);
    const again = await handlers.inbox_read({}, ctx(a));
    if (again.refused) throw new Error("refused");
    expect(again.value.messages.map((m) => [m.body, m.redelivery])).toEqual([["lost on the way", true]]);
  });

  it("says a steer request is not available unless the route can try it", async () => {
    const { a, b, ctx, service } = await setup();
    const plain = peerToolHandlers(service);
    const steering = peerToolHandlers(service, { steerAvailable: () => true });
    const one = await plain.peer_send(
      { to: [b.participantId], body: "now", steer: true },
      ctx(a, { toolCallId: "s1" }),
    );
    const two = await steering.peer_send(
      { to: [b.participantId], body: "now", steer: true },
      ctx(a, { toolCallId: "s2" }),
    );
    expect(one).toMatchObject({ value: { steer: "not-available" } });
    expect(two).toMatchObject({ value: { steer: "requested" } });
  });
});
