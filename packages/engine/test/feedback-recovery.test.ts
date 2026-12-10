// The feedback recovery sweep (#452, #454; incubating `feedback-triggers`, #1852): bounded,
// receipts looked up under the stored key and never a second run, the lane occupied while the
// answer is not known, disable races fenced, and an interrupted run ending its batch.
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  FakeClock,
  FeedbackBindingSchema,
  OrreryError,
  type FeedbackBatch,
  type FeedbackBinding,
  type FeedbackDispatchIntent,
  type FeedbackLane,
  type FeedbackLaneKey,
} from "@orrery/core";
import { feedbackBatchId, FeedbackLaneStore, InMemoryDocumentStore } from "@orrery/store";
import { FeedbackBatcher } from "../src/triggers/batcher.js";
import { feedbackIdempotencyKey, FeedbackDispatcher } from "../src/triggers/dispatcher.js";
import {
  FeedbackRecoverySweep,
  startFeedbackRecovery,
  type FeedbackRecoveryDeps,
  type FeedbackRunState,
} from "../src/triggers/recovery.js";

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
const keyOf = (prNumber: number): FeedbackLaneKey => ({ workspaceId: "ws_1", repositoryId: 7001, prNumber });
const at = "2026-12-10T12:00:00.000Z";

function batchFor(key: FeedbackLaneKey): FeedbackBatch {
  const content = {
    lane: key,
    sequence: 1,
    headSha: head,
    bindingId: "fb-1",
    bindingRevision: 4,
    profileDigest: digest("d"),
    ruleVersion: 1,
    events: [
      { eventId: `fev_${key.prNumber}`, kind: "review" as const, nativeId: key.prNumber, contentDigest: digest("b") },
    ],
  };
  return { v: 1, batchId: feedbackBatchId(content), ...content, sealedAt: at };
}
function intentFor(batch: FeedbackBatch): FeedbackDispatchIntent {
  return {
    v: 1,
    batchId: batch.batchId,
    lane: batch.lane,
    idempotencyKey: feedbackIdempotencyKey(batch.batchId),
    principalId: "feedback-trigger.fb-1",
    command: {
      workflowId: "address-feedback",
      expectedWorkflowRevision: "rev-1",
      gitRef: "refs/heads/feature/x",
      expectedGitRefObject: head,
      vars: { batchId: batch.batchId, repositoryId: 7001, prNumber: batch.lane.prNumber },
    },
    createdAt: at,
  };
}

function setup() {
  const lanes = new FeedbackLaneStore(
    new InMemoryDocumentStore(),
    new InMemoryDocumentStore(),
    new InMemoryDocumentStore(),
  );
  const clock = new FakeClock(Date.parse("2026-12-10T12:10:00Z"));
  const state = {
    binding: binding as FeedbackBinding | undefined,
    inspect: { kind: "absent" } as Awaited<ReturnType<FeedbackRecoveryDeps["inspect"]>>,
    fence: { kind: "fenced" } as Awaited<ReturnType<FeedbackRecoveryDeps["fence"]>>,
    run: "active" as FeedbackRunState,
  };
  const calls = { inspect: 0, fence: 0, runState: 0 };
  const deps: FeedbackRecoveryDeps = {
    lanes,
    clock,
    writer: { fence: 1 },
    binding: async () => state.binding,
    inspect: async () => {
      calls.inspect++;
      return state.inspect;
    },
    fence: async () => {
      calls.fence++;
      return state.fence;
    },
    runState: async () => {
      calls.runState++;
      return state.run;
    },
  };
  /** A lane in `laneState` with its batch and intent stored (and receipt, when given). */
  const lane = async (
    prNumber: number,
    patch: Partial<FeedbackLane>,
    receipt?: FeedbackDispatchIntent["receipt"],
  ): Promise<{ batch: FeedbackBatch; key: FeedbackLaneKey }> => {
    const key = keyOf(prNumber);
    const batch = batchFor(key);
    await lanes.putBatch(batch, { fence: 1 });
    await lanes.putIntent(intentFor(batch), { fence: 1 });
    if (receipt) await lanes.recordReceipt(batch.batchId, receipt, { fence: 1 });
    await lanes.write(
      {
        v: 1,
        key,
        generation: 0,
        fence: 1,
        state: "dispatched",
        activeBatchId: batch.batchId,
        lastSequence: 1,
        pending: [],
        rounds: 1,
        quota: { day: "2026-12-10", batches: 1 },
        updatedAt: at,
        ...patch,
      },
      null,
      { fence: 1 },
    );
    return { batch, key };
  };
  return { sweep: new FeedbackRecoverySweep(deps), deps, lanes, clock, state, calls, lane };
}

const accepted = { kind: "accepted", operationId: "op_1", admissionId: "adm_1", runId: "run_1" } as const;

describe("FeedbackRecoverySweep, admissions", () => {
  it("records an accepted admission's receipt and runs the lane", async () => {
    const t = setup();
    const { key, batch } = await t.lane(42, { state: "uncertain", reason: "admission-uncertain" });
    t.state.inspect = accepted;
    expect(await t.sweep.sweep()).toEqual([{ key, kind: "running" }]);
    expect(await t.lanes.get(key)).toMatchObject({ state: "running", activeBatchId: batch.batchId });
    expect((await t.lanes.get(key))?.reason).toBeUndefined();
    expect((await t.lanes.getIntent(batch.batchId))?.receipt).toEqual({
      operationId: "op_1",
      admissionId: "adm_1",
      runId: "run_1",
    });
  });

  it("sends an uncertain lane with nothing under its key back to the dispatcher, which asks with the same intent", async () => {
    const t = setup();
    const { key, batch } = await t.lane(42, { state: "uncertain", reason: "admission-uncertain" });
    expect(await t.sweep.sweep()).toEqual([{ key, kind: "redispatch" }]);
    expect(await t.lanes.get(key)).toMatchObject({ state: "dispatched" });
    const asked: FeedbackDispatchIntent[] = [];
    const dispatcher = new FeedbackDispatcher({
      lanes: t.lanes,
      clock: t.clock,
      writer: { fence: 1 },
      pullRequest: async () => ({ eligible: true, headSha: head, headBranch: "feature/x" }),
      principalCurrent: async () => true,
      profileCurrent: async () => true,
      workflowRevision: async () => "rev-2",
      suspend: async () => {},
      admit: async (_b, intent) => {
        asked.push(intent);
        return accepted;
      },
    });
    expect(await dispatcher.dispatch(binding, key)).toMatchObject({ kind: "running", runId: "run_1" });
    expect(asked).toEqual([intentFor(batch)]);
  });

  it("leaves a dispatched lane of an enabled binding to the dispatcher", async () => {
    const t = setup();
    const { key } = await t.lane(42, {});
    expect(await t.sweep.sweep()).toEqual([{ key, kind: "unchanged" }]);
    expect(t.calls).toEqual({ inspect: 0, fence: 0, runState: 0 });
  });

  it("keeps the lane occupied and uncertain while the answer is not known", async () => {
    for (const answer of [
      { kind: "pending", operationId: "op_1" },
      { kind: "reconcile", operationId: "op_1", admissionId: "adm_1" },
    ] as const) {
      const t = setup();
      const { key, batch } = await t.lane(42, { state: "uncertain", reason: "principal-revoked" });
      t.state.inspect = answer;
      expect(await t.sweep.sweep()).toEqual([{ key, kind: "uncertain", reason: "admission-uncertain" }]);
      expect(await t.lanes.get(key)).toMatchObject({
        state: "uncertain",
        reason: "admission-uncertain",
        activeBatchId: batch.batchId,
      });
      expect((await t.lanes.getIntent(batch.batchId))?.receipt?.operationId).toBe("op_1");
    }
    const t = setup();
    const { key } = await t.lane(42, { state: "uncertain", reason: "admission-uncertain" });
    t.deps.inspect = () => Promise.reject(new Error("unreadable"));
    const sweep = new FeedbackRecoverySweep(t.deps);
    expect(await sweep.sweep()).toEqual([{ key, kind: "uncertain", reason: "admission-uncertain" }]);
    // Unchanged when already so: the lane is not rewritten every sweep.
    expect(await t.lanes.get(key)).toMatchObject({ generation: 0 });
  });

  it("ends or holds the batch on a final refusal", async () => {
    const t = setup();
    const moved = await t.lane(42, { state: "uncertain", reason: "admission-uncertain" });
    t.state.inspect = { kind: "refused", reason: "head-moved" };
    await t.sweep.sweep();
    expect(await t.lanes.get(moved.key)).toMatchObject({ state: "accumulating", pending: ["fev_42"] });

    const u = setup();
    const conflict = await u.lane(43, { state: "uncertain", reason: "admission-uncertain" });
    u.state.inspect = { kind: "refused", reason: "retry-conflict" };
    expect(await u.sweep.sweep()).toEqual([{ key: conflict.key, kind: "held", reason: "retry-conflict" }]);
    expect(await u.lanes.get(conflict.key)).toMatchObject({ state: "held", activeBatchId: conflict.batch.batchId });
  });

  it("leaves lanes without a binding, intent or batch as they are", async () => {
    const t = setup();
    const { key } = await t.lane(42, { state: "uncertain", reason: "admission-uncertain" });
    t.state.binding = undefined;
    expect(await t.sweep.sweep()).toEqual([{ key, kind: "unchanged" }]);
    expect(t.calls.inspect).toBe(0);
  });
});

describe("FeedbackRecoverySweep, a disabled binding", () => {
  it("fences the key so no admission under it can start a run, and returns the batch's events", async () => {
    const t = setup();
    const { key } = await t.lane(42, {});
    t.state.binding = { ...binding, state: "disabled" };
    expect(await t.sweep.sweep()).toEqual([{ key, kind: "superseded" }]);
    expect(t.calls).toMatchObject({ fence: 1, inspect: 0 });
    expect(await t.lanes.get(key)).toMatchObject({ state: "accumulating", pending: ["fev_42"] });
    // A disabled binding seals nothing.
    const batcher = new FeedbackBatcher({
      lanes: t.lanes,
      intake: { pending: async () => [], advance: async () => {} },
      clock: t.clock,
      writer: { fence: 1 },
      revalidate: async () => ({ eligible: true, headSha: head, events: [] }),
      profileCurrent: async () => true,
      suspend: async () => {},
    });
    t.clock.advance(10 * 60_000);
    expect(await batcher.seal({ ...binding, state: "disabled" }, key)).toEqual({ kind: "waiting" });
  });

  it("lets an admission that won the race run on", async () => {
    const t = setup();
    const { key } = await t.lane(42, { state: "uncertain", reason: "admission-uncertain" });
    t.state.binding = { ...binding, state: "disabled" };
    t.state.fence = accepted;
    expect(await t.sweep.sweep()).toEqual([{ key, kind: "running" }]);
  });
});

describe("FeedbackRecoverySweep, runs", () => {
  const receipt = { operationId: "op_1", admissionId: "adm_1", runId: "run_1" };

  it("moves a lane whose run ended to publishing, and leaves an active or unreadable one", async () => {
    for (const [run, kind, state] of [
      ["ended", "publishing", "publishing"],
      ["active", "unchanged", "running"],
      ["unknown", "unchanged", "running"],
    ] as const) {
      const t = setup();
      const { key } = await t.lane(42, { state: "running" }, receipt);
      t.state.run = run;
      expect(await t.sweep.sweep()).toEqual([{ key, kind }]);
      expect(await t.lanes.get(key)).toMatchObject({ state });
    }
  });

  it("ends the batch of an interrupted run, so the next batch seals from the current head", async () => {
    const t = setup();
    const { key } = await t.lane(42, { state: "running" }, receipt);
    t.state.run = "interrupted";
    expect(await t.sweep.sweep()).toEqual([{ key, kind: "ended", reason: "run-interrupted" }]);
    const ended = (await t.lanes.get(key))!;
    expect(ended).toMatchObject({ state: "held", reason: "run-interrupted" });
    expect(ended.activeBatchId).toBeUndefined();
    // New feedback seals against the head as it is now.
    const newHead = "c".repeat(40);
    const batcher = new FeedbackBatcher({
      lanes: t.lanes,
      intake: { pending: async () => [], advance: async () => {} },
      clock: t.clock,
      writer: { fence: 1 },
      revalidate: async (_b, _k, pending) => ({
        eligible: true,
        headSha: newHead,
        events: pending.map((id) => ({
          eventId: id,
          kind: "review" as const,
          nativeId: 9,
          contentDigest: digest("f"),
        })),
      }),
      profileCurrent: async () => true,
      suspend: async () => {},
    });
    await t.lanes.write(
      { ...ended, generation: ended.generation + 1, pending: ["fev_9"], pendingFirstAt: at, pendingLastAt: at },
      ended.generation,
      { fence: 1 },
    );
    const sealed = await batcher.seal(binding, key);
    expect(sealed).toMatchObject({ kind: "sealed", batch: { headSha: newHead, sequence: 2 } });
  });

  it("does not rule on a running lane whose receipt names no run", async () => {
    const t = setup();
    const { key } = await t.lane(42, { state: "running" }, { operationId: "op_1" });
    expect(await t.sweep.sweep()).toEqual([{ key, kind: "uncertain", reason: "admission-uncertain" }]);
    expect(t.calls.runState).toBe(0);
  });
});

describe("FeedbackRecoverySweep, bounds and writers", () => {
  it("reads at most `limit` lanes, the longest-unchanged first", async () => {
    const t = setup();
    await t.lane(41, { state: "running", updatedAt: "2026-12-10T12:03:00.000Z" }, { operationId: "o", runId: "r" });
    await t.lane(42, { state: "running", updatedAt: "2026-12-10T12:01:00.000Z" }, { operationId: "o", runId: "r" });
    await t.lane(43, { state: "running", updatedAt: "2026-12-10T12:02:00.000Z" }, { operationId: "o", runId: "r" });
    const sweep = new FeedbackRecoverySweep({ ...t.deps, limit: 2 });
    expect((await sweep.sweep()).map((o) => o.key.prNumber)).toEqual([42, 43]);
  });

  it("skips a lane another writer moved, and a stale fence writes nothing", async () => {
    const t = setup();
    const { key } = await t.lane(42, { state: "running" }, { operationId: "o", runId: "r" });
    t.state.run = "ended";
    t.deps.runState = async () => {
      const lane = (await t.lanes.get(key))!;
      await t.lanes.write({ ...lane, generation: 1, fence: 2 }, 0, { fence: 2 });
      return "ended";
    };
    expect(await new FeedbackRecoverySweep(t.deps).sweep()).toEqual([{ key, kind: "skipped" }]);
    expect(await t.lanes.get(key)).toMatchObject({ state: "running", fence: 2 });
  });

  it("does not swallow other errors", async () => {
    const t = setup();
    await t.lane(42, { state: "running" }, { operationId: "o", runId: "r" });
    t.deps.runState = () => Promise.reject(new OrreryError("STORE_WRITE", "disk"));
    t.state.run = "ended";
    // runState errors are the adapter's to map; a thrown one surfaces.
    await expect(new FeedbackRecoverySweep(t.deps).sweep()).rejects.toThrow("disk");
  });
});

describe("startFeedbackRecovery", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("sweeps at start and on the timer, one at a time, and stop waits for a sweep in progress", async () => {
    vi.useFakeTimers();
    let release!: () => void;
    let sweeps = 0;
    const errors: unknown[] = [];
    const stop = startFeedbackRecovery({
      intervalMs: 1000,
      onError: (e) => errors.push(e),
      sweep: () => {
        sweeps++;
        if (sweeps === 2) return Promise.reject(new Error("boom"));
        return new Promise<void>((resolve) => {
          release = resolve;
        });
      },
    });
    expect(sweeps).toBe(1);
    await vi.advanceTimersByTimeAsync(3000);
    // The first is still running: no second one started.
    expect(sweeps).toBe(1);
    release();
    await vi.advanceTimersByTimeAsync(1000);
    expect(sweeps).toBe(2);
    await vi.advanceTimersByTimeAsync(1000);
    expect(errors).toHaveLength(1);
    expect(sweeps).toBe(3);
    let stopped = false;
    const stopping = stop().then(() => {
      stopped = true;
    });
    await vi.advanceTimersByTimeAsync(0);
    expect(stopped).toBe(false);
    release();
    await stopping;
    await vi.advanceTimersByTimeAsync(5000);
    expect(sweeps).toBe(3);
  });
});
