// The feedback batcher (#452; experimental `feedback-triggers`, #1852): intake into lanes, the
// debounce, quotas, revalidation, immutable sealing and supersede, all on an injected clock; and
// two workers on one store, where only the current fence can write.
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  FakeClock,
  FeedbackBindingSchema,
  type FeedbackBatchEvent,
  type FeedbackBinding,
  type FeedbackEvent,
  type FeedbackLaneKey,
} from "@orrery/core";
import {
  FeedbackLaneStore,
  InMemoryDocumentStore,
  InMemoryFeedbackBindingStore,
  InMemoryLeaseStore,
  JsonFileDocumentStore,
  StoredFeedbackBatchSchema,
  StoredFeedbackLaneSchema,
} from "@orrery/store";
import {
  feedbackBatcherConsumer,
  FeedbackBatcher,
  supersedeFeedbackBatch,
  type FeedbackBatcherDeps,
  type FeedbackRevalidation,
} from "../src/triggers/batcher.js";

const digest = (c: string) => `sha256:${c.repeat(64)}`;
const SECOND = 1000;
const binding: FeedbackBinding = FeedbackBindingSchema.parse({
  v: 1,
  bindingId: "fb-1",
  revision: 4,
  provider: "github",
  repositoryId: 7001,
  repositoryName: "acme/widgets",
  workspaceId: "ws_1",
  state: "enabled",
  reviewers: [{ id: 5001, login: "reviewer-a" }],
  tokenAccountId: 6001,
  sourceSecret: "gh-read",
  publishSecret: "gh-write",
  workflowId: "address-feedback",
  agentId: "codex",
  verify: [["pnpm", "test"]],
  profileDigest: digest("d"),
  baseline: { maxPrNumber: 1, completedAt: "2026-12-10T00:00:00Z" },
});
const CONSUMER = feedbackBatcherConsumer(binding);
const keyOf = (prNumber: number): FeedbackLaneKey => ({ workspaceId: "ws_1", repositoryId: 7001, prNumber });

/** An in-memory intake journal with one consumer cursor per name. */
class FakeIntake {
  entries: { seq: number; event: FeedbackEvent }[] = [];
  cursors = new Map<string, number>();
  private n = 0;
  add(prNumber: number, patch: Partial<FeedbackEvent> = {}): FeedbackEvent {
    const seq = this.entries.length;
    const nativeId = 900000 + ++this.n;
    const event = {
      v: 1,
      eventId: `fev_${nativeId}`,
      source: { provider: "github", bindingId: "fb-1", repositoryId: 7001 },
      subject: { prNumber, prNodeId: `PR_${prNumber}` },
      kind: "review",
      nativeId,
      reviewState: "CHANGES_REQUESTED",
      actor: { id: 5001, login: "reviewer-a", type: "user" },
      observedAt: "2026-12-10T12:00:00Z",
      observationSeq: seq,
      headSha: "a".repeat(40),
      contentDigest: digest("b"),
      payloadRef: `feedback/${nativeId}`,
      state: "accepted",
      ...patch,
    } as FeedbackEvent;
    this.entries.push({ seq, event });
    return event;
  }
  async pending(_repo: number, consumer: string) {
    const after = this.cursors.get(consumer) ?? -1;
    return this.entries.filter((e) => e.seq > after);
  }
  async advance(_repo: number, consumer: string, seq: number) {
    this.cursors.set(consumer, seq);
  }
}

const batchEvents = (intake: FakeIntake, ids: readonly string[]): FeedbackBatchEvent[] =>
  ids.map((id) => {
    const { event } = intake.entries.find((e) => e.event.eventId === id)!;
    return { eventId: id, kind: event.kind, nativeId: event.nativeId, contentDigest: event.contentDigest };
  });

/** The bindings store, holding `binding` as the current binding. */
async function bindingsWith(...stored: FeedbackBinding[]) {
  const bindings = new InMemoryFeedbackBindingStore();
  for (const b of stored) {
    await bindings.create({ ...b, revision: 1 });
    for (let r = 1; r < b.revision; r++) await bindings.update(b.bindingId, r, (x) => x);
  }
  return bindings;
}

/** A lease on the dispatcher resource and the writer guard it gives. */
async function leased(leases: InMemoryLeaseStore, holder: string, fence: number, ttlMs = 24 * 3600 * SECOND) {
  const lease = await leases.acquire({ resource: "feedback-dispatch:ws_1", holder, ttlMs });
  return { fence, guard: <T>(write: () => Promise<T>) => leases.withOwnership(lease, write) };
}

async function setup(
  lanes = new FeedbackLaneStore(new InMemoryDocumentStore(), new InMemoryDocumentStore()),
  fence = 1,
  shared?: { leases: InMemoryLeaseStore; clock: FakeClock; holder: string; ttlMs?: number },
) {
  const clock = shared?.clock ?? new FakeClock(Date.parse("2026-12-10T12:00:00Z"));
  const leases = shared?.leases ?? new InMemoryLeaseStore(clock);
  const bindings = await bindingsWith(binding);
  const intake = new FakeIntake();
  const suspended: string[] = [];
  const state = {
    head: "a".repeat(40),
    revalidation: undefined as FeedbackRevalidation | undefined,
    profileCurrent: true,
  };
  const deps: FeedbackBatcherDeps = {
    lanes,
    intake,
    clock,
    bindings,
    writer: await leased(leases, shared?.holder ?? `worker-${fence}`, fence, shared?.ttlMs),
    revalidate: async (_b, _k, pending) =>
      state.revalidation ?? { eligible: true, headSha: state.head, events: batchEvents(intake, pending) },
    profileCurrent: async () => state.profileCurrent,
    suspend: async (_b, reason) => void suspended.push(reason),
  };
  return { batcher: new FeedbackBatcher(deps), lanes, clock, intake, state, suspended, deps, bindings, leases };
}

describe("FeedbackBatcher intake", () => {
  it("moves accepted events into their lanes once, and moves the cursor after", async () => {
    const { batcher, lanes, intake } = await setup();
    const a = intake.add(42);
    const b = intake.add(42);
    intake.add(42, { state: "suppressed", reason: "kind-unsupported", kind: "issue_comment", reviewState: undefined });
    const c = intake.add(43);
    expect(await batcher.intake(binding)).toHaveLength(2);
    expect(await lanes.get(keyOf(42))).toMatchObject({ state: "accumulating", pending: [a.eventId, b.eventId] });
    expect(await lanes.get(keyOf(43))).toMatchObject({ pending: [c.eventId] });
    expect(intake.cursors.get(CONSUMER)).toBe(3);
    // A crash before the cursor moved replays into lanes that already hold the events.
    intake.cursors.delete(CONSUMER);
    await batcher.intake(binding);
    expect(await lanes.get(keyOf(42))).toMatchObject({ generation: 0, pending: [a.eventId, b.eventId] });
  });

  it("ignores another binding's events", async () => {
    const { batcher, lanes, intake } = await setup();
    intake.add(42, { source: { provider: "github", bindingId: "fb-other", repositoryId: 7001 } });
    await batcher.intake(binding);
    expect(await lanes.get(keyOf(42))).toBeUndefined();
  });
});

describe("FeedbackBatcher sealing", () => {
  it("waits for the debounce: 60 s after the last event, at most 5 min after the first", async () => {
    const { batcher, clock, intake } = await setup();
    intake.add(42);
    await batcher.pass(binding);
    clock.advance(59 * SECOND);
    expect(await batcher.pass(binding)).toEqual([{ kind: "waiting" }]);
    clock.advance(SECOND);
    expect((await batcher.pass(binding))[0]).toMatchObject({ kind: "sealed" });

    // A steady trickle still seals at five minutes.
    const other = await setup();
    for (let i = 0; i < 10; i++) {
      other.intake.add(42);
      expect((await other.batcher.pass(binding))[0]?.kind).toBe("waiting");
      other.clock.advance(30 * SECOND);
    }
    expect((await other.batcher.pass(binding))[0]).toMatchObject({ kind: "sealed" });
  });

  it("seals an immutable batch against the head it revalidated, and names it on the lane", async () => {
    const { batcher, clock, intake, lanes, state } = await setup();
    const a = intake.add(42);
    const b = intake.add(42);
    await batcher.pass(binding);
    clock.advance(60 * SECOND);
    state.head = "c".repeat(40);
    const [outcome] = await batcher.pass(binding);
    if (outcome?.kind !== "sealed") throw new Error("expected a sealed batch");
    expect(outcome.batch).toMatchObject({
      lane: keyOf(42),
      sequence: 1,
      headSha: "c".repeat(40),
      bindingId: "fb-1",
      bindingRevision: 4,
      profileDigest: digest("d"),
      ruleVersion: 1,
      events: batchEvents(intake, [a.eventId, b.eventId]),
    });
    expect(await lanes.getBatch(outcome.batch.batchId)).toEqual(outcome.batch);
    expect(await lanes.get(keyOf(42))).toMatchObject({
      state: "sealed",
      activeBatchId: outcome.batch.batchId,
      lastSequence: 1,
      pending: [],
      rounds: 1,
      quota: { day: "2026-12-10", batches: 1 },
    });
    // Feedback during the run goes to the next batch.
    const c = intake.add(42);
    await batcher.pass(binding);
    expect(await lanes.get(keyOf(42))).toMatchObject({ state: "sealed", pending: [c.eventId] });
  });

  it("drops events gone at the provider, and empties a lane with none left", async () => {
    const { batcher, clock, intake, lanes, state } = await setup();
    intake.add(42);
    await batcher.pass(binding);
    clock.advance(60 * SECOND);
    state.revalidation = { eligible: true, headSha: state.head, events: [] };
    expect(await batcher.pass(binding)).toEqual([{ kind: "emptied" }]);
    expect(await lanes.get(keyOf(42))).toMatchObject({ state: "idle", pending: [] });
  });

  it("holds a lane whose pull request is no longer eligible, and seals once it is again", async () => {
    const { batcher, clock, intake, lanes, state } = await setup();
    intake.add(42);
    await batcher.pass(binding);
    clock.advance(60 * SECOND);
    state.revalidation = { eligible: false, reason: "pr-draft" };
    expect(await batcher.pass(binding)).toEqual([{ kind: "held", reason: "pr-draft" }]);
    expect(await lanes.get(keyOf(42))).toMatchObject({
      state: "held",
      reason: "pr-draft",
      pending: [expect.any(String)],
    });
    state.revalidation = undefined;
    expect((await batcher.pass(binding))[0]).toMatchObject({ kind: "sealed" });
  });

  it("suspends the binding instead of sealing when the profile changed", async () => {
    const { batcher, clock, intake, lanes, state, suspended } = await setup();
    intake.add(42);
    await batcher.pass(binding);
    clock.advance(60 * SECOND);
    state.profileCurrent = false;
    expect(await batcher.pass(binding)).toEqual([{ kind: "suspended" }]);
    expect(suspended).toEqual(["profile-changed"]);
    expect(await lanes.get(keyOf(42))).toMatchObject({ state: "accumulating" });
  });

  it("does nothing for a binding that is not enabled", async () => {
    const { batcher, intake, lanes } = await setup();
    intake.add(42);
    expect(await batcher.pass({ ...binding, state: "disabled" })).toEqual([]);
    expect(await lanes.get(keyOf(42))).toBeUndefined();
  });
});

describe("FeedbackBatcher quotas", () => {
  /** Seal one batch on `pr`, then finish it so the lane is idle again. */
  async function round(t: Awaited<ReturnType<typeof setup>>, pr: number) {
    t.intake.add(pr);
    await t.batcher.pass(binding);
    t.clock.advance(60 * SECOND);
    const outcomes = await t.batcher.pass(binding);
    const lane = (await t.lanes.get(keyOf(pr)))!;
    if (lane.state === "sealed") {
      const { activeBatchId: _a, ...rest } = lane;
      await t.lanes.write({ ...rest, state: "idle", generation: lane.generation + 1 }, lane.generation, { fence: 1 });
    }
    return outcomes;
  }

  it("holds a lane at the round limit until an enrolled reviewer approves", async () => {
    const t = await setup();
    for (let i = 0; i < 3; i++) expect((await round(t, 42))[0]).toMatchObject({ kind: "sealed" });
    expect(await round(t, 42)).toEqual([{ kind: "held", reason: "round-limit" }]);
    expect(await t.lanes.get(keyOf(42))).toMatchObject({ state: "held", reason: "round-limit", rounds: 3 });
    // An approval from someone else does nothing; from an enrolled reviewer it resets the rounds.
    t.intake.add(42, {
      state: "suppressed",
      reason: "review-state-unsupported",
      reviewState: "APPROVED",
      actor: { id: 1, login: "x", type: "user" },
    });
    await t.batcher.intake(binding);
    expect(await t.lanes.get(keyOf(42))).toMatchObject({ rounds: 3 });
    t.intake.add(42, { state: "suppressed", reason: "review-state-unsupported", reviewState: "APPROVED" });
    await t.batcher.intake(binding);
    expect(await t.lanes.get(keyOf(42))).toMatchObject({ state: "accumulating", rounds: 0 });
    expect((await t.batcher.pass(binding))[0]).toMatchObject({ kind: "sealed" });
  });

  it("holds a lane at six batches a day, and releases it the next day", async () => {
    const t = await setup();
    const limits = { ...binding.limits, rounds: 100 };
    const many = { ...binding, limits };
    for (let i = 0; i < 6; i++) {
      t.intake.add(42);
      await t.batcher.pass(many);
      t.clock.advance(60 * SECOND);
      expect((await t.batcher.pass(many))[0]).toMatchObject({ kind: "sealed" });
      const lane = (await t.lanes.get(keyOf(42)))!;
      const { activeBatchId: _a, ...rest } = lane;
      await t.lanes.write({ ...rest, state: "idle", generation: lane.generation + 1 }, lane.generation, { fence: 1 });
    }
    t.intake.add(42);
    await t.batcher.pass(many);
    t.clock.advance(60 * SECOND);
    expect(await t.batcher.pass(many)).toEqual([{ kind: "held", reason: "daily-batch-limit" }]);
    t.clock.advance(12 * 60 * 60 * SECOND);
    expect((await t.batcher.pass(many))[0]).toMatchObject({ kind: "sealed", batch: { sequence: 7 } });
    expect(await t.lanes.get(keyOf(42))).toMatchObject({ quota: { day: "2026-12-11", batches: 1 } });
  });

  it("holds a third pull request while two batches are active in the repository", async () => {
    const t = await setup();
    for (const pr of [41, 42, 43]) t.intake.add(pr);
    await t.batcher.pass(binding);
    t.clock.advance(60 * SECOND);
    const outcomes = await t.batcher.pass(binding);
    expect(outcomes.filter((o) => o.kind === "sealed")).toHaveLength(2);
    expect(outcomes.filter((o) => o.kind === "held")).toEqual([{ kind: "held", reason: "repository-run-limit" }]);
    // One finishes; the held lane seals on the next pass.
    const done = (await t.lanes.list()).find((l) => l.state === "sealed")!;
    const { activeBatchId: _a, ...rest } = done;
    await t.lanes.write({ ...rest, state: "idle", generation: done.generation + 1 }, done.generation, { fence: 1 });
    expect((await t.batcher.pass(binding)).filter((o) => o.kind === "sealed")).toHaveLength(1);
  });
});

describe("supersedeFeedbackBatch", () => {
  it("returns the batch's events ahead of newer ones, and does not count the round", async () => {
    const t = await setup();
    const a = t.intake.add(42);
    await t.batcher.pass(binding);
    t.clock.advance(60 * SECOND);
    const [outcome] = await t.batcher.pass(binding);
    if (outcome?.kind !== "sealed") throw new Error("expected a sealed batch");
    const b = t.intake.add(42);
    await t.batcher.intake(binding);
    const lane = (await t.lanes.get(keyOf(42)))!;
    const next = supersedeFeedbackBatch(lane, outcome.batch, t.clock.isoNow());
    expect(next).toMatchObject({ state: "accumulating", pending: [a.eventId, b.eventId], rounds: 0 });
    expect(next.activeBatchId).toBeUndefined();
    expect(next.quota.batches).toBe(0);
    expect(() => supersedeFeedbackBatch({ ...lane, state: "running" }, outcome.batch, t.clock.isoNow())).toThrow();
  });
});

describe("two workers on one store", () => {
  let dir: string;
  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "orrery-feedback-batcher-"));
  });
  afterEach(async () => {
    await rm(dir, { recursive: true, force: true });
  });
  const fileLanes = () =>
    new FeedbackLaneStore(
      new JsonFileDocumentStore(join(dir, "lanes.json"), StoredFeedbackLaneSchema),
      new JsonFileDocumentStore(join(dir, "batches.json"), StoredFeedbackBatchSchema),
    );

  it("seals a lane once when both try at the same moment", async () => {
    const a = await setup(fileLanes(), 1);
    const b = await setup(fileLanes(), 1);
    b.intake.entries = a.intake.entries;
    a.intake.add(42);
    await a.batcher.pass(binding);
    a.clock.advance(60 * SECOND);
    b.clock.advance(60 * SECOND);
    const results = await Promise.allSettled([a.batcher.seal(binding, keyOf(42)), b.batcher.seal(binding, keyOf(42))]);
    const sealed = results.filter((r) => r.status === "fulfilled" && r.value.kind === "sealed");
    expect(sealed).toHaveLength(1);
    expect(results.find((r) => r.status === "rejected")).toMatchObject({ reason: { code: "REVISION_STALE" } });
    expect(await fileLanes().get(keyOf(42))).toMatchObject({ state: "sealed", lastSequence: 1 });
  });

  it("refuses the stale fence once the new holder has written the lane", async () => {
    const stale = await setup(fileLanes(), 1);
    const current = await setup(fileLanes(), 2);
    current.intake.entries = stale.intake.entries;
    stale.intake.add(42);
    await stale.batcher.intake(binding);
    // The lease moves: the new holder writes the lane under fence 2.
    stale.intake.add(42);
    current.intake.cursors.set(CONSUMER, 0);
    await current.batcher.intake(binding);
    stale.clock.advance(60 * SECOND);
    await expect(stale.batcher.seal(binding, keyOf(42))).rejects.toMatchObject({
      code: "REVISION_STALE",
      details: { reason: "fenced" },
    });
    expect(await fileLanes().get(keyOf(42))).toMatchObject({ state: "accumulating", fence: 2 });
  });
});

describe("FeedbackBatcher cursor fencing", () => {
  it("does not move the cursor when the lease is lost after the lanes are written", async () => {
    const clock = new FakeClock(Date.parse("2026-12-10T12:00:00Z"));
    const leases = new InMemoryLeaseStore(clock);
    const lanes = new FeedbackLaneStore(new InMemoryDocumentStore(), new InMemoryDocumentStore());
    const stale = await setup(lanes, 1, { leases, clock, holder: "worker-a", ttlMs: 30 * SECOND });
    const a = stale.intake.add(42);
    // The lease lapses and another worker takes it right after the stale worker's lane write.
    const write = lanes.write.bind(lanes);
    let taken = false;
    lanes.write = async (...args) => {
      const written = await write(...args);
      if (!taken) {
        taken = true;
        clock.advance(31 * SECOND);
        await leases.acquire({ resource: "feedback-dispatch:ws_1", holder: "worker-b", ttlMs: 30 * SECOND });
      }
      return written;
    };
    await expect(stale.batcher.intake(binding)).rejects.toMatchObject({ code: "RUN_LEASED" });
    expect(stale.intake.cursors.get(CONSUMER)).toBeUndefined();
    // The lane holds the event once; the new holder replays from the unmoved cursor.
    lanes.write = write;
    const current = await setup(lanes, 2, { leases, clock, holder: "worker-b", ttlMs: 30 * SECOND });
    current.intake.entries = stale.intake.entries;
    await current.batcher.intake(binding);
    expect(current.intake.cursors.get(CONSUMER)).toBe(0);
    expect(await lanes.get(keyOf(42))).toMatchObject({ pending: [a.eventId] });
  });

  it("does not move the cursor when the binding changed while the lanes were written", async () => {
    const t = await setup();
    t.intake.add(42);
    const get = t.bindings.get.bind(t.bindings);
    let reads = 0;
    t.bindings.get = async (id) => {
      const read = await get(id);
      // The second read, just before the cursor moves, sees the binding at a new revision.
      if (++reads === 2) await t.bindings.update(id, read!.revision, (b) => ({ ...b, state: "disabled" }));
      return get(id);
    };
    await expect(t.batcher.intake(binding)).rejects.toMatchObject({
      code: "REVISION_STALE",
      details: { reason: "binding-not-current" },
    });
    expect(t.intake.cursors.get(CONSUMER)).toBeUndefined();
    // Nothing is read for a binding that is no longer current.
    expect(await t.batcher.intake(binding)).toEqual([]);
  });

  it("keeps one cursor per workspace and binding, so a re-enrolled repository misses nothing", async () => {
    const t = await setup();
    const old = t.intake.add(42);
    // An observation for the binding that re-enrolls the repository, interleaved before it is current.
    const next = t.intake.add(42, { source: { provider: "github", bindingId: "fb-2", repositoryId: 7001 } });
    await t.batcher.intake(binding);
    expect(t.intake.cursors.get(CONSUMER)).toBe(1);
    expect(await t.lanes.get(keyOf(42))).toMatchObject({ pending: [old.eventId] });

    // Unenrolled and enrolled again as fb-2: its batcher reads from its own cursor, from the start.
    const reEnrolled = FeedbackBindingSchema.parse({ ...binding, bindingId: "fb-2", revision: 1 });
    const again = await setup(t.lanes);
    again.intake.entries = t.intake.entries;
    again.deps.bindings = await bindingsWith(reEnrolled);
    const batcher = new FeedbackBatcher(again.deps);
    await batcher.intake(reEnrolled);
    expect(feedbackBatcherConsumer(reEnrolled)).not.toBe(CONSUMER);
    expect(again.intake.cursors.get(feedbackBatcherConsumer(reEnrolled))).toBe(1);
    expect((await t.lanes.get(keyOf(42)))!.pending).toContain(next.eventId);
    // Another workspace's binding of the same id has its own cursor too.
    expect(feedbackBatcherConsumer({ ...binding, workspaceId: "ws_2" })).not.toBe(CONSUMER);
  });

  it("refuses to consume without a lease guard", async () => {
    const t = await setup();
    t.intake.add(42);
    const unguarded = new FeedbackBatcher({ ...t.deps, writer: { fence: 1 } });
    await expect(unguarded.intake(binding)).rejects.toThrow(/lease guard/);
    expect(t.intake.cursors.size).toBe(0);
  });
});
