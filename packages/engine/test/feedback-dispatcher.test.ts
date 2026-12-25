// The feedback dispatcher (#452; experimental `feedback-triggers`, #1852): the intent is stored
// before admission is asked, a lost answer replays the same key and command, one of two
// dispatchers makes the call, a changed command under the key is a conflict and no run, and a
// moved head or a revoked principal stops the batch.
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  FakeClock,
  FeedbackBindingSchema,
  type FeedbackBatch,
  type FeedbackBinding,
  type FeedbackDispatchIntent,
  type FeedbackLane,
} from "@orrery/core";
import {
  feedbackBatchId,
  FeedbackLaneStore,
  InMemoryDocumentStore,
  InMemoryFeedbackBindingStore,
  InMemoryLeaseStore,
  JsonFileDocumentStore,
  StoredFeedbackBatchSchema,
  StoredFeedbackIntentSchema,
  StoredFeedbackLaneSchema,
} from "@orrery/store";
import {
  feedbackIdempotencyKey,
  FeedbackDispatcher,
  type FeedbackAdmissionAnswer,
  type FeedbackDispatcherDeps,
  type FeedbackPullRequestNow,
} from "../src/triggers/dispatcher.js";

const digest = (c: string) => `sha256:${c.repeat(64)}`;
const head = "a".repeat(40);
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
  principal: { id: "feedback-trigger.fb-1", credentialId: "cred_1" },
});
const key = { workspaceId: "ws_1", repositoryId: 7001, prNumber: 42 };
const at = "2026-12-10T12:00:00.000Z";
const content = {
  lane: key,
  sequence: 1,
  headSha: head,
  bindingId: "fb-1",
  bindingRevision: 4,
  profileDigest: digest("d"),
  ruleVersion: 1,
  events: [{ eventId: "fev_1", kind: "review" as const, nativeId: 1, contentDigest: digest("b") }],
};
const batch: FeedbackBatch = { v: 1, batchId: feedbackBatchId(content), ...content, sealedAt: at };
const sealed: FeedbackLane = {
  v: 1,
  key,
  generation: 0,
  fence: 1,
  state: "sealed",
  activeBatchId: batch.batchId,
  lastSequence: 1,
  pending: [],
  rounds: 1,
  quota: { day: "2026-12-10", batches: 1 },
  updatedAt: at,
};

/**
 * In-process admission as the retry claims behave: one admission per key, the same command
 * replays it, another command under the key is `RETRY_CONFLICT`.
 */
class FakeAdmission {
  claims = new Map<string, { command: string; answer: FeedbackAdmissionAnswer }>();
  runs: string[] = [];
  calls: FeedbackDispatchIntent[] = [];
  /** Throw after admitting, as a lost response. */
  loseNext = false;
  next: FeedbackAdmissionAnswer | undefined;
  lookups = 0;
  /** Read only: what is claimed under the key. */
  async lookup(_binding: FeedbackBinding, intent: FeedbackDispatchIntent) {
    this.lookups++;
    return this.claims.get(intent.idempotencyKey)?.answer ?? { kind: "absent" as const };
  }
  async admit(_binding: FeedbackBinding, intent: FeedbackDispatchIntent): Promise<FeedbackAdmissionAnswer> {
    this.calls.push(structuredClone(intent));
    const command = JSON.stringify(intent.command);
    const claimed = this.claims.get(intent.idempotencyKey);
    if (claimed) {
      if (claimed.command !== command) return { kind: "refused", reason: "retry-conflict" };
      return claimed.answer;
    }
    let answer = this.next;
    this.next = undefined;
    if (!answer) {
      const n = this.claims.size + 1;
      answer = { kind: "accepted", operationId: `op_${n}`, admissionId: `adm_${n}`, runId: `run_${n}` };
      this.runs.push(answer.runId);
    }
    if (answer.kind !== "refused" || answer.reason !== "principal-revoked")
      this.claims.set(intent.idempotencyKey, { command, answer });
    if (this.loseNext) {
      this.loseNext = false;
      throw new Error("connection lost");
    }
    return answer;
  }
}

/** A bindings store holding `stored` at its revision. */
async function bindingsWith(stored: FeedbackBinding) {
  const bindings = new InMemoryFeedbackBindingStore();
  await bindings.create({ ...stored, revision: 1 });
  for (let r = 1; r < stored.revision; r++) await bindings.update(stored.bindingId, r, (x) => x);
  return bindings;
}

async function setup(
  lanes = new FeedbackLaneStore(new InMemoryDocumentStore(), new InMemoryDocumentStore(), new InMemoryDocumentStore()),
  options: { leases?: InMemoryLeaseStore; holder?: string; fence?: number } = {},
) {
  const clock = new FakeClock(Date.parse("2026-12-10T12:01:00Z"));
  const leases = options.leases ?? new InMemoryLeaseStore(clock);
  const lease = await leases.acquire({
    resource: "feedback-dispatch:ws_1",
    holder: options.holder ?? "dispatcher-a",
    ttlMs: 600_000,
  });
  const fence = options.fence ?? 1;
  const admission = new FakeAdmission();
  const suspended: string[] = [];
  const bindings = await bindingsWith(binding);
  const state = {
    pr: { eligible: true, headSha: head, headBranch: "feature/x" } as FeedbackPullRequestNow,
    principal: true,
    profile: true,
    revision: "rev-1" as string | undefined,
  };
  const deps: FeedbackDispatcherDeps = {
    lanes,
    clock,
    bindings,
    writer: { fence, guard: (write) => leases.withOwnership(lease, write) },
    pullRequest: async () => state.pr,
    principalCurrent: async () => state.principal,
    profileCurrent: async () => state.profile,
    workflowRevision: async () => state.revision,
    suspend: async (_b, reason) => void suspended.push(reason),
    lookup: (b, intent) => admission.lookup(b, intent),
    admit: (b, intent) => admission.admit(b, intent),
  };
  const seal = async () => {
    await lanes.putBatch(batch, { fence: 1 });
    await lanes.write(sealed, null, { fence: 1 });
  };
  return {
    dispatcher: new FeedbackDispatcher(deps),
    deps,
    lanes,
    clock,
    admission,
    suspended,
    state,
    seal,
    bindings,
    leases,
  };
}

describe("FeedbackDispatcher", () => {
  it("stores the intent before asking, then records the receipt and runs", async () => {
    const t = await setup();
    await t.seal();
    let storedFirst: FeedbackDispatchIntent | undefined;
    let laneFirst: FeedbackLane | undefined;
    t.deps.admit = async (b, intent) => {
      storedFirst = await t.lanes.getIntent(batch.batchId);
      laneFirst = await t.lanes.get(key);
      return t.admission.admit(b, intent);
    };
    const dispatcher = new FeedbackDispatcher(t.deps);
    expect(await dispatcher.dispatch(binding, key)).toEqual({
      kind: "running",
      batchId: batch.batchId,
      operationId: "op_1",
      runId: "run_1",
    });
    expect(storedFirst).toEqual({
      v: 1,
      batchId: batch.batchId,
      lane: key,
      idempotencyKey: feedbackIdempotencyKey(batch.batchId),
      principalId: "feedback-trigger.fb-1",
      command: {
        workflowId: "address-feedback",
        expectedWorkflowRevision: "rev-1",
        gitRef: "refs/heads/feature/x",
        expectedGitRefObject: head,
        // Only the batch id and provider ids: no text, paths, commands or secret names.
        vars: { batchId: batch.batchId, repositoryId: 7001, prNumber: 42 },
      },
      createdAt: "2026-12-10T12:01:00.000Z",
    });
    expect(laneFirst).toMatchObject({ state: "dispatched", generation: 1 });
    expect((await t.lanes.getIntent(batch.batchId))?.receipt).toEqual({
      operationId: "op_1",
      admissionId: "adm_1",
      runId: "run_1",
    });
    expect(await t.lanes.get(key)).toMatchObject({ state: "running", activeBatchId: batch.batchId, generation: 2 });
    // A running lane is not dispatched again.
    expect(await t.dispatcher.dispatch(binding, key)).toEqual({ kind: "waiting" });
    expect(t.admission.runs).toEqual(["run_1"]);
  });

  it("reconciles a lost answer by looking the key up, and gets the original admission", async () => {
    const t = await setup();
    await t.seal();
    t.admission.loseNext = true;
    expect(await t.dispatcher.dispatch(binding, key)).toEqual({ kind: "pending", batchId: batch.batchId });
    expect(await t.lanes.get(key)).toMatchObject({ state: "dispatched" });
    // Meanwhile the workflow revision changed: the replay still sends the stored command.
    t.state.revision = "rev-2";
    t.clock.advance(30_000);
    // The next pass looks the key up, read only, and records the original admission: no new ask.
    expect(await t.dispatcher.pass(binding)).toEqual([
      { kind: "running", batchId: batch.batchId, operationId: "op_1", runId: "run_1" },
    ]);
    expect(t.admission.lookups).toBe(1);
    expect(t.admission.calls).toHaveLength(1);
    expect(t.admission.runs).toEqual(["run_1"]);
  });

  it("hands a claim it finds still in progress to the recovery sweep, and asks nothing", async () => {
    const t = await setup();
    await t.seal();
    t.admission.loseNext = true;
    await t.dispatcher.dispatch(binding, key);
    // The process admitting under the key died after it claimed the key and before it answered.
    t.admission.claims.set(feedbackIdempotencyKey(batch.batchId), {
      command: "",
      answer: { kind: "pending", operationId: "op_1" },
    });
    expect(await t.dispatcher.dispatch(binding, key)).toEqual({
      kind: "uncertain",
      batchId: batch.batchId,
      reason: "admission-uncertain",
    });
    expect(await t.lanes.get(key)).toMatchObject({ state: "uncertain", reason: "admission-uncertain" });
    expect((await t.lanes.getIntent(batch.batchId))?.receipt).toEqual({ operationId: "op_1" });
    expect(t.admission.calls).toHaveLength(1);
    // The sweep reconciles it; the dispatcher leaves an uncertain lane alone.
    expect(await t.dispatcher.dispatch(binding, key)).toEqual({ kind: "waiting" });
  });

  it("uses an intent stored before a crash, not a rebuilt one", async () => {
    const t = await setup();
    await t.seal();
    const before = {
      v: 1 as const,
      batchId: batch.batchId,
      lane: key,
      idempotencyKey: feedbackIdempotencyKey(batch.batchId),
      principalId: "feedback-trigger.fb-1",
      command: {
        workflowId: "address-feedback",
        expectedWorkflowRevision: "rev-1",
        gitRef: "refs/heads/feature/x",
        expectedGitRefObject: head,
        vars: { batchId: batch.batchId, repositoryId: 7001, prNumber: 42 },
      },
      createdAt: at,
    };
    await t.lanes.putIntent(before, { fence: 1 });
    await t.dispatcher.dispatch(binding, key);
    expect(t.admission.calls).toEqual([before]);
  });

  it("refuses a different command under a stored intent: a conflict, nothing asked", async () => {
    const t = await setup();
    await t.seal();
    await t.dispatcher.dispatch(binding, key);
    // Another daemon build would compute another revision for the same batch.
    t.state.revision = "rev-2";
    const lane = (await t.lanes.get(key))!;
    await t.lanes.write({ ...lane, state: "sealed", generation: lane.generation + 1 }, lane.generation, { fence: 1 });
    await expect(t.dispatcher.dispatch(binding, key)).rejects.toMatchObject({ code: "RETRY_CONFLICT" });
    expect(t.admission.calls).toHaveLength(1);
  });

  it("holds the lane when the key already holds another command: no run", async () => {
    const t = await setup();
    await t.seal();
    t.admission.claims.set(feedbackIdempotencyKey(batch.batchId), {
      command: "{}",
      answer: { kind: "accepted", operationId: "op_x", admissionId: "adm_x", runId: "run_x" },
    });
    expect(await t.dispatcher.dispatch(binding, key)).toEqual({
      kind: "held",
      batchId: batch.batchId,
      reason: "retry-conflict",
    });
    expect(await t.lanes.get(key)).toMatchObject({
      state: "held",
      reason: "retry-conflict",
      activeBatchId: batch.batchId,
    });
    expect(t.admission.runs).toEqual([]);
  });

  it("supersedes the batch when the head moved before the call, or admission found it moved", async () => {
    const t = await setup();
    await t.seal();
    t.state.pr = { eligible: true, headSha: "c".repeat(40), headBranch: "feature/x" };
    expect(await t.dispatcher.dispatch(binding, key)).toEqual({
      kind: "superseded",
      batchId: batch.batchId,
      reason: "head-moved",
    });
    expect(await t.lanes.get(key)).toMatchObject({ state: "accumulating", pending: ["fev_1"], rounds: 0 });
    expect(t.admission.calls).toEqual([]);
    expect(await t.lanes.getIntent(batch.batchId)).toBeUndefined();

    const u = await setup();
    await u.seal();
    u.admission.next = { kind: "refused", reason: "head-moved", operationId: "op_1", admissionId: "adm_1" };
    expect(await u.dispatcher.dispatch(binding, key)).toMatchObject({ kind: "superseded", reason: "head-moved" });
    expect(await u.lanes.get(key)).toMatchObject({ state: "accumulating", pending: ["fev_1"] });
    expect((await u.lanes.getIntent(batch.batchId))?.receipt).toEqual({ operationId: "op_1", admissionId: "adm_1" });
  });

  it("holds the lane with the router's reason when the pull request is no longer eligible", async () => {
    const t = await setup();
    await t.seal();
    t.state.pr = { eligible: false, reason: "pr-draft" };
    expect(await t.dispatcher.dispatch(binding, key)).toMatchObject({ kind: "superseded", reason: "pr-draft" });
    expect(await t.lanes.get(key)).toMatchObject({ state: "held", reason: "pr-draft", pending: ["fev_1"] });
    expect((await t.lanes.get(key))?.activeBatchId).toBeUndefined();
  });

  it("supersedes a batch sealed under another binding revision", async () => {
    const t = await setup();
    await t.seal();
    await t.bindings.update("fb-1", 4, (b) => b);
    expect(await t.dispatcher.dispatch(binding, key)).toMatchObject({
      kind: "superseded",
      reason: "binding-not-current",
    });
    expect(t.admission.calls).toEqual([]);
  });

  it("suspends the binding when its principal or profile is not current, and asks nothing", async () => {
    for (const [field, reason] of [
      ["principal", "principal-revoked"],
      ["profile", "profile-changed"],
    ] as const) {
      const t = await setup();
      await t.seal();
      t.state[field] = false;
      expect(await t.dispatcher.dispatch(binding, key)).toEqual({ kind: "suspended", reason });
      expect(t.suspended).toEqual([reason]);
      expect(await t.lanes.get(key)).toMatchObject({ state: "sealed", generation: 0 });
      expect(t.admission.calls).toEqual([]);
    }
    const t = await setup();
    await t.seal();
    await t.bindings.update("fb-1", 4, ({ principal: _p, ...unprincipled }) => unprincipled);
    expect(await t.dispatcher.dispatch(binding, key)).toEqual({ kind: "suspended", reason: "principal-revoked" });
  });

  it("leaves the lane uncertain when the principal was revoked between the check and the call", async () => {
    const t = await setup();
    await t.seal();
    t.admission.next = { kind: "refused", reason: "principal-revoked" };
    expect(await t.dispatcher.dispatch(binding, key)).toMatchObject({ kind: "uncertain", reason: "principal-revoked" });
    expect(t.suspended).toEqual(["principal-revoked"]);
    expect(await t.lanes.get(key)).toMatchObject({ state: "uncertain", activeBatchId: batch.batchId });
  });

  it("leaves an admission that needs reconciling uncertain, occupied, for the sweep", async () => {
    const t = await setup();
    await t.seal();
    t.admission.next = { kind: "reconcile", operationId: "op_1", admissionId: "adm_1", runId: "run_1" };
    expect(await t.dispatcher.dispatch(binding, key)).toMatchObject({
      kind: "uncertain",
      reason: "admission-uncertain",
    });
    expect(await t.lanes.get(key)).toMatchObject({ state: "uncertain", reason: "admission-uncertain" });
    expect(await t.dispatcher.pass(binding)).toEqual([]);
    expect(t.admission.calls).toHaveLength(1);
  });

  it("does not replay a dispatched lane of a disabled binding", async () => {
    const t = await setup();
    await t.seal();
    t.admission.loseNext = true;
    await t.dispatcher.dispatch(binding, key);
    // The lost admission never claimed the key here.
    t.admission.claims.clear();
    await t.bindings.update("fb-1", 4, (b) => ({ ...b, state: "disabled" }));
    expect(await t.dispatcher.dispatch(binding, key)).toEqual({ kind: "waiting" });
    expect(t.admission.lookups).toBe(1);
    expect(t.admission.calls).toHaveLength(1);
  });

  describe("a dispatched lane is reconciled, not admitted on its stored intent alone", () => {
    /** A lane dispatched whose call left nothing under the key. */
    async function dispatchedUnclaimed() {
      const t = await setup();
      await t.seal();
      t.deps.admit = () => Promise.reject(new Error("connection lost before the call"));
      await new FeedbackDispatcher(t.deps).dispatch(binding, key);
      t.deps.admit = (b, intent) => t.admission.admit(b, intent);
      expect(await t.lanes.get(key)).toMatchObject({ state: "dispatched" });
      return t;
    }

    it("re-gates a new admission: a changed profile suspends and asks nothing", async () => {
      const t = await dispatchedUnclaimed();
      t.state.profile = false;
      expect(await new FeedbackDispatcher(t.deps).dispatch(binding, key)).toEqual({
        kind: "suspended",
        reason: "profile-changed",
      });
      expect(t.admission.calls).toEqual([]);
    });

    it("supersedes when the stored intent no longer matches what would be built now", async () => {
      const t = await dispatchedUnclaimed();
      t.state.revision = "rev-2";
      expect(await new FeedbackDispatcher(t.deps).dispatch(binding, key)).toMatchObject({
        kind: "superseded",
        reason: "binding-not-current",
      });
      expect(t.admission.calls).toEqual([]);
      expect(await t.lanes.get(key)).toMatchObject({ state: "accumulating", pending: ["fev_1"] });
    });

    it("supersedes after a pause and resume (a new binding revision), asking nothing", async () => {
      const t = await dispatchedUnclaimed();
      await t.bindings.update("fb-1", 4, (b) => ({ ...b, state: "disabled" }));
      expect(await new FeedbackDispatcher(t.deps).dispatch(binding, key)).toEqual({ kind: "waiting" });
      await t.bindings.update("fb-1", 5, (b) => ({ ...b, state: "enabled" }));
      expect(await new FeedbackDispatcher(t.deps).dispatch(binding, key)).toMatchObject({
        kind: "superseded",
        reason: "binding-not-current",
      });
      expect(t.admission.calls).toEqual([]);
    });

    it("admits again, with the stored intent, only when every check still holds", async () => {
      const t = await dispatchedUnclaimed();
      expect(await new FeedbackDispatcher(t.deps).dispatch(binding, key)).toMatchObject({ kind: "running" });
      expect(t.admission.calls).toHaveLength(1);
      expect(t.admission.calls[0]).toMatchObject({
        idempotencyKey: feedbackIdempotencyKey(batch.batchId),
        command: { expectedWorkflowRevision: "rev-1" },
      });
    });
  });

  describe("the effect boundary between the durable intent and the call", () => {
    /** Run `between` right after the lane is written `dispatched`, before the call. */
    async function withBetween(between: (t: Awaited<ReturnType<typeof setup>>) => Promise<void>) {
      const t = await setup();
      await t.seal();
      const write = t.lanes.write.bind(t.lanes);
      t.lanes.write = async (lane, expected, writer) => {
        const written = await write(lane, expected, writer);
        if (lane.state === "dispatched") await between(t);
        return written;
      };
      return { t, outcome: await new FeedbackDispatcher(t.deps).dispatch(binding, key) };
    }

    it("asks nothing when the lease is lost", async () => {
      const { t, outcome } = await withBetween(async (t) => {
        t.clock.advance(601_000);
        await t.leases.acquire({ resource: "feedback-dispatch:ws_1", holder: "dispatcher-b", ttlMs: 600_000 });
      });
      expect(outcome).toEqual({ kind: "waiting" });
      expect(t.admission.calls).toEqual([]);
      expect(await t.lanes.get(key)).toMatchObject({ state: "dispatched" });
    });

    it("suspends and asks nothing when the profile changed", async () => {
      const { t, outcome } = await withBetween(async (t) => {
        t.state.profile = false;
      });
      expect(outcome).toEqual({ kind: "suspended", reason: "profile-changed" });
      expect(t.suspended).toEqual(["profile-changed"]);
      expect(t.admission.calls).toEqual([]);
    });

    it("asks nothing when the binding was paused or changed", async () => {
      const { t, outcome } = await withBetween(async (t) => {
        await t.bindings.update("fb-1", 4, (b) => ({ ...b, state: "disabled" }));
      });
      expect(outcome).toEqual({ kind: "waiting" });
      expect(t.admission.calls).toEqual([]);
    });

    it("hands the admission a boundary that refuses once anything changes during the call", async () => {
      const t = await setup();
      await t.seal();
      const checks: unknown[] = [];
      t.deps.admit = async (b, intent, boundary) => {
        expect(boundary.expected).toEqual({ bindingId: "fb-1", revision: 4 });
        await boundary.check();
        t.state.profile = false;
        checks.push(await boundary.check().catch((error: { details?: { reason?: string } }) => error.details?.reason));
        return { kind: "pending" };
      };
      await new FeedbackDispatcher(t.deps).dispatch(binding, key);
      expect(checks).toEqual(["profile-changed"]);
    });
  });

  it("refuses to dispatch without a lease guard", async () => {
    const t = await setup();
    await t.seal();
    const unguarded = new FeedbackDispatcher({ ...t.deps, writer: { fence: 1 } });
    await expect(unguarded.dispatch(binding, key)).rejects.toThrow(/lease guard/);
    expect(t.admission.calls).toEqual([]);
  });
});

describe("two dispatchers on one store", () => {
  let dir: string;
  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), "orrery-feedback-dispatcher-"));
  });
  afterEach(async () => {
    await rm(dir, { recursive: true, force: true });
  });
  const open = () =>
    new FeedbackLaneStore(
      new JsonFileDocumentStore(join(dir, "lanes.json"), StoredFeedbackLaneSchema),
      new JsonFileDocumentStore(join(dir, "batches.json"), StoredFeedbackBatchSchema),
      new JsonFileDocumentStore(join(dir, "intents.json"), StoredFeedbackIntentSchema),
    );

  it("lets one make the call; the other asks nothing", async () => {
    const a = await setup(open());
    const b = await setup(open());
    b.deps.admit = (bd, intent) => a.admission.admit(bd, intent);
    b.deps.lookup = (bd, intent) => a.admission.lookup(bd, intent);
    b.clock.advance(5_000);
    await a.seal();
    const outcomes = await Promise.all([a.dispatcher.dispatch(binding, key), b.dispatcher.dispatch(binding, key)]);
    expect(outcomes.filter((o) => o.kind === "running")).toHaveLength(1);
    expect(outcomes.filter((o) => o.kind === "waiting")).toHaveLength(1);
    expect(a.admission.calls).toHaveLength(1);
    expect(a.admission.runs).toEqual(["run_1"]);
    expect(await a.lanes.get(key)).toMatchObject({ state: "running" });
  });

  it("refuses a dispatcher whose fence is stale", async () => {
    const t = await setup(open());
    await t.seal();
    const lane = (await t.lanes.get(key))!;
    // A successor wrote the lane under fence 2.
    await t.lanes.write({ ...lane, generation: 1, fence: 2 }, 0, { fence: 2 });
    await expect(t.dispatcher.dispatch(binding, key)).resolves.toEqual({ kind: "waiting" });
    expect(t.admission.calls).toEqual([]);
  });
});
