/**
 * The peer service across failures (#375): a process killed at each boundary of a write, restart
 * recovery and the sweeper, concurrent senders in one process and in two, cancel against deliver,
 * a lease taken away mid-delivery, and the owner's grant revoked.
 */
import { spawn } from "node:child_process";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  OrreryError,
  peerParticipantId,
  peerRunScopeId,
  type PeerCaller,
  type PeerChange,
  type PeerRegistration,
  type PeerScope,
} from "@orrery/core";
import { InMemoryMailboxJournal, JsonlMailboxJournal, type MailboxJournal } from "@orrery/store";
import {
  JournalPeerService,
  PeerSweeper,
  type JournalPeerServiceOptions,
  type PeerAuditFact,
  type PeerRunStatus,
} from "../src/index.js";
import { childCommand } from "./child-command.js";

const rootRunId = "run_ROOT";
const scope: PeerScope = { kind: "run", scopeId: peerRunScopeId(rootRunId), rootRunId };
const dirs: string[] = [];
afterEach(async () => {
  vi.useRealTimers();
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});
const tempStore = async () => {
  const dir = await mkdtemp(join(tmpdir(), "orrery-peer-recovery-"));
  dirs.push(dir);
  return dir;
};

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

function harness(journal: MailboxJournal, options: Partial<JournalPeerServiceOptions> = {}) {
  let now = Date.parse("2026-12-10T00:00:00.000Z");
  const service = new JournalPeerService({ journal, clock: () => now, ...options });
  const join_ = async (name: string, overrides: Partial<PeerRegistration> = {}): Promise<PeerCaller> => {
    const p = await service.register(registration(name, overrides));
    return { scopeId: scope.scopeId, participantId: p.participantId, generation: p.generation };
  };
  return {
    service,
    join: join_,
    clock: () => now,
    advance: (ms: number) => (now += ms),
    set: (at: number) => (now = at),
  };
}

const addr = (name: string) => peerParticipantId(scope.scopeId, `step_${name}`);
const caller = (name: string, generation = 1): PeerCaller => ({
  scopeId: scope.scopeId,
  participantId: addr(name),
  generation,
});

/** Run the peer process to its end: its exit signal and what it printed. */
function child(dir: string, mode: string) {
  return new Promise<{ signal: NodeJS.Signals | null; code: number | null; output: string }>((resolve, reject) => {
    const proc = spawn(
      process.execPath,
      childCommand(new URL("./peers-crash-child.ts", import.meta.url), [dir, mode]),
      {
        cwd: process.cwd(),
        stdio: "pipe",
      },
    );
    let output = "";
    let errors = "";
    proc.stdout.on("data", (chunk: Buffer) => (output += chunk.toString()));
    proc.stderr.on("data", (chunk: Buffer) => (errors += chunk.toString()));
    proc.on("error", reject);
    proc.on("exit", (code, signal) =>
      code !== 0 && code !== 87 && signal === null
        ? reject(new Error(`peer child exited ${code}: ${errors}`))
        : resolve({ signal, code, output }),
    );
  });
}

const killed = (r: { signal: NodeJS.Signals | null; code: number | null }) => r.signal === "SIGKILL" || r.code === 87;

describe("a peer process killed at each boundary", () => {
  it("after admission: a retried send is answered with the one message it admitted", async () => {
    const dir = await tempStore();
    expect(killed(await child(dir, "after-admit"))).toBe(true);
    const h = harness(new JsonlMailboxJournal(dir));
    const retried = await h.service.send(caller("api"), {
      to: [addr("web")],
      body: "survives",
      idempotencyKey: "k1",
    });
    expect(retried.replayed).toBe(true);
    expect((await h.service.messages(scope.scopeId)).items).toHaveLength(1);
    expect((await h.service.claim(caller("web"), { via: "tools" })).messages.map((m) => m.body)).toEqual(["survives"]);
  });

  it("inside the journal's lock: nothing was written, the lock is recovered, and the send goes through once", async () => {
    const dir = await tempStore();
    expect(killed(await child(dir, "in-lock"))).toBe(true);
    const journal = new JsonlMailboxJournal(dir);
    expect((await journal.read(scope.scopeId)).map((e) => e.type)).toEqual([
      "scope.opened",
      "participant.registered",
      "participant.registered",
    ]);
    const h = harness(journal);
    const sent = await h.service.send(caller("api"), { to: [addr("web")], body: "survives", idempotencyKey: "k1" });
    expect(sent.replayed).toBe(false);
    expect((await h.service.messages(scope.scopeId)).items).toHaveLength(1);
  }, 30_000);

  it("between claim and confirm: the claim lapses and the message comes back as a possible duplicate", async () => {
    const dir = await tempStore();
    expect(killed(await child(dir, "after-claim"))).toBe(true);
    const journal = new JsonlMailboxJournal(dir);
    const h = harness(journal);
    const state = await journal.state(scope.scopeId);
    const claimed = Object.values(state.messages)[0]!.deliveries[addr("web")]!;
    expect(claimed.state).toBe("claimed");
    // Restarted after the claim's deadline: recovery lapses it.
    h.set(Date.parse(claimed.claim!.deadline) + 1);
    const sweeper = new PeerSweeper({ service: h.service, journal, clock: h.clock });
    expect(await sweeper.recover()).toEqual({ scopes: 1, swept: 1, closed: 0 });
    // The resumed step is the same participant at its next generation.
    const next = await h.service.advanceGeneration({
      scopeId: scope.scopeId,
      participantId: addr("web"),
      attempt: { stepRunId: "step_web_2" },
      deliveryMode: "tools",
    });
    const batch = await h.service.claim(caller("web", next.generation), { via: "tools" });
    expect(batch.messages).toMatchObject([{ body: "survives", redelivery: true }]);
  });

  it("halfway through a line: the torn tail is not an event, and the journal goes on", async () => {
    const dir = await tempStore();
    expect(killed(await child(dir, "torn"))).toBe(true);
    const journal = new JsonlMailboxJournal(dir);
    const h = harness(journal);
    const before = await journal.read(scope.scopeId);
    expect(before.at(-1)?.type).toBe("message.admitted");
    const again = await h.service.send(caller("api"), { to: [addr("web")], body: "next", idempotencyKey: "k2" });
    expect(again.replayed).toBe(false);
    const after = await journal.read(scope.scopeId);
    expect(after.map((e) => e.seq)).toEqual(after.map((_, i) => i));
    expect((await h.service.claim(caller("web"), { via: "tools" })).messages.map((m) => m.body)).toEqual([
      "survives",
      "next",
    ]);
  });
});

describe("restart recovery and the sweeper", () => {
  it("closes the participants of finished runs, keeps those of runs to be driven again, and reopens nothing", async () => {
    const dir = await tempStore();
    const first = harness(new JsonlMailboxJournal(dir));
    const a = await first.join("api", {
      binding: { kind: "step", runId: "run_A", delegationId: "step_api", nodeId: "api" },
    });
    const b = await first.join("web", {
      binding: { kind: "step", runId: "run_B", delegationId: "step_web", nodeId: "web" },
    });
    const c = await first.join("db", {
      binding: { kind: "step", runId: "run_C", delegationId: "step_db", nodeId: "db" },
    });
    const { messageId } = await first.service.send(a, { to: [b.participantId], body: "for web", idempotencyKey: "k" });

    const journal = new JsonlMailboxJournal(dir);
    const second = harness(journal);
    const statuses: Record<string, PeerRunStatus> = { run_A: "live", run_B: "cancelled", run_C: "missing" };
    const sweeper = new PeerSweeper({
      service: second.service,
      journal,
      clock: second.clock,
      runStatus: async (runId) => statuses[runId]!,
    });
    expect(await sweeper.recover()).toEqual({ scopes: 1, swept: 0, closed: 2 });
    const byId = new Map(
      (await second.service.participants(scope.scopeId)).map((s) => [s.participant.participantId, s]),
    );
    expect(byId.get(a.participantId)!.participant.state).toBe("registered");
    expect(byId.get(b.participantId)!.participant).toMatchObject({ state: "closed", closeReason: "cancelled" });
    expect(byId.get(c.participantId)!.participant).toMatchObject({ state: "closed", closeReason: "run-ended" });
    expect((await second.service.message(scope.scopeId, messageId))!.deliveries[b.participantId]!.state).toBe(
      "undeliverable",
    );
    // A replayed registration of a closed participant does not reopen it.
    await expect(
      second.service.register(
        registration("web", { binding: { kind: "step", runId: "run_B", delegationId: "step_web", nodeId: "web" } }),
      ),
    ).rejects.toMatchObject({ code: "PEER_CLOSED" });
    // Recovery is idempotent.
    expect(await sweeper.recover()).toEqual({ scopes: 1, swept: 0, closed: 0 });
  });

  it("writes expiry and lapsed claims on time, and wakes a waiter whose backoff ended", async () => {
    const journal = new InMemoryMailboxJournal();
    const h = harness(journal, { limits: { ttlMs: 60_000, claimTtlMs: 5_000 }, backoffMs: 2_000 });
    const a = await h.join("api");
    const b = await h.join("web");
    const c = await h.join("db");
    await h.service.send(a, { to: [b.participantId], body: "expires", idempotencyKey: "k1" });
    await h.service.claim(b, { via: "tools" });
    const sweeper = new PeerSweeper({ service: h.service, journal, clock: h.clock });
    await sweeper.recover();
    expect(await sweeper.tick()).toBe(0);
    h.advance(5_000);
    expect(await sweeper.tick()).toBe(1);
    expect(Object.values((await journal.state(scope.scopeId)).messages)[0]!.deliveries[b.participantId]).toMatchObject({
      state: "pending",
      redelivery: true,
    });
    h.advance(55_000);
    expect(await sweeper.tick()).toBe(1);
    expect(Object.values((await journal.state(scope.scopeId)).messages)[0]!.deliveries[b.participantId]!.state).toBe(
      "expired",
    );
    // A released claim's backoff: the waiter wakes when the sweeper sees it end, with nothing written.
    await h.service.send(a, { to: [c.participantId], body: "later", idempotencyKey: "k2" });
    const claim = await h.service.claim(c, { via: "tools" });
    await h.service.release(c, claim.claimId!, { mayHaveReached: false });
    const waiting = h.service.wait(c, { timeoutMs: 60_000 });
    await sweeper.recover();
    h.advance(2_000);
    expect(await sweeper.tick()).toBe(0);
    expect(await waiting).toEqual({ outcome: "ready", pending: 1 });
  });

  it("runs on its own timer once started, and stops", async () => {
    const journal = new InMemoryMailboxJournal();
    const start = Date.now();
    let now = start;
    const service = new JournalPeerService({ journal, clock: () => now, limits: { claimTtlMs: 1_000 } });
    const a = await service.register(registration("api"));
    const b = await service.register(registration("web"));
    const ca = { scopeId: scope.scopeId, participantId: a.participantId, generation: 1 };
    const cb = { scopeId: scope.scopeId, participantId: b.participantId, generation: 1 };
    await service.send(ca, { to: [cb.participantId], body: "x", idempotencyKey: "k" });
    await service.claim(cb, { via: "tools" });
    const sweeper = new PeerSweeper({ service, journal, clock: () => now, maxSleepMs: 20 });
    await sweeper.start();
    now += 1_000;
    await vi.waitFor(
      async () => {
        const state = await journal.state(scope.scopeId);
        expect(Object.values(state.messages)[0]!.deliveries[cb.participantId]!.state).toBe("pending");
      },
      { timeout: 2_000, interval: 10 },
    );
    await sweeper.stop();
  });

  it("backs off a scope whose sweep keeps failing, reports it sparingly, and still sweeps the others", async () => {
    const inner = new InMemoryMailboxJournal();
    const otherScope: PeerScope = { kind: "run", scopeId: peerRunScopeId("run_OTHER"), rootRunId: "run_OTHER" };
    let broken = false;
    const fail = (scopeId: string) => {
      if (broken && scopeId === scope.scopeId) throw new Error("journal unreadable");
    };
    // One store, two scopes: reads and writes of the first fail while `broken`.
    const journal: MailboxJournal = {
      durable: inner.durable,
      append: async (scopeId, decide, options) => (fail(scopeId), inner.append(scopeId, decide, options)),
      read: async (scopeId) => (fail(scopeId), inner.read(scopeId)),
      state: async (scopeId) => (fail(scopeId), inner.state(scopeId)),
      list: () => inner.list(),
    };
    const h = harness(journal, { limits: { claimTtlMs: 1_000 } });
    const a = await h.join("api");
    const b = await h.join("web");
    await h.service.send(a, { to: [b.participantId], body: "x", idempotencyKey: "k" });
    await h.service.claim(b, { via: "tools" });
    const other = (name: string) =>
      registration(name, {
        scope: otherScope,
        binding: { kind: "step", runId: "run_OTHER", delegationId: `step_${name}`, nodeId: name },
      });
    const oa = await h.service.register(other("api"));
    const ob = await h.service.register(other("web"));
    const ca = { scopeId: otherScope.scopeId, participantId: oa.participantId, generation: oa.generation };
    const cb = { scopeId: otherScope.scopeId, participantId: ob.participantId, generation: ob.generation };
    await h.service.send(ca, { to: [cb.participantId], body: "y", idempotencyKey: "k" });
    await h.service.claim(cb, { via: "tools" });

    const errors: { scopeId: string | undefined; attempts: number | undefined }[] = [];
    const sweeper = new PeerSweeper({
      service: h.service,
      journal,
      clock: h.clock,
      retryBaseMs: 1_000,
      retryMaxMs: 8_000,
      onError: (_error, scopeId, attempts) => errors.push({ scopeId, attempts }),
    });
    await sweeper.recover();
    broken = true;
    h.advance(1_000);
    // Both claims lapse now; the first scope's sweep fails, the other's goes through.
    expect(await sweeper.tick()).toBe(1);
    expect(sweeper.failures(scope.scopeId)).toBe(1);
    expect(sweeper.failures(otherScope.scopeId)).toBe(0);
    expect((await inner.state(otherScope.scopeId)).messages).toSatisfy((messages: object) =>
      Object.values(messages).every(
        (m: { deliveries: Record<string, { state: string }> }) => m.deliveries[cb.participantId]!.state === "pending",
      ),
    );
    // Not due again until its backoff ends: no tight loop.
    for (let i = 0; i < 5; i++) expect(await sweeper.tick()).toBe(0);
    expect(sweeper.failures(scope.scopeId)).toBe(1);

    // Keep failing for a while: retries back off 1s, 2s, 4s, then hold at 8s; errors on 1, 2, 4, 8, 16.
    let ticks = 0;
    for (let elapsed = 0; elapsed < 120_000; elapsed += 500) {
      h.advance(500);
      await sweeper.tick();
      ticks++;
    }
    const failures = sweeper.failures(scope.scopeId);
    expect(failures).toBeGreaterThan(10);
    expect(failures).toBeLessThan(ticks / 4);
    expect(errors.every((e) => e.scopeId === scope.scopeId)).toBe(true);
    expect(errors.map((e) => e.attempts)).toEqual([1, 2, 4, 8, 16].filter((n) => n <= failures));

    // The journal heals: the next retry sweeps the lapsed claim and the retry state clears.
    broken = false;
    h.advance(8_000);
    expect(await sweeper.tick()).toBe(1);
    expect(sweeper.failures(scope.scopeId)).toBe(0);
    expect(Object.values((await inner.state(scope.scopeId)).messages)[0]!.deliveries[b.participantId]).toMatchObject({
      state: "pending",
      redelivery: true,
    });
    // A later failure starts again from the first backoff and is reported again.
    errors.length = 0;
    broken = true;
    await sweeper.recover();
    expect(sweeper.failures(scope.scopeId)).toBe(1);
    expect(errors).toEqual([{ scopeId: scope.scopeId, attempts: 1 }]);
  });
  it("defers change notifications for a scope waiting on a retry: no read before the deadline, and it does not move", async () => {
    // The timer never fires on its own here: the test drives every tick.
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const inner = new InMemoryMailboxJournal();
    const otherScope: PeerScope = { kind: "run", scopeId: peerRunScopeId("run_OTHER"), rootRunId: "run_OTHER" };
    let broken = false;
    const reads = new Map<string, number>();
    const fail = (scopeId: string) => {
      if (broken && scopeId === scope.scopeId) throw new Error("journal unreadable");
    };
    // Every touch of a scope's journal, reads and writes alike.
    const counted = (scopeId: string) => (reads.set(scopeId, (reads.get(scopeId) ?? 0) + 1), fail(scopeId));
    const journal: MailboxJournal = {
      durable: inner.durable,
      append: async (scopeId, decide, options) => (counted(scopeId), inner.append(scopeId, decide, options)),
      read: async (scopeId) => (counted(scopeId), inner.read(scopeId)),
      state: async (scopeId) => (counted(scopeId), inner.state(scopeId)),
      list: () => inner.list(),
    };
    const h = harness(journal, { limits: { claimTtlMs: 1_000 } });
    const a = await h.join("api");
    const b = await h.join("web");
    await h.service.send(a, { to: [b.participantId], body: "x", idempotencyKey: "k" });
    await h.service.claim(b, { via: "tools" });
    const other = (name: string) =>
      registration(name, {
        scope: otherScope,
        binding: { kind: "step", runId: "run_OTHER", delegationId: `step_${name}`, nodeId: name },
      });
    const oa = await h.service.register(other("api"));
    const ob = await h.service.register(other("web"));
    const ca = { scopeId: otherScope.scopeId, participantId: oa.participantId, generation: oa.generation };
    const cb = { scopeId: otherScope.scopeId, participantId: ob.participantId, generation: ob.generation };

    // The sweeper hears the service's real changes, and the test can send it more.
    const listeners = new Set<(change: PeerChange) => void>();
    const service = Object.assign(Object.create(h.service) as JournalPeerService, {
      onChange: (listener: (change: PeerChange) => void) => {
        listeners.add(listener);
        const off = h.service.onChange(listener);
        return () => (listeners.delete(listener), off());
      },
    });
    const notify = (scopeId: string) => {
      for (const listener of listeners) listener({ scopeId, seq: 0 });
    };
    const settle = async () => {
      for (let i = 0; i < 20; i++) await Promise.resolve();
    };
    const errors: number[] = [];
    const sweeper = new PeerSweeper({
      service,
      journal,
      clock: h.clock,
      retryBaseMs: 4_000,
      retryMaxMs: 60_000,
      maxSleepMs: 600_000,
      onError: (_error, _scopeId, attempts) => errors.push(attempts ?? 0),
    });
    await sweeper.start();
    broken = true;
    h.advance(1_000);
    expect(await sweeper.tick()).toBe(0);
    expect(sweeper.failures(scope.scopeId)).toBe(1);
    const deadline = sweeper.retryAt(scope.scopeId)!;
    expect(deadline).toBe(h.clock() + 4_000);
    const readsAtFailure = reads.get(scope.scopeId);

    // A burst of changes before the deadline reads nothing, counts nothing and moves nothing.
    for (let i = 0; i < 50; i++) {
      notify(scope.scopeId);
      if (i % 10 === 0) h.advance(500);
    }
    await settle();
    expect(reads.get(scope.scopeId)).toBe(readsAtFailure);
    expect(sweeper.failures(scope.scopeId)).toBe(1);
    expect(sweeper.retryAt(scope.scopeId)).toBe(deadline);
    expect(errors).toEqual([1]);

    // A healthy scope keeps progressing meanwhile, its burst coalesced into few reads.
    await h.service.send(ca, { to: [cb.participantId], body: "y", idempotencyKey: "k" });
    await h.service.claim(cb, { via: "tools" });
    const before = reads.get(otherScope.scopeId) ?? 0;
    for (let i = 0; i < 50; i++) notify(otherScope.scopeId);
    await settle();
    expect((reads.get(otherScope.scopeId) ?? 0) - before).toBeLessThanOrEqual(4);
    h.advance(1_000);
    expect(await sweeper.tick()).toBe(1);
    expect(
      Object.values((await inner.state(otherScope.scopeId)).messages)[0]!.deliveries[cb.participantId],
    ).toMatchObject({ state: "pending", redelivery: true });
    expect(reads.get(scope.scopeId)).toBe(readsAtFailure);

    // At the deadline the timer's retry is the read; it fails again and backs off once.
    h.set(deadline);
    expect(await sweeper.tick()).toBe(0);
    expect(sweeper.failures(scope.scopeId)).toBe(2);
    expect(sweeper.retryAt(scope.scopeId)).toBe(deadline + 8_000);
    const readsAtRetry = reads.get(scope.scopeId)!;
    expect(readsAtRetry).toBeGreaterThan(readsAtFailure!);
    for (let i = 0; i < 20; i++) notify(scope.scopeId);
    await settle();
    expect(reads.get(scope.scopeId)).toBe(readsAtRetry);
    expect(sweeper.retryAt(scope.scopeId)).toBe(deadline + 8_000);

    // Healed: the next retry sweeps the lapsed claim, and notifications are read again.
    broken = false;
    h.set(deadline + 8_000);
    expect(await sweeper.tick()).toBe(1);
    expect(sweeper.failures(scope.scopeId)).toBe(0);
    expect(sweeper.retryAt(scope.scopeId)).toBeUndefined();
    notify(scope.scopeId);
    await settle();
    expect(reads.get(scope.scopeId)).toBeGreaterThan(readsAtRetry + 1);
    await sweeper.stop();
  });
});

describe("contention", () => {
  it("admits concurrent senders once each, with gap-free per-recipient order", async () => {
    const dir = await tempStore();
    const h = harness(new JsonlMailboxJournal(dir));
    const target = await h.join("lead");
    const senders = [];
    for (const name of ["api", "web", "db", "docs"]) senders.push(await h.join(name));
    await Promise.all(
      senders.flatMap((sender, i) =>
        Array.from({ length: 6 }, (_, j) =>
          h.service.send(sender, { to: [target.participantId], body: `${i}-${j}`, idempotencyKey: `k${j}` }),
        ),
      ),
    );
    const state = await new JsonlMailboxJournal(dir).state(scope.scopeId);
    const seqs = Object.values(state.messages)
      .map((m) => m.deliveries[target.participantId]!.seq)
      .sort((x, y) => x - y);
    expect(seqs).toEqual(Array.from({ length: 24 }, (_, i) => i));
    // Every message is handed over once.
    const bodies: string[] = [];
    for (;;) {
      const batch = await h.service.claim(target, { via: "tools" });
      if (!batch.claimId) break;
      bodies.push(...batch.messages.map((m) => m.body));
      await h.service.confirm(target, batch.claimId);
    }
    expect(bodies).toHaveLength(24);
    for (const i of [0, 1, 2, 3]) {
      const mine = bodies.filter((body) => body.startsWith(`${i}-`));
      expect(mine).toHaveLength(6);
    }
  });

  it("keeps two processes' writers to one store consistent", async () => {
    const dir = await tempStore();
    const one = harness(new JsonlMailboxJournal(dir));
    const two = harness(new JsonlMailboxJournal(dir));
    const a = await one.join("api");
    const b = await two.join("web");
    expect((await one.join("web")).participantId).toBe(b.participantId);
    const sends = await Promise.all(
      Array.from({ length: 10 }, (_, i) =>
        (i % 2 ? one : two).service.send(a, { to: [b.participantId], body: `m${i}`, idempotencyKey: `k${i % 5}` }),
      ).map((p) => p.catch((error: OrreryError) => error.code)),
    );
    // The same key from either process is one message: five admitted, five replays (or a
    // conflict, never a second message), whichever process wrote first.
    const ids = new Set(sends.flatMap((s) => (typeof s === "object" ? [s.messageId] : [])));
    expect((await one.service.messages(scope.scopeId)).items.length).toBe(ids.size);
    expect(ids.size).toBe(5);
  });

  it("lets exactly one of cancel and delivery win", async () => {
    for (let round = 0; round < 20; round++) {
      const h = harness(new InMemoryMailboxJournal());
      const a = await h.join("api");
      const b = await h.join("web");
      const { messageId } = await h.service.send(a, { to: [b.participantId], body: "race", idempotencyKey: "k" });
      const deliver = (async () => {
        const batch = await h.service.claim(b, { via: "tools" });
        if (!batch.claimId) return "nothing";
        await h.service.confirm(b, batch.claimId);
        return "received";
      })().catch((error: OrreryError) => error.code);
      const cancel = h.service
        .cancel(scope.scopeId, messageId, { kind: "sender", caller: a })
        .then(() => "cancelled")
        .catch((error: OrreryError) => error.code);
      const [delivered, cancelled] = await Promise.all([deliver, cancel]);
      const final = (await h.service.message(scope.scopeId, messageId))!.deliveries[b.participantId]!.state;
      if (final === "received") expect([delivered, cancelled]).toEqual(["received", "PEER_STATE"]);
      else {
        expect(final).toBe("cancelled");
        expect(cancelled).toBe("cancelled");
        expect(["nothing", "PEER_STALE"]).toContain(delivered);
      }
    }
  });

  it("refuses a process whose lease was taken mid-delivery, and the new owner redelivers", async () => {
    const dir = await tempStore();
    let leased = true;
    const old = harness(new JsonlMailboxJournal(dir), {
      guard: () => {
        if (!leased) throw new OrreryError("RUN_LEASED", "ownership of the run was lost");
      },
    });
    const a = await old.join("api");
    const b = await old.join("web");
    await old.service.send(a, { to: [b.participantId], body: "handed over", idempotencyKey: "k" });
    const batch = await old.service.claim(b, { via: "tools" });
    leased = false; // Another process took the run's lease.
    await expect(old.service.confirm(b, batch.claimId!)).rejects.toMatchObject({ code: "RUN_LEASED" });
    const journal = new JsonlMailboxJournal(dir);
    const fresh = harness(journal);
    const next = await fresh.service.advanceGeneration({
      scopeId: scope.scopeId,
      participantId: b.participantId,
      attempt: { stepRunId: "step_web", sessionId: "sess_new" },
      deliveryMode: "tools",
    });
    await expect(old.service.claim(b, { via: "tools" })).rejects.toMatchObject({ code: "PEER_STALE" });
    const again = await fresh.service.claim({ ...b, generation: next.generation }, { via: "tools" });
    expect(again.messages).toMatchObject([{ body: "handed over", redelivery: true }]);
  });
});

describe("revocation", () => {
  it("closes a participant whose owner lost peers.use at its next operation, and audits it", async () => {
    let allowed = true;
    const audit: PeerAuditFact[] = [];
    const lifecycle: unknown[] = [];
    const h = harness(new InMemoryMailboxJournal(), {
      authorize: async () => {
        if (!allowed) throw new Error("revoked");
      },
      audit: (fact) => audit.push(fact),
      onLifecycle: (event) => lifecycle.push(event),
    });
    const a = await h.join("api");
    const b = await h.join("web");
    const { messageId } = await h.service.send(a, { to: [b.participantId], body: "queued", idempotencyKey: "k" });
    allowed = false;
    await expect(h.service.claim(b, { via: "tools" })).rejects.toMatchObject({ code: "PEER_FORBIDDEN" });
    const [, web] = await h.service.participants(scope.scopeId);
    expect(web!.participant).toMatchObject({ state: "closed", closeReason: "revoked" });
    expect((await h.service.message(scope.scopeId, messageId))!.deliveries[b.participantId]).toMatchObject({
      state: "undeliverable",
      undeliverableReason: "revoked",
    });
    expect(audit.at(-1)).toMatchObject({ action: "revoked", participantId: b.participantId, principalId: "owner" });
    expect(lifecycle).toEqual([
      { kind: "closed", scopeId: scope.scopeId, participantId: b.participantId, generation: 1 },
    ]);
    // Granted again, it stays closed.
    allowed = true;
    await expect(h.service.claim(b, { via: "tools" })).rejects.toMatchObject({ code: "PEER_CLOSED" });
  });

  it("closes every open participant of an owner across scopes", async () => {
    const h = harness(new InMemoryMailboxJournal());
    await h.join("api");
    await h.join("web", { ownerPrincipalId: "someone-else" });
    const other: PeerScope = { kind: "run", scopeId: peerRunScopeId("run_OTHER"), rootRunId: "run_OTHER" };
    await h.service.register(registration("db", { scope: other }));
    expect(await h.service.revokeOwner("owner")).toBe(2);
    expect(await h.service.revokeOwner("owner")).toBe(0);
    const states = (await h.service.participants(scope.scopeId)).map((s) => [s.participant.label, s.participant.state]);
    expect(states).toEqual([
      ["api", "closed"],
      ["web", "registered"],
    ]);
  });
});
