// JournalPeerService (#373, #375): the PeerService over the scope's mailbox journal. The first
// block holds it to the same observable rules as FakePeerService (packages/testing), so tools and
// checkpoint delivery built against the fake hold against it; the rest covers what only the real
// service has: the journal as state across a restart, generations, the live grant and the fence.
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  OrreryError,
  derivedPeerIdempotencyKey,
  peerRunScopeId,
  principalPeerParticipantId,
  resolvePeerLimits,
  type Clock,
  type PeerCaller,
  type PeerPresence,
  type PeerRegistration,
  type PeerScope,
} from "@orrery/core";
import { InMemoryMailboxJournal, JsonlMailboxJournal, type MailboxJournal } from "@orrery/store";
import { JournalPeerService, type JournalPeerServiceOptions, type PeerAuditFact } from "../src/index.js";

const rootRunId = "run_ROOT";
const scope: PeerScope = { kind: "run", scopeId: peerRunScopeId(rootRunId), rootRunId };

class TestClock implements Clock {
  constructor(public t = Date.parse("2026-12-10T00:00:00.000Z")) {}
  now(): number {
    return this.t;
  }
  isoNow(): string {
    return new Date(this.t).toISOString();
  }
}

function setup(
  options: Partial<Omit<JournalPeerServiceOptions, "clock">> & { journal?: MailboxJournal; testClock?: TestClock } = {},
) {
  const { testClock, ...rest } = options;
  const clock = testClock ?? new TestClock();
  const journal = options.journal ?? new InMemoryMailboxJournal(clock);
  const presence = new Map<string, PeerPresence>();
  const audit: PeerAuditFact[] = [];
  const service = new JournalPeerService({
    presence: (participant) => presence.get(participant.participantId) ?? "unknown",
    audit: (fact) => audit.push(fact),
    ...rest,
    journal,
    clock: () => clock.now(),
  });
  const join = async (name: string, overrides: Partial<PeerRegistration> = {}): Promise<PeerCaller> => {
    const participant = await service.register(registration(name, overrides));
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
  return {
    service,
    journal,
    clock,
    presence,
    audit,
    join,
    send,
    advance: (ms: number) => (clock.t += ms),
  };
}

function registration(name: string, overrides: Partial<PeerRegistration> = {}): PeerRegistration {
  return {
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
  };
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

describe("JournalPeerService: the fake's contract", () => {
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
    expect(await code(send(a, [{ ...outsider, participantId: "peer_" + "Z".repeat(26) }], "hi"))).toBe(
      "PEER_NOT_FOUND",
    );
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
    // The key comes before the recipient: the delegation bridge asks by this whether one is held.
    const toItself = (key: string) =>
      code(service.send(a, { to: [a.participantId], body: "one", idempotencyKey: key }));
    expect([await toItself("k1"), await toItself("k2")]).toEqual(["PEER_IDEMPOTENCY_CONFLICT", "PEER_NOT_FOUND"]);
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

  it("answers a wait whose message arrives between its first look and its waiting", async () => {
    const { service, journal, join, send } = setup();
    const a = await join("api");
    const b = await join("web");
    // The wait reads the scope twice before it waits: to admit its caller, then to look for mail.
    const read = journal.state.bind(journal);
    let reads = 0;
    journal.state = async (scopeId) => {
      const state = await read(scopeId);
      if (++reads === 2) await send(a, [b], "hello");
      return state;
    };
    expect(await service.wait(b, { timeoutMs: 500 })).toEqual({ outcome: "ready", pending: 1 });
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
    await service.sweep(scope.scopeId);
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
    const { service, join, send, presence } = setup();
    const a = await join("api");
    const b = await join("web");
    await send(a, [b], "the body");
    presence.set(b.participantId, "busy");
    const page = await service.messages(scope.scopeId, { participantId: b.participantId });
    expect(page.items[0]!.envelope.body).toBe("");
    const snapshots = await service.participants(scope.scopeId);
    expect(snapshots.find((s) => s.participant.participantId === b.participantId)).toMatchObject({
      presence: "busy",
      queueDepth: 1,
    });
  });

  it("drops artifact references the recipient may not read, and says how many", async () => {
    const { service, join } = setup({
      artifactVisible: (ref, viewer) => ref.artifactId !== "art_hidden" || viewer.label === "api",
    });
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
    // Holding an id grants nothing: the sender must be able to read what it refers to.
    expect(
      await code(
        service.send(b, {
          to: [a.participantId],
          body: "this one",
          idempotencyKey: "steal",
          artifactRefs: [{ artifactId: "art_hidden" }],
        }),
      ),
    ).toBe("PEER_NOT_FOUND");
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

describe("JournalPeerService", () => {
  const dirs: string[] = [];
  afterEach(async () => {
    for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
  });
  const tempStore = async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-peer-service-"));
    dirs.push(dir);
    return dir;
  };

  it("lets five participants find each other and talk, each recipient's queue in admission order", async () => {
    const { service, join, send } = setup();
    const names = ["lead", "api", "web", "db", "docs"];
    const peers = [];
    for (const name of names) peers.push(await join(name));
    for (const peer of peers) {
      const directory = await service.discover(peer);
      expect(directory.items).toHaveLength(4);
      expect(directory.items.every((entry) => entry.receives && entry.groups[0] === "build-team")).toBe(true);
    }
    // Everyone tells everyone else, twice.
    for (const round of [1, 2])
      for (const from of peers)
        await send(
          from,
          peers.filter((to) => to !== from),
          `${names[peers.indexOf(from)]}-${round}`,
        );
    for (const [i, peer] of peers.entries()) {
      const batch = await service.claim(peer, { via: "tools", maxMessages: 100 });
      const others = names.filter((_, j) => j !== i);
      expect(batch.messages.map((m) => m.body)).toEqual([
        ...others.map((n) => `${n}-1`),
        ...others.map((n) => `${n}-2`),
      ]);
      await service.confirm(peer, batch.claimId!);
      const ack = await service.acknowledge(
        peer,
        batch.messages.map((m) => m.messageId),
      );
      expect(ack.notAcknowledged).toEqual([]);
    }
    const page = await service.messages(scope.scopeId, { state: "acknowledged", limit: 200 });
    expect(page.items).toHaveLength(10);
    expect(page.items.every((m) => Object.values(m.deliveries).every((d) => d.state === "acknowledged"))).toBe(true);
  });

  it("keeps a replaced session's identity: the same participant at the next generation", async () => {
    const lifecycle: unknown[] = [];
    const { service, join, send } = setup({ onLifecycle: (event) => lifecycle.push(event) });
    const a = await join("api");
    const b = await join("web");
    await send(a, [b], "before the replacement");
    // The step's session is replaced: the engine registers again (same binding, same address) and advances.
    const again = await join("web");
    expect(again).toEqual(b);
    const next = await service.advanceGeneration({
      scopeId: scope.scopeId,
      participantId: b.participantId,
      attempt: { stepRunId: "step_web", sessionId: "sess_2" },
      deliveryMode: "tools",
    });
    expect(next).toMatchObject({ participantId: b.participantId, generation: 2, attempt: { sessionId: "sess_2" } });
    expect(lifecycle).toEqual([
      { kind: "generation", scopeId: scope.scopeId, participantId: b.participantId, generation: 2 },
    ]);
    // Its queue survived the replacement; the old generation can no longer read or write.
    const b2 = { ...b, generation: 2 };
    expect(await code(service.claim(b, { via: "tools" }))).toBe("PEER_STALE");
    expect(await code(send(b, [a], "from the old session"))).toBe("PEER_STALE");
    expect((await service.claim(b2, { via: "tools" })).messages.map((m) => m.body)).toEqual(["before the replacement"]);
    // The generation only moves forward: an advance on a closed participant is refused.
    await service.close({ scopeId: scope.scopeId, participantId: b.participantId, reason: "step-completed" });
    expect(lifecycle.at(-1)).toEqual({
      kind: "closed",
      scopeId: scope.scopeId,
      participantId: b.participantId,
      generation: 2,
    });
    expect(
      await code(
        service.advanceGeneration({
          scopeId: scope.scopeId,
          participantId: b.participantId,
          attempt: { stepRunId: "step_web_3" },
          deliveryMode: "tools",
        }),
      ),
    ).toBe("PEER_CLOSED");
    // Closing twice is a no-op, and says nothing more.
    await service.close({ scopeId: scope.scopeId, participantId: b.participantId, reason: "run-ended" });
    expect(lifecycle).toHaveLength(2);
  });

  it("keeps the journal as the state across a restart, and never resurrects a closed participant", async () => {
    const store = await tempStore();
    const clock = new TestClock();
    const first = setup({ journal: new JsonlMailboxJournal(store, clock), testClock: clock });
    const a = await first.join("api");
    const b = await first.join("web");
    const sent = await first.service.send(a, { to: [b.participantId], body: "durable", idempotencyKey: "k" });
    await first.service.close({ scopeId: scope.scopeId, participantId: a.participantId, reason: "step-completed" });

    // A new process over the same store: nothing in memory carried over.
    const second = setup({ journal: new JsonlMailboxJournal(store, clock), testClock: clock });
    expect(await code(second.join("api"))).toBe("PEER_CLOSED");
    expect(await code(second.service.discover(a))).toBe("PEER_CLOSED");
    expect((await second.join("web")).participantId).toBe(b.participantId);
    const batch = await second.service.claim(b, { via: "tools" });
    expect(batch.messages).toMatchObject([{ messageId: sent.messageId, body: "durable" }]);
    const snapshots = await second.service.participants(scope.scopeId);
    expect(snapshots.map((s) => [s.participant.label, s.presence])).toEqual([
      ["api", "terminal"],
      ["web", "unknown"],
    ]);
  });

  it("answers a retried send after a restart with the message it admitted", async () => {
    const store = await tempStore();
    const clock = new TestClock();
    const first = setup({ journal: new JsonlMailboxJournal(store, clock), testClock: clock });
    const a = await first.join("api");
    const b = await first.join("web");
    const sent = await first.service.send(a, { to: [b.participantId], body: "once", idempotencyKey: "k" });
    const second = setup({ journal: new JsonlMailboxJournal(store, clock), testClock: clock });
    const retried = await second.service.send(a, { to: [b.participantId], body: "once", idempotencyKey: "k" });
    expect(retried).toEqual({ ...sent, replayed: true });
    expect((await second.service.messages(scope.scopeId)).items).toHaveLength(1);
  });

  it("asks the owner's live grant at every operation, and refuses once it is gone", async () => {
    let allowed = true;
    const checks: string[] = [];
    const { service, join, send } = setup({
      authorize: async (check) => {
        checks.push(`${check.operation}:${check.ownerPrincipalId}:${check.rootRunId}`);
        if (!allowed) throw new Error("credential revoked");
      },
    });
    const a = await join("api");
    const b = await join("web");
    await send(a, [b], "hi");
    expect(checks).toEqual([`register:owner:${rootRunId}`, `register:owner:${rootRunId}`, `send:owner:${rootRunId}`]);
    allowed = false;
    const refusal = await service.claim(b, { via: "tools" }).catch((error: OrreryError) => error);
    expect(refusal).toMatchObject({ code: "PEER_FORBIDDEN" });
    expect(await code(service.discover(a))).toBe("PEER_FORBIDDEN");
    expect(await code(join("db"))).toBe("PEER_FORBIDDEN");
  });

  it("writes nothing for a process that lost the run's lease", async () => {
    let leased = true;
    const { service, join, send, journal } = setup({
      guard: () => {
        if (!leased) throw new OrreryError("LEASE_NOT_FOUND", "the run's lease is held elsewhere");
      },
    });
    const a = await join("api");
    const b = await join("web");
    leased = false;
    expect(await code(send(a, [b], "too late"))).toBe("LEASE_NOT_FOUND");
    expect(
      await code(service.close({ scopeId: scope.scopeId, participantId: b.participantId, reason: "cancelled" })),
    ).toBe("LEASE_NOT_FOUND");
    expect((await journal.read(scope.scopeId)).map((event) => event.type)).toEqual([
      "scope.opened",
      "participant.registered",
      "participant.registered",
    ]);
  });

  it("bounds a group's participants and the participant's own limits", async () => {
    const { service, join, send } = setup();
    const bounded = { maxParticipants: { "build-team": 2 } };
    const a = await join("api", bounded);
    await join("web", bounded);
    const refusal = await join("db", bounded).catch((error: OrreryError) => error);
    expect(refusal).toMatchObject({ code: "PEER_LIMIT", details: { limit: "maxParticipants", group: "build-team" } });
    // A closed participant frees its place.
    await service.close({ scopeId: scope.scopeId, participantId: a.participantId, reason: "step-completed" });
    const db = await join("db", { ...bounded, limits: resolvePeerLimits({ maxBodyBytes: 3 }) });
    const web = await join("web");
    expect(await code(send(db, [web], "four"))).toBe("PEER_LIMIT");
    await send(db, [web], "ok");
  });

  it("refuses what the node's grant leaves out", async () => {
    const { service, join, send } = setup();
    const quiet = await join("reader", { can: ["receive"], deliveryMode: "checkpoint" });
    const deaf = await join("writer", { can: ["send"], deliveryMode: "none" });
    expect(await code(service.discover(quiet))).toBe("PEER_FORBIDDEN");
    expect(await code(send(quiet, [deaf], "hi"))).toBe("PEER_FORBIDDEN");
    expect(await code(send(deaf, [deaf], "self"))).toBe("PEER_NOT_FOUND");
    await send(deaf, [quiet], "for the checkpoint");
    expect(await code(service.claim(quiet, { via: "tools" }))).toBe("PEER_UNSUPPORTED");
    expect(await code(service.claim(deaf, { via: "checkpoint" }))).toBe("PEER_FORBIDDEN");
    expect((await service.claim(quiet, { via: "checkpoint" })).messages).toHaveLength(1);
  });

  it("backs off a released claim, marks a possible duplicate, and fails a delivery whose attempts are spent", async () => {
    const { service, join, send, advance } = setup({ limits: { maxDeliveryAttempts: 2 }, backoffMs: 1_000 });
    const a = await join("api");
    const b = await join("web");
    const { messageId } = await send(a, [b], "flaky");
    const first = await service.claim(b, { via: "checkpoint" });
    await service.release(b, first.claimId!, { mayHaveReached: false });
    expect((await service.claim(b, { via: "checkpoint" })).messages).toHaveLength(0);
    advance(1_000);
    const second = await service.claim(b, { via: "checkpoint" });
    expect(second.messages[0]).toMatchObject({ messageId, redelivery: false });
    await service.release(b, second.claimId!, { mayHaveReached: true });
    advance(60_000);
    expect((await service.claim(b, { via: "checkpoint" })).messages).toHaveLength(0);
    expect((await service.message(scope.scopeId, messageId))?.deliveries[b.participantId]?.state).toBe("failed");
  });

  it("gives back a batch that never left Orrery claimable at once and unmarked, unlike a failed handoff (#1890)", async () => {
    const { service, join, send } = setup({ backoffMs: 1_000 });
    const a = await join("api");
    const b = await join("web");
    const { messageId } = await send(a, [b], "built, then withheld");
    const first = await service.claim(b, { via: "checkpoint" });
    await service.release(b, first.claimId!, { mayHaveReached: false, unused: true });
    const second = await service.claim(b, { via: "checkpoint" });
    expect(second.messages).toEqual([expect.objectContaining({ messageId, redelivery: false })]);
    // `unused` never skips the backoff of a batch that may have reached its consumer.
    await service.release(b, second.claimId!, { mayHaveReached: true, unused: true });
    expect((await service.claim(b, { via: "checkpoint" })).messages).toHaveLength(0);
  });

  it("audits ids, codes and reasons only, never a body", async () => {
    const { service, join, send, audit } = setup({ limits: { maxBodyBytes: 16 } });
    const a = await join("api");
    const b = await join("web");
    const { messageId } = await send(a, [b], "a secret body");
    await send(a, [b], "x".repeat(17)).catch(() => undefined);
    await service.cancel(scope.scopeId, messageId, { kind: "operator", principalId: "prn_admin" });
    expect(audit).toEqual([
      { action: "admitted", scopeId: scope.scopeId, participantId: a.participantId, messageId, recipients: 1 },
      {
        action: "refused",
        scopeId: scope.scopeId,
        participantId: a.participantId,
        code: "PEER_LIMIT",
        reason: "maxBodyBytes",
      },
      { action: "cancelled", scopeId: scope.scopeId, messageId, reason: "operator", principalId: "prn_admin" },
    ]);
    expect(JSON.stringify(audit)).not.toContain("secret");
  });

  it("lets only the sender cancel its own message, and hides the rest", async () => {
    const { service, join, send } = setup();
    const a = await join("api");
    const b = await join("web");
    const c = await join("db");
    const { messageId } = await send(a, [b], "mine");
    expect(await code(service.cancel(scope.scopeId, messageId, { kind: "sender", caller: c }))).toBe("PEER_NOT_FOUND");
    await service.cancel(scope.scopeId, messageId, { kind: "sender", caller: a });
    expect((await service.message(scope.scopeId, messageId))?.deliveries[b.participantId]).toMatchObject({
      state: "cancelled",
    });
    expect(await service.message(scope.scopeId, "msg_" + "Z".repeat(26))).toBeUndefined();
  });

  it("bounds a claim by count and bytes and reports what is left", async () => {
    const { service, join, send } = setup();
    const a = await join("api");
    const b = await join("web");
    for (const body of ["aaaa", "bbbb", "cccc", "dddd"]) await send(a, [b], body);
    const first = await service.claim(b, { via: "tools", maxMessages: 3, maxBytes: 8 });
    expect(first.messages.map((m) => m.body)).toEqual(["aaaa", "bbbb"]);
    expect(first.remaining).toBe(2);
    const second = await service.claim(b, { via: "tools", maxMessages: 1 });
    expect(second).toMatchObject({ messages: [{ body: "cccc" }], remaining: 1 });
  });

  it("fails closed on artifact references with no verifier wired, and leaves plain messages alone", async () => {
    const store = new InMemoryMailboxJournal(new TestClock());
    const unverified = setup({ journal: store });
    const a = await unverified.join("api");
    const b = await unverified.join("web");
    // Nothing proves the sender may read the reference, so the message is refused as if it were missing.
    expect(
      await code(
        unverified.service.send(a, {
          to: [b.participantId],
          body: "see this",
          idempotencyKey: "ref",
          artifactRefs: [{ artifactId: "art_any" }],
        }),
      ),
    ).toBe("PEER_NOT_FOUND");
    expect((await unverified.service.messages(scope.scopeId)).items).toHaveLength(0);
    await unverified.send(a, [b], "plain");
    // A reference admitted where a verifier was wired is withheld where none is.
    const verified = setup({ journal: store, artifactVisible: () => true });
    await verified.service.send(a, {
      to: [b.participantId],
      body: "with a ref",
      idempotencyKey: "ref-ok",
      artifactRefs: [{ artifactId: "art_any" }],
    });
    const batch = await unverified.service.claim(b, { via: "tools" });
    expect(batch.messages.map((m) => [m.body, m.artifactRefs.length, m.droppedRefs])).toEqual([
      ["plain", 0, 0],
      ["with a ref", 0, 1],
    ]);
  });

  it("reserves only steer requests for a steer claim, and only for a participant that opted in", async () => {
    const { service, join, send } = setup();
    const a = await join("api");
    const b = await join("web", { steer: true });
    const plain = await join("docs");
    await send(a, [b], "inbox one");
    await send(a, [b], "steer me", { intent: "steer" });
    await send(a, [b], "inbox two", { priority: "high" });
    const steered = await service.claim(b, { via: "steer" });
    expect(steered.messages.map((m) => [m.body, m.intent])).toEqual([["steer me", "steer"]]);
    expect(steered.remaining).toBe(0);
    // Nothing else is a steer request: a second steer claim takes nothing, and the inbox
    // messages wait for the checkpoint or the tools.
    expect(await service.claim(b, { via: "steer" })).toEqual({ messages: [], remaining: 0 });
    const inbox = await service.claim(b, { via: "tools" });
    expect(inbox.messages.map((m) => m.body)).toEqual(["inbox two", "inbox one"]);
    await send(a, [plain], "steer you", { intent: "steer" });
    expect(await code(service.claim(plain, { via: "steer" }))).toBe("PEER_FORBIDDEN");
  });

  it("refuses a scope id its root run does not derive, and a re-registration that names other attributes", async () => {
    const { service, join } = setup();
    expect(
      await code(service.register(registration("api", { scope: { ...scope, scopeId: peerRunScopeId("run_OTHER") } }))),
    ).toBe("PEER_INVALID");
    const a = await join("api");
    expect(await code(join("api", { ownerPrincipalId: "someone-else" }))).toBe("PEER_INVALID");
    expect(await code(join("api", { groups: ["ops-team"] }))).toBe("PEER_INVALID");
    expect((await join("api", { attempt: { stepRunId: "step_api_retry" } })).participantId).toBe(a.participantId);
    expect(await service.participants(scope.scopeId)).toHaveLength(1);
  });

  it("keeps a key for the retention it admitted the message under, whatever the next process configures", async () => {
    const store = await tempStore();
    const clock = new TestClock();
    const week = 7 * 24 * 60 * 60_000;
    const first = setup({
      journal: new JsonlMailboxJournal(store, clock),
      testClock: clock,
      limits: { idempotencyRetentionMs: week, ttlMs: 60_000 },
    });
    const a = await first.join("api");
    const b = await first.join("web");
    await first.service.send(a, { to: [b.participantId], body: "once", idempotencyKey: "k" });
    await first.service.confirm(b, (await first.service.claim(b, { via: "tools" })).claimId!);
    clock.t += 2 * 24 * 60 * 60_000;
    // Two days on, a process configured with the default (one day) still holds the key.
    const second = setup({ journal: new JsonlMailboxJournal(store, clock), testClock: clock });
    expect(await code(second.service.send(a, { to: [b.participantId], body: "different", idempotencyKey: "k" }))).toBe(
      "PEER_IDEMPOTENCY_CONFLICT",
    );
  });

  it("keeps journal time moving forward when the clock steps back", async () => {
    const { service, join, send, advance } = setup();
    const a = await join("api");
    const b = await join("web");
    await send(a, [b], "before");
    advance(-60_000);
    await send(a, [b], "after the step back");
    const batch = await service.claim(b, { via: "tools" });
    expect(batch.messages.map((m) => m.body)).toEqual(["before", "after the step back"]);
  });

  it("ends a wait when a newer generation takes the participant, or it closes", async () => {
    const { service, join } = setup();
    const b = await join("web");
    const stale = service.wait(b, { timeoutMs: 60_000 });
    await service.advanceGeneration({
      scopeId: scope.scopeId,
      participantId: b.participantId,
      attempt: { stepRunId: "step_web_2" },
      deliveryMode: "tools",
    });
    expect(await code(stale)).toBe("PEER_STALE");
    const current = { ...b, generation: 2 };
    const closing = service.wait(current, { timeoutMs: 60_000 });
    await service.close({ scopeId: scope.scopeId, participantId: b.participantId, reason: "step-completed" });
    expect(await code(closing)).toBe("PEER_CLOSED");
  });
});

describe("JournalPeerService: principal participants (#1890)", () => {
  const principal = (threadId = "thr_1", principalId = "casey"): Partial<PeerRegistration> => ({
    binding: { kind: "principal", principalId, threadId },
    ownerPrincipalId: principalId,
    deliveryMode: "pull",
    attempt: { stepRunId: threadId },
    inboxTurns: 0,
  });

  it("joins an open scope at its thread's address, receives by pull and sends like any participant", async () => {
    const checks: string[] = [];
    const { service, join, send } = setup({
      authorize: async (check) => {
        checks.push(`${check.operation}:${check.binding ?? "step"}:${check.ownerPrincipalId}`);
      },
    });
    const a = await join("api");
    const coord = await join("coordinator", principal());
    expect(coord.participantId).toBe(principalPeerParticipantId(scope.scopeId, "casey", "thr_1"));
    // The same thread again is the same participant; another thread is another one.
    expect((await join("coordinator", principal())).participantId).toBe(coord.participantId);
    expect((await join("coordinator", principal("thr_2"))).participantId).not.toBe(coord.participantId);
    expect(checks).toContain("register:principal:casey");

    await send(a, [coord], "the schema changed");
    // Only through the daemon's tools: never a checkpoint or a steer.
    expect(await code(service.claim(coord, { via: "checkpoint" }))).toBe("PEER_UNSUPPORTED");
    const batch = await service.claim(coord, { via: "tools" });
    expect(batch.messages.map((m) => m.body)).toEqual(["the schema changed"]);
    await service.confirm(coord, batch.claimId!);
    expect(await service.acknowledge(coord, [batch.messages[0]!.messageId])).toMatchObject({
      acknowledged: [batch.messages[0]!.messageId],
    });
    const reply = await send(coord, [a], "thanks, rebase on it");
    expect(reply.replayed).toBe(false);
    expect(checks).toContain("send:principal:casey");
    const inbox = await service.claim(a, { via: "tools" });
    expect(inbox.messages[0]).toMatchObject({ body: "thanks, rebase on it", sender: { label: "coordinator" } });
  });

  it("refuses a principal with no thread, under another principal, by another mode, or into no scope", async () => {
    const { join } = setup();
    expect(await code(join("c", principal()))).toBe("PEER_NOT_FOUND");
    await join("api");
    expect(await code(join("c", { ...principal(), binding: { kind: "principal", principalId: "casey" } }))).toBe(
      "PEER_UNSUPPORTED",
    );
    expect(await code(join("c", { ...principal(), ownerPrincipalId: "someone-else" }))).toBe("PEER_INVALID");
    expect(await code(join("c", { ...principal(), deliveryMode: "tools" }))).toBe("PEER_INVALID");
  });

  it("hands a principal participant's received, unacknowledged messages again until acked, spending no attempt", async () => {
    const { service, join, send } = setup();
    const a = await join("api");
    const b = await join("web");
    const coord = await join("coordinator", principal());
    const first = await send(a, [coord], "one");
    const second = await send(a, [coord], "two");
    // Nothing received yet: nothing to hand over again, and the pending ones are counted.
    expect(await service.unacknowledged(coord)).toEqual({ messages: [], remaining: 2 });
    const batch = await service.claim(coord, { via: "tools" });
    await service.confirm(coord, batch.claimId!);
    const third = await send(a, [coord], "three");
    for (let n = 0; n < 3; n++) {
      const again = await service.unacknowledged(coord);
      expect(again.messages.map((m) => [m.messageId, m.body, m.redelivery])).toEqual([
        [first.messageId, "one", true],
        [second.messageId, "two", true],
      ]);
      // The one pending after them.
      expect(again.remaining).toBe(1);
    }
    // Bounded like a claim; the rest counted.
    expect(await service.unacknowledged(coord, { maxMessages: 1 })).toMatchObject({
      messages: [expect.objectContaining({ messageId: first.messageId })],
      remaining: 2,
    });
    // A replay writes nothing: still received, one attempt.
    const record = await service.message(scope.scopeId, first.messageId);
    expect(record!.deliveries[coord.participantId]).toMatchObject({ state: "received", attempts: 1 });
    // Acknowledging retires it, idempotently; an id never handed over is not acknowledged.
    expect(await service.acknowledge(coord, [first.messageId, third.messageId])).toEqual({
      acknowledged: [first.messageId],
      notAcknowledged: [third.messageId],
    });
    expect(await service.acknowledge(coord, [first.messageId])).toEqual({
      acknowledged: [first.messageId],
      notAcknowledged: [],
    });
    expect((await service.unacknowledged(coord)).messages.map((m) => m.messageId)).toEqual([second.messageId]);
    await service.acknowledge(coord, [second.messageId]);
    expect(await service.unacknowledged(coord)).toEqual({ messages: [], remaining: 1 });
    // Another thread's participant has none of them; a step's receipt is never handed over twice.
    const other = await join("coordinator", principal("thr_2"));
    expect((await service.unacknowledged(other)).messages).toEqual([]);
    expect(await code(service.unacknowledged(b))).toBe("PEER_UNSUPPORTED");
  });

  it("closes a principal participant whose own grant is gone, and says which grant", async () => {
    let allowed = true;
    const { service, join, audit } = setup({
      authorize: async (check) => {
        if (check.binding === "principal" && !allowed) throw new Error("peers.participate revoked");
      },
    });
    await join("api");
    const coord = await join("c", principal());
    allowed = false;
    expect(await code(service.claim(coord, { via: "tools" }))).toBe("PEER_FORBIDDEN");
    expect(await code(service.claim(coord, { via: "tools" }))).toBe("PEER_CLOSED");
    expect(audit).toContainEqual(
      expect.objectContaining({ action: "revoked", reason: "peers.participate no longer granted" }),
    );
  });
});
