// The in-memory PeerService other workstreams build against (#1853, ADR 0013): the contract's
// observable rules, so a test written against the fake holds against the real service.
import { describe, expect, it } from "vitest";
import {
  OrreryError,
  derivedPeerIdempotencyKey,
  peerRunScopeId,
  type PeerCaller,
  type PeerRegistration,
  type PeerScope,
} from "@orrery/core";
import { FakePeerService } from "../src/index.js";

const rootRunId = "run_ROOT";
const scope: PeerScope = { kind: "run", scopeId: peerRunScopeId(rootRunId), rootRunId };

function setup(options: ConstructorParameters<typeof FakePeerService>[0] = {}) {
  let now = Date.parse("2026-12-10T00:00:00.000Z");
  const service = new FakePeerService({ clock: () => now, ...options });
  const join = async (name: string, overrides: Partial<PeerRegistration> = {}): Promise<PeerCaller> => {
    const participant = await service.register({
      scope,
      binding: { kind: "step", runId: rootRunId, delegationId: `step_${name}`, nodeId: name },
      groups: ["build-team"],
      label: name,
      ownerPrincipalId: "owner",
      attempt: { stepRunId: `step_${name}` },
      can: ["discover", "send", "receive"],
      deliveryMode: "tools",
      steer: false,
      inboxTurns: 1,
      ...overrides,
    });
    return { scopeId: scope.scopeId, participantId: participant.participantId, generation: participant.generation };
  };
  let call = 0;
  const send = (from: PeerCaller, to: PeerCaller[], body: string, extra: object = {}) =>
    service.send(from, {
      to: to.map((peer) => peer.participantId),
      body,
      idempotencyKey: derivedPeerIdempotencyKey(from.participantId, from.generation, `call-${++call}`),
      ...extra,
    });
  return { service, join, send, advance: (ms: number) => (now += ms) };
}

async function code(promise: Promise<unknown>): Promise<string> {
  try {
    await promise;
  } catch (error) {
    if (error instanceof OrreryError) return error.code;
    throw error;
  }
  return "resolved";
}

describe("FakePeerService", () => {
  it("gives the same address to a re-registration and never reopens a closed participant", async () => {
    const { service, join } = setup();
    const a = await join("api");
    expect((await join("api")).participantId).toBe(a.participantId);
    await service.close({ scopeId: scope.scopeId, participantId: a.participantId, reason: "step-completed" });
    expect(await code(join("api"))).toBe("PEER_CLOSED");
  });

  it("refuses reserved kinds", async () => {
    const { join } = setup();
    expect(await code(join("coord", { binding: { kind: "principal", principalId: "p" } }))).toBe("PEER_UNSUPPORTED");
    // Pull is no longer reserved (#1890): it is a principal participant's, never a step's.
    expect(await code(join("puller", { deliveryMode: "pull" }))).toBe("PEER_INVALID");
  });

  it("discovers only members of shared groups, and hides the rest as missing", async () => {
    const { service, join, send } = setup();
    const a = await join("api");
    const b = await join("web");
    const outsider = await join("ops", { groups: ["ops-team"] });
    const page = await service.discover(a);
    expect(page.items.map((entry) => entry.participantId)).toEqual([b.participantId]);
    expect(await code(send(a, [outsider], "hi"))).toBe("PEER_NOT_FOUND");
  });

  it("delivers once per key, refuses the key reused for other content, and keeps per-recipient order", async () => {
    const { service, join } = setup();
    const a = await join("api");
    const b = await join("web");
    const first = await service.send(a, { to: [b.participantId], body: "one", idempotencyKey: "k1" });
    const again = await service.send(a, { to: [b.participantId], body: "one", idempotencyKey: "k1" });
    expect(again).toMatchObject({ messageId: first.messageId, replayed: true });
    expect(await code(service.send(a, { to: [b.participantId], body: "two", idempotencyKey: "k1" }))).toBe(
      "PEER_IDEMPOTENCY_CONFLICT",
    );
    await service.send(a, { to: [b.participantId], body: "two", idempotencyKey: "k2" });
    await service.send(a, { to: [b.participantId], body: "urgent", idempotencyKey: "k3", priority: "high" });
    const batch = await service.claim(b, { via: "tools" });
    expect(batch.messages.map((message) => message.body)).toEqual(["urgent", "one", "two"]);
    expect(batch.messages[0]!.sender.participantId).toBe(a.participantId);
  });

  it("moves a delivery through claimed, received and acknowledged, and fences an old generation", async () => {
    const { service, join, send } = setup();
    const a = await join("api");
    const b = await join("web");
    const { messageId } = await send(a, [b], "hello");
    const batch = await service.claim(b, { via: "tools" });
    const replaced = await service.advanceGeneration({
      scopeId: scope.scopeId,
      participantId: b.participantId,
      attempt: { stepRunId: "step_web_2" },
      deliveryMode: "tools",
    });
    expect(await code(service.confirm(b, batch.claimId!))).toBe("PEER_STALE");
    const current = { ...b, generation: replaced.generation };
    const again = await service.claim(current, { via: "tools" });
    expect(again.messages[0]).toMatchObject({ messageId, redelivery: true });
    await service.confirm(current, again.claimId!);
    expect(await service.acknowledge(current, [messageId, "msg_" + "Z".repeat(26)])).toEqual({
      acknowledged: [messageId],
      notAcknowledged: ["msg_" + "Z".repeat(26)],
    });
    const record = await service.message(scope.scopeId, messageId);
    expect(record?.deliveries[b.participantId]?.state).toBe("acknowledged");
  });

  it("lapses an unconfirmed claim at its deadline and expires a message at its time to live", async () => {
    const { service, join, send, advance } = setup({ limits: { claimTtlMs: 1_000, ttlMs: 10_000 } });
    const a = await join("api");
    const b = await join("web");
    const { messageId } = await send(a, [b], "hello");
    const batch = await service.claim(b, { via: "checkpoint" });
    advance(1_000);
    expect(await code(service.confirm(b, batch.claimId!))).toBe("PEER_STALE");
    advance(10_000);
    expect((await service.message(scope.scopeId, messageId))?.deliveries[b.participantId]?.state).toBe("expired");
  });

  it("names the limit it refuses with", async () => {
    const { service, join, send } = setup({ limits: { mailboxDepth: 1, maxBodyBytes: 4 } });
    const a = await join("api");
    const b = await join("web");
    await send(a, [b], "ok");
    const refusal = await send(a, [b], "ok").catch((error: OrreryError) => error);
    expect(refusal).toMatchObject({ code: "PEER_LIMIT", details: { limit: "mailboxDepth" } });
    const tooLong = await service
      .send(a, { to: [b.participantId], body: "too long", idempotencyKey: "long" })
      .catch((error: OrreryError) => error);
    expect(tooLong).toMatchObject({ code: "PEER_LIMIT", details: { limit: "maxBodyBytes" } });
  });

  it("lets cancel win before receipt and refuses it after", async () => {
    const { service, join, send } = setup();
    const a = await join("api");
    const b = await join("web");
    const first = await send(a, [b], "one");
    await service.cancel(scope.scopeId, first.messageId, { kind: "operator", principalId: "owner" });
    expect((await service.claim(b, { via: "tools" })).messages).toHaveLength(0);
    const second = await send(a, [b], "two");
    const batch = await service.claim(b, { via: "tools" });
    await service.confirm(b, batch.claimId!);
    expect(await code(service.cancel(scope.scopeId, second.messageId, { kind: "sender", caller: a }))).toBe(
      "PEER_STATE",
    );
  });

  it("makes pending deliveries undeliverable when the recipient closes", async () => {
    const { service, join, send } = setup();
    const a = await join("api");
    const b = await join("web");
    const { messageId } = await send(a, [b], "late");
    await service.close({ scopeId: scope.scopeId, participantId: b.participantId, reason: "step-completed" });
    const delivery = (await service.message(scope.scopeId, messageId))?.deliveries[b.participantId];
    expect(delivery).toMatchObject({ state: "undeliverable", undeliverableReason: "recipient-closed" });
    expect(await code(send(a, [b], "again"))).toBe("PEER_CLOSED");
  });

  it("wakes a waiter on a new message, times out as an answer, and ends on abort", async () => {
    const { service, join, send } = setup();
    const a = await join("api");
    const b = await join("web");
    expect(await service.wait(b, { timeoutMs: 5 })).toEqual({ outcome: "timeout" });
    const controller = new AbortController();
    const cancelled = service.wait(b, { timeoutMs: 60_000, signal: controller.signal });
    controller.abort();
    expect(await cancelled).toEqual({ outcome: "cancelled" });
    const waiting = service.wait(b, { timeoutMs: 60_000 });
    await send(a, [b], "ping");
    expect(await waiting).toEqual({ outcome: "ready", pending: 1 });
  });

  it("keeps bodies out of the operator's message list and reports presence and queue depth", async () => {
    const { service, join, send } = setup();
    const a = await join("api");
    const b = await join("web");
    await send(a, [b], "the body");
    service.setPresence(b.participantId, "busy");
    const page = await service.messages(scope.scopeId, { participantId: b.participantId });
    expect(page.items[0]!.envelope.body).toBe("");
    const snapshots = await service.participants(scope.scopeId);
    expect(snapshots.find((s) => s.participant.participantId === b.participantId)).toMatchObject({
      presence: "busy",
      queueDepth: 1,
    });
  });

  it("drops artifact references the recipient may not read, and says how many", async () => {
    const { service, join } = setup({ artifactVisible: (ref) => ref.artifactId !== "art_hidden" });
    const a = await join("api");
    const b = await join("web");
    await service.send(a, {
      to: [b.participantId],
      body: "see these",
      idempotencyKey: "refs",
      artifactRefs: [{ artifactId: "art_seen" }, { artifactId: "art_hidden" }],
    });
    const [message] = (await service.claim(b, { via: "tools" })).messages;
    expect(message).toMatchObject({ artifactRefs: [{ artifactId: "art_seen" }], droppedRefs: 1 });
  });

  it("refuses a caller of a stale generation", async () => {
    const { service, join } = setup();
    const a = await join("api");
    await service.advanceGeneration({
      scopeId: scope.scopeId,
      participantId: a.participantId,
      attempt: { stepRunId: "step_api_2" },
      deliveryMode: "checkpoint",
    });
    expect(await code(service.discover(a))).toBe("PEER_STALE");
  });

  it("refuses a scope id its root run does not derive, and a re-registration that names other attributes", async () => {
    const { service, join } = setup();
    const forged: PeerScope = { kind: "run", scopeId: peerRunScopeId("run_OTHER"), rootRunId };
    expect(await code(join("api", { scope: forged }))).toBe("PEER_INVALID");
    const a = await join("api");
    expect(await code(join("api", { ownerPrincipalId: "someone-else" }))).toBe("PEER_INVALID");
    expect(await code(join("api", { groups: ["ops-team"] }))).toBe("PEER_INVALID");
    expect(await code(join("api", { can: ["receive"] }))).toBe("PEER_INVALID");
    // The same registration again, or with a new attempt, is the same participant.
    expect((await join("api", { attempt: { stepRunId: "step_api_retry" } })).participantId).toBe(a.participantId);
    expect(await service.participants(scope.scopeId)).toHaveLength(1);
  });

  it("ends a wait of a superseded generation with PEER_STALE and of a closed participant with PEER_CLOSED", async () => {
    const { service, join, send } = setup();
    const a = await join("api");
    const b = await join("web");
    const stale = service.wait(b, { timeoutMs: 60_000 });
    await service.advanceGeneration({
      scopeId: scope.scopeId,
      participantId: b.participantId,
      attempt: { stepRunId: "step_web_2" },
      deliveryMode: "tools",
    });
    await send(a, [{ ...b, generation: 2 }], "for the new session");
    expect(await code(stale)).toBe("PEER_STALE");

    const current = { ...b, generation: 2 };
    await service.confirm(current, (await service.claim(current, { via: "tools" })).claimId!);
    const closing = service.wait(current, { timeoutMs: 60_000 });
    await service.close({ scopeId: scope.scopeId, participantId: b.participantId, reason: "step-completed" });
    expect(await code(closing)).toBe("PEER_CLOSED");
  });

  it("reports a participant's last receipt, not a later acknowledgment, and refuses a cursor it never gave", async () => {
    const { service, join, send, advance } = setup();
    const a = await join("api");
    const b = await join("web");
    const { messageId } = await send(a, [b], "hello");
    await service.confirm(b, (await service.claim(b, { via: "tools" })).claimId!);
    const receivedAt = new Date(Date.parse("2026-12-10T00:00:00.000Z")).toISOString();
    advance(5_000);
    await service.acknowledge(b, [messageId]);
    const snapshot = (await service.participants(scope.scopeId)).find(
      (entry) => entry.participant.participantId === b.participantId,
    );
    expect(snapshot?.lastReceivedAt).toBe(receivedAt);
    expect(await code(service.messages(scope.scopeId, { cursor: "5abc" }))).toBe("PEER_INVALID");
    expect(await code(service.discover(a, { cursor: "-1" }))).toBe("PEER_INVALID");
  });

  it("tells subscribers a scope changed, naming nothing else", async () => {
    const { service, join } = setup();
    const changes: unknown[] = [];
    const stop = service.onChange((change) => changes.push(change));
    await join("api");
    stop();
    await join("web");
    expect(changes).toEqual([{ scopeId: scope.scopeId, seq: 1 }]);
  });
});
