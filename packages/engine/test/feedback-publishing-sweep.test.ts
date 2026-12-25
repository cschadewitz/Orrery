/**
 * The publishing sweep (#453, #454, design 9.5): a lane leaves `publishing` only when every effect
 * of its batch is settled; pending or uncertain effects keep it occupied; a held push holds the
 * lane with the reason; a moved branch frees it to start over; nothing is guessed.
 */
import { describe, expect, it } from "vitest";
import {
  FakeClock,
  OrreryError,
  type FeedbackBatch,
  type FeedbackDispatchIntent,
  type FeedbackEffectOutcome,
  type FeedbackLane,
  type FeedbackLaneKey,
} from "@orrery/core";
import { feedbackBatchId, FeedbackLaneStore, InMemoryDocumentStore } from "@orrery/store";
import {
  feedbackEffectIds,
  FeedbackPublishingSweep,
  type FeedbackSettleRequest,
  type FeedbackPublicationResult,
  type FeedbackRunEnd,
  type FeedbackRunEndState,
} from "../src/triggers/publish/index.js";

const digest = (c: string) => `sha256:${c.repeat(64)}`;
const head = "a".repeat(40);
const at = "2026-12-10T12:00:00.000Z";
const keyOf = (prNumber: number): FeedbackLaneKey => ({ workspaceId: "ws_1", repositoryId: 7001, prNumber });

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
const intentFor = (batch: FeedbackBatch): FeedbackDispatchIntent => ({
  v: 1,
  batchId: batch.batchId,
  lane: batch.lane,
  idempotencyKey: `feedback:${batch.batchId}`,
  principalId: "feedback-trigger.fb-1",
  command: {
    workflowId: "address-feedback",
    expectedWorkflowRevision: "rev-1",
    gitRef: "refs/heads/feature/x",
    expectedGitRefObject: head,
    vars: { batchId: batch.batchId, repositoryId: 7001, prNumber: batch.lane.prNumber },
  },
  createdAt: at,
});

const success = { state: "success" } as const;
const results = {
  pushed: { complete: true, push: success, comment: success },
  noCandidate: { complete: true, comment: success, reason: "no-candidate" },
  pushUncertain: { complete: false, push: { state: "uncertain" } },
  commentPending: { complete: false, push: success, comment: { state: "pending" } },
  held: {
    complete: true,
    push: { state: "held", outcome: { reason: "protected-path" } },
    comment: success,
    reason: "protected-path",
  },
  headMoved: {
    complete: true,
    push: { state: "failed", outcome: { reason: "head-moved" } },
    comment: success,
    reason: "head-moved",
  },
  refused: {
    complete: true,
    push: { state: "failed", outcome: { reason: "provider-refused" } },
    comment: success,
    reason: "provider-refused",
  },
  interrupted: { complete: true, reason: "run-interrupted" },
} as unknown as Record<string, FeedbackPublicationResult>;

function setup() {
  const lanes = new FeedbackLaneStore(
    new InMemoryDocumentStore(),
    new InMemoryDocumentStore(),
    new InMemoryDocumentStore(),
  );
  const clock = new FakeClock(Date.parse("2026-12-10T12:10:00Z"));
  const state = { run: "completed" as FeedbackRunEndState, result: results.pushed! };
  const published: FeedbackRunEnd[] = [];
  const sweep = new FeedbackPublishingSweep({
    lanes,
    clock,
    writer: { fence: 1 },
    runEnd: async () => state.run,
    publication: {
      publish: async (end) => {
        published.push(end);
        return state.result;
      },
    },
  });
  const lane = async (prNumber: number, patch: Partial<FeedbackLane> = {}, runId: string | null = "run_1") => {
    const key = keyOf(prNumber);
    const batch = batchFor(key);
    await lanes.putBatch(batch, { fence: 1 });
    await lanes.putIntent(intentFor(batch), { fence: 1 });
    if (runId) await lanes.recordReceipt(batch.batchId, { operationId: "op_1", runId }, { fence: 1 });
    await lanes.write(
      {
        v: 1,
        key,
        generation: 0,
        fence: 1,
        state: "publishing",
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
    return { key, batch };
  };
  return { lanes, sweep, state, published, lane };
}

describe("FeedbackPublishingSweep", () => {
  it("frees a lane whose batch is published, keeping the events that arrived meanwhile", async () => {
    const t = setup();
    const { key, batch } = await t.lane(1);
    const busy = await t.lane(2, { pending: ["fev_9"], pendingFirstAt: at, pendingLastAt: at });
    expect(await t.sweep.sweep()).toEqual([
      { key, kind: "ended" },
      { key: busy.key, kind: "ended" },
    ]);
    expect(t.published[0]).toEqual({ batch, runId: "run_1", status: "completed" });
    const free = await t.lanes.get(key);
    expect(free).toMatchObject({ state: "idle", generation: 1 });
    expect(free?.activeBatchId).toBeUndefined();
    expect(await t.lanes.get(busy.key)).toMatchObject({ state: "accumulating", pending: ["fev_9"] });
  });

  it("frees a lane with nothing to push from a completed run", async () => {
    const t = setup();
    t.state.result = results.noCandidate!;
    const { key } = await t.lane(1);
    expect(await t.sweep.sweep()).toEqual([{ key, kind: "ended" }]);
    expect(await t.lanes.get(key)).toMatchObject({ state: "idle", rounds: 1 });
  });

  it("holds a lane whose run failed or was cancelled, says why, and gives the round back (#2327)", async () => {
    for (const [prNumber, run] of [
      [2, "failed"],
      [3, "cancelled"],
    ] as const) {
      const t = setup();
      const other = await t.lane(prNumber);
      t.state.run = run;
      t.state.result = results.interrupted!;
      expect(await t.sweep.sweep()).toEqual([{ key: other.key, kind: "held", result: results.interrupted }]);
      expect(t.published.at(-1)?.status).toBe(run);
      const lane = await t.lanes.get(other.key);
      // Held with a reason, so Attention lists it; the batch is dropped and the round given back,
      // while the day's batch count stays.
      expect(lane).toMatchObject({ state: "held", reason: "run-interrupted", rounds: 0 });
      expect(lane?.activeBatchId).toBeUndefined();
      expect(lane?.quota.batches).toBe(1);
    }
  });

  it("keeps the lane publishing while an effect is pending or uncertain; a later sweep settles it", async () => {
    const t = setup();
    const { key } = await t.lane(1);
    const pending = results.commentPending!;
    t.state.result = pending;
    expect(await t.sweep.sweep()).toEqual([{ key, kind: "pending", result: pending }]);
    expect(await t.lanes.get(key)).toMatchObject({ state: "publishing", generation: 0 });
    expect((await t.lanes.get(key))?.reason).toBeUndefined();
    t.state.result = results.pushed!;
    expect(await t.sweep.sweep()).toEqual([{ key, kind: "ended" }]);
    expect(t.published).toHaveLength(2);
  });

  it("names an effect left open for a person on the lane, once, and clears it when it no longer is (#2152)", async () => {
    const t = setup();
    const { key } = await t.lane(1);
    const uncertain = results.pushUncertain!;
    t.state.result = uncertain;
    expect(await t.sweep.sweep()).toEqual([
      { key, kind: "pending", result: uncertain, reason: "effect-uncertain", marked: true },
    ]);
    expect(await t.lanes.get(key)).toMatchObject({ state: "publishing", reason: "effect-uncertain", generation: 1 });
    // The same reason again: nothing is written.
    expect(await t.sweep.sweep()).toEqual([{ key, kind: "pending", result: uncertain, reason: "effect-uncertain" }]);
    expect(await t.lanes.get(key)).toMatchObject({ generation: 1 });
    // A push whose resend is refused is open for its own reason.
    const blocked = { complete: false, push: { state: "pending", blocked: "verify-provisional" } } as const;
    t.state.result = blocked;
    expect(await t.sweep.sweep()).toEqual([
      { key, kind: "pending", result: blocked, reason: "verify-provisional", marked: true },
    ]);
    expect(await t.lanes.get(key)).toMatchObject({ reason: "verify-provisional", generation: 2 });
    // Pending again without either: the reason is cleared.
    const pending = results.commentPending!;
    t.state.result = pending;
    expect(await t.sweep.sweep()).toEqual([{ key, kind: "pending", result: pending, marked: true }]);
    expect(await t.lanes.get(key)).toMatchObject({ state: "publishing", generation: 3 });
    expect((await t.lanes.get(key))?.reason).toBeUndefined();
    t.state.result = results.pushed!;
    expect(await t.sweep.sweep()).toEqual([{ key, kind: "ended" }]);
  });

  it("holds the lane with the reason of a held or refused push, and frees it when the branch moved", async () => {
    const t = setup();
    const held = await t.lane(1);
    t.state.result = results.held!;
    expect(await t.sweep.sweep()).toMatchObject([{ key: held.key, kind: "held" }]);
    expect(await t.lanes.get(held.key)).toMatchObject({ state: "held", reason: "protected-path" });
    expect((await t.lanes.get(held.key))?.activeBatchId).toBeUndefined();

    const refused = await t.lane(2);
    t.state.result = results.refused!;
    await t.sweep.sweep();
    expect(await t.lanes.get(refused.key)).toMatchObject({ state: "held", reason: "provider-refused" });

    const moved = await t.lane(3);
    t.state.result = results.headMoved!;
    expect(await t.sweep.sweep()).toEqual([{ key: moved.key, kind: "ended" }]);
    expect(await t.lanes.get(moved.key)).toMatchObject({ state: "idle" });
  });

  it("guesses nothing: an unreadable run end, a missing run id or another state leaves the lane", async () => {
    const t = setup();
    const { key } = await t.lane(1);
    t.state.run = "unknown";
    expect(await t.sweep.sweep()).toEqual([{ key, kind: "unchanged" }]);
    t.state.run = "completed";
    const noRun = await t.lane(2, {}, null);
    await t.lane(3, { state: "running" });
    // The rotation goes on after lane 1, which the last sweep handled, and wraps around to it.
    expect(await t.sweep.sweep()).toEqual([
      { key: noRun.key, kind: "unchanged" },
      { key, kind: "ended" },
    ]);
    expect(t.published).toHaveLength(1);
    expect(await t.lanes.get(noRun.key)).toMatchObject({ state: "publishing" });
  });

  it("skips a lane another writer moved during the sweep", async () => {
    const t = setup();
    const { key } = await t.lane(1);
    const write = t.lanes.write.bind(t.lanes);
    t.lanes.write = async () => {
      throw new OrreryError("REVISION_STALE", "moved");
    };
    expect(await t.sweep.sweep()).toEqual([{ key, kind: "skipped" }]);
    t.lanes.write = write;
    expect(await t.sweep.sweep()).toEqual([{ key, kind: "ended" }]);
  });

  it("leaves a lane whose publication threw, and goes on with the others", async () => {
    const t = setup();
    const broken = await t.lane(1, { updatedAt: "2026-12-10T11:00:00.000Z" });
    const { key } = await t.lane(2);
    const boom = new Error("run unreadable");
    const sweep = new FeedbackPublishingSweep({
      lanes: t.lanes,
      clock: new FakeClock(0),
      writer: { fence: 1 },
      runEnd: async () => "completed",
      publication: {
        publish: async (end) => {
          if (end.batch.lane.prNumber === 1) throw boom;
          return results.pushed!;
        },
      },
    });
    expect(await sweep.sweep()).toEqual([
      { key: broken.key, kind: "error", error: boom },
      { key, kind: "ended" },
    ]);
    expect(await t.lanes.get(broken.key)).toMatchObject({ state: "publishing", generation: 0 });
  });

  it("reads at most `limit` lanes, and rotates past lanes that stay uncertain, writing each one's reason once", async () => {
    const t = setup();
    // Lanes 1 and 2 stay uncertain on every sweep; lane 3, later in the order, is ready.
    const stuck = [await t.lane(1), await t.lane(2)];
    const ready = await t.lane(3);
    const published: number[] = [];
    const sweep = new FeedbackPublishingSweep({
      lanes: t.lanes,
      clock: new FakeClock(0),
      writer: { fence: 1 },
      runEnd: async () => "completed",
      publication: {
        publish: async (end) => {
          published.push(end.batch.lane.prNumber);
          return end.batch.lane.prNumber === 3 ? results.pushed! : results.pushUncertain!;
        },
      },
      limit: 2,
    });
    expect((await sweep.sweep()).map((o) => [o.key.prNumber, o.kind])).toEqual([
      [1, "pending"],
      [2, "pending"],
    ]);
    // The next tick starts after lane 2: lane 3 gets its turn although 1 and 2 never changed.
    expect((await sweep.sweep()).map((o) => [o.key.prNumber, o.kind])).toEqual([
      [3, "ended"],
      [1, "pending"],
    ]);
    expect(await t.lanes.get(ready.key)).toMatchObject({ state: "idle" });
    for (const { key } of stuck)
      expect(await t.lanes.get(key)).toMatchObject({ state: "publishing", reason: "effect-uncertain", generation: 1 });
    expect((await sweep.sweep()).map((o) => o.key.prNumber)).toEqual([2, 1]);
    expect(published).toEqual([1, 2, 3, 1, 2, 1]);
  });

  describe("a person's stop", () => {
    const { push } = feedbackEffectIds(batchFor(keyOf(1)).batchId);
    const stopped = {
      complete: true,
      push: { state: "failed", outcome: { reason: "settled-by-person" } },
      comment: success,
      reason: "settled-by-person",
    } as unknown as FeedbackPublicationResult;

    const NOBODY = { reason: undefined } as unknown as Partial<FeedbackLane>;
    /** A lane waiting on an uncertain push; `after` is what publishing says once it is stopped. */
    async function stuck(patch: Partial<FeedbackLane> = {}) {
      const t = setup();
      const { key } = await t.lane(1, { reason: "effect-uncertain", ...patch });
      const outcome = { v: 1, kind: "push", effectId: push, at } as const;
      const state = {
        publish: async () => results.pushUncertain!,
        settled: { ...outcome, outcome: "failed", reason: "settled-by-person" } as FeedbackEffectOutcome,
        stops: 0,
      };
      const sweep = new FeedbackPublishingSweep({
        lanes: t.lanes,
        clock: new FakeClock(0),
        writer: { fence: 1 },
        runEnd: async () => t.state.run,
        publication: {
          publish: () => (state.stops ? Promise.resolve(stopped) : state.publish()),
          stopEffect: async () => (state.stops++, state.settled),
        },
      });
      const settle = (request: Partial<FeedbackSettleRequest> = {}) =>
        sweep.settle({ key, effectId: push, reason: "effect-uncertain", ...request });
      return { t, key, state, settle, outcome };
    }

    it("stops the open push and frees the lane for the next batch", async () => {
      const { t, key, settle, state } = await stuck({ pending: ["fev_9"], pendingFirstAt: at, pendingLastAt: at });
      expect(await settle()).toMatchObject({ by: "person", outcome: { reason: "settled-by-person" } });
      expect(state.stops).toBe(1);
      const lane = await t.lanes.get(key);
      expect(lane).toMatchObject({ state: "accumulating", pending: ["fev_9"] });
      expect(lane?.reason).toBeUndefined();
    });

    it("lets a last read's outcome stand", async () => {
      const { settle, state, outcome } = await stuck();
      state.publish = async () => results.pushed!;
      state.settled = { ...outcome, outcome: "success", remoteHead: head };
      expect(await settle()).toEqual({ by: "read", outcome: state.settled });
    });

    it("refuses another reason, another effect, a lane that asks for nobody, and an unreadable run", async () => {
      const cases: [Awaited<ReturnType<typeof stuck>>, Partial<FeedbackSettleRequest>][] = [
        [await stuck(), { reason: "verify-provisional" }],
        [await stuck(), { effectId: "push-other" }],
        [await stuck(NOBODY), {}],
        [await stuck({ ...NOBODY, state: "running" }), {}],
      ];
      const unreadable = await stuck();
      unreadable.t.state.run = "unknown";
      cases.push([unreadable, {}]);
      for (const [{ settle, state }, request] of cases) {
        await expect(settle(request)).rejects.toMatchObject({ code: "REVISION_STALE" });
        expect(state.stops).toBe(0);
      }
    });

    it("still stops it when the provider cannot be read, but not once the lane is another writer's", async () => {
      const down = await stuck();
      down.state.publish = async () => {
        throw new Error("GitHub is down");
      };
      expect(await down.settle()).toMatchObject({ by: "person" });
      const fenced = await stuck();
      fenced.state.publish = async () => {
        throw new OrreryError("REVISION_STALE", "the tenure ended");
      };
      await expect(fenced.settle()).rejects.toMatchObject({ code: "REVISION_STALE" });
      expect(fenced.state.stops).toBe(0);
    });
  });
});
