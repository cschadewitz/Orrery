/**
 * Feedback triggers' reads stay inside one answer whatever the stores hold (#1852, protocol 2.79).
 * A synthetic source far larger than any page: hundreds of bindings with long reviewer lists and
 * branch patterns, and one binding with hundreds of lanes whose batches carry hundreds of events
 * and dozens of effects, every id as long as its schema allows and full of characters JSON must
 * escape. Through the real transport, each encoded response is at most `TRIGGERS_RESULT_MAX_BYTES`,
 * every cursor is followed to the end, each binding and lane arrives exactly once, and everything
 * a view leaves out is counted. Synthetic ids only.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  TRIGGER_LANE_BATCHES_MAX,
  TRIGGERS_RESULT_MAX_BYTES,
  TriggersGetResultSchema,
  TriggersListResultSchema,
  type TriggerDetailView,
  type TriggerSummaryView,
} from "@orrery/protocol";
import { ReadModel, startDaemon, type TriggersReadSource } from "@orrery/daemon";
import { FeedbackEffectIntentSchema, type FeedbackBatch, type FeedbackLane } from "@orrery/core";
import { CredentialStore, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { emptyFixture } from "./fixture.js";
import { AT, batch, binding, dispatch, lane, sha } from "./triggers-fixture.js";

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "feedback-triggers"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

/** `n` characters, each of which JSON writes as six bytes. */
const escaped = (prefix: string, n: number) => `${prefix}${"\u0001".repeat(n - prefix.length)}`;

const BINDINGS = 300;
const REVIEWERS = 120;
const BRANCHES = 200;
const LANES = 400;
const EVENTS = 250;
const EFFECTS = 60;

function bigSource(): TriggersReadSource {
  const bindings = Array.from({ length: BINDINGS }, (_, i) =>
    binding({
      bindingId: escaped(`fb_${String(i).padStart(4, "0")}`, 200),
      repositoryId: 10_000 + i,
      repositoryName: escaped(`acme/r${i}`, 200),
      workflowId: escaped("wf", 200),
      agentId: escaped("ag", 200),
      reviewers: Array.from({ length: REVIEWERS }, (_, r) => ({ id: 1 + r, login: escaped(`u${r}`, 100) })),
      protectedBranches: Array.from({ length: BRANCHES }, (_, b) => escaped(`release/${b}`, 400)),
    }),
  );
  const big = bindings[0]!;
  const lanes: FeedbackLane[] = Array.from({ length: LANES }, (_, i) =>
    lane(1 + i, {
      key: { workspaceId: big.workspaceId, repositoryId: big.repositoryId, prNumber: 1 + i },
      state: i % 3 ? "running" : "held",
      ...(i % 3 ? {} : { reason: "protected-path" }),
      activeBatchId: `sha256:${(i % 16).toString(16).repeat(64)}`,
      lastSequence: TRIGGER_LANE_BATCHES_MAX + 2,
    }),
  );
  const sealed = (prNumber: number, sequence: number): FeedbackBatch => {
    const base = batch(prNumber, sequence, ((prNumber * 7 + sequence) % 16).toString(16));
    return {
      ...base,
      lane: { workspaceId: big.workspaceId, repositoryId: big.repositoryId, prNumber },
      events: Array.from({ length: EVENTS }, (_, e) => ({
        eventId: escaped(`fev_${e}`, 200),
        kind: "review" as const,
        nativeId: 1 + e,
        contentDigest: base.events[0]!.contentDigest,
      })),
    };
  };
  return {
    bindings: async () => bindings,
    binding: async (id) => bindings.find((b) => b.bindingId === id),
    lanes: async (b) => (b.bindingId === big.bindingId ? lanes : []),
    batches: async (key, limit) =>
      Array.from({ length: Math.min(limit, TRIGGER_LANE_BATCHES_MAX + 2) }, (_, i) =>
        sealed(key.prNumber, TRIGGER_LANE_BATCHES_MAX + 2 - i),
      ),
    dispatch: async (batchId) => {
      const b = batch(1, 1, "1");
      return dispatch(
        { ...b, batchId },
        { operationId: escaped("op", 200), admissionId: escaped("adm", 200), runId: escaped("run", 200) },
      );
    },
    effects: async (batchId) =>
      Array.from({ length: EFFECTS }, (_, i) => ({
        intent: FeedbackEffectIntentSchema.parse({
          v: 1,
          effectId: escaped(`eff_${i}`, 200),
          batchId,
          runId: escaped("run", 200),
          lane: { workspaceId: big.workspaceId, repositoryId: big.repositoryId, prNumber: 1 },
          createdAt: AT,
          kind: "push",
          ref: "refs/heads/feature/x",
          expectedHead: sha("a"),
          candidate: sha("f"),
        }),
      })),
    runTriggers: async () => new Map(),
    health: async () => undefined,
    eventCounts: async () => ({ baseline: 0, accepted: 0, suppressed: 0, superseded: 0, tombstoned: 0 }),
  };
}

async function setup() {
  const { orchestrator: orc } = emptyFixture();
  const credentials = new CredentialStore();
  const token = (await credentials.issue({ principal: "laptop", preset: "owner" })).token;
  const daemon = await startDaemon({
    capabilities: ["runs.read"],
    orreryVersion: "test",
    reads: new ReadModel({ orchestrator: orc }),
    source: orc,
    triggersSource: bigSource(),
    auth: { mode: "token", credentials, ownership: new OwnershipStore(), resolver: orchestratorResolver(orc) },
  });
  closers.push(() => daemon.close());
  const sizes: number[] = [];
  const call = async (method: string, params: unknown): Promise<unknown> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    const text = await response.text();
    sizes.push(Buffer.byteLength(text, "utf8"));
    const answer = JSON.parse(text) as { ok: boolean; result?: unknown; error?: unknown };
    expect(answer.ok, JSON.stringify(answer.error)).toBe(true);
    return answer.result;
  };
  return { call, sizes };
}

describe("triggers reads within one answer", () => {
  it("pages every binding exactly once, each page within the budget, with omitted reviewers counted", async () => {
    const { call, sizes } = await setup();
    const seen: TriggerSummaryView[] = [];
    let cursor: string | undefined;
    for (let pages = 0; ; pages++) {
      expect(pages).toBeLessThan(BINDINGS);
      const page = TriggersListResultSchema.parse(
        await call("triggers.list", { limit: 100, ...(cursor ? { cursor } : {}) }),
      );
      expect(page.triggers.length).toBeGreaterThan(0);
      seen.push(...page.triggers);
      cursor = page.nextCursor;
      if (!cursor) break;
      expect(cursor).toBe(page.triggers.at(-1)!.bindingId);
    }
    expect(sizes.length).toBeGreaterThan(1);
    for (const size of sizes) expect(size).toBeLessThanOrEqual(TRIGGERS_RESULT_MAX_BYTES);
    const ids = seen.map((t) => t.bindingId);
    expect(new Set(ids).size).toBe(BINDINGS);
    expect([...ids].sort()).toEqual(ids);
    for (const view of seen) {
      expect(view.reviewers.length).toBeGreaterThan(0);
      expect(view.reviewers.length + view.omittedReviewers).toBe(REVIEWERS);
      // A prefix, in enrollment order: nothing in the middle went missing.
      expect(view.reviewers.map((r) => r.id)).toEqual(view.reviewers.map((_, i) => 1 + i));
    }
  });

  it("pages every lane exactly once, each page within the budget, with what a view leaves out counted", async () => {
    const { call, sizes } = await setup();
    const bindingId = escaped("fb_0000", 200);
    const lanes: TriggerDetailView["laneViews"] = [];
    let laneCursor: number | undefined;
    for (let pages = 0; ; pages++) {
      expect(pages).toBeLessThan(LANES);
      const { trigger } = TriggersGetResultSchema.parse(
        await call("triggers.get", { bindingId, laneLimit: 200, ...(laneCursor ? { laneCursor } : {}) }),
      );
      expect(trigger.lanesTotal).toBe(LANES);
      expect(trigger.protectedBranches.length + trigger.omittedProtectedBranches).toBe(BRANCHES);
      expect(trigger.protectedBranches.length).toBeGreaterThan(0);
      expect(trigger.laneViews.length).toBeGreaterThan(0);
      lanes.push(...trigger.laneViews);
      laneCursor = trigger.nextLaneCursor;
      if (laneCursor === undefined) break;
      expect(laneCursor).toBe(trigger.laneViews.at(-1)!.prNumber);
    }
    expect(sizes.length).toBeGreaterThan(1);
    for (const size of sizes) expect(size).toBeLessThanOrEqual(TRIGGERS_RESULT_MAX_BYTES);
    expect(lanes.map((l) => l.prNumber)).toEqual(Array.from({ length: LANES }, (_, i) => LANES - i));
    for (const view of lanes) {
      expect(view.batches).toHaveLength(TRIGGER_LANE_BATCHES_MAX);
      expect(view.olderBatches).toBe(true);
      for (const b of view.batches) {
        expect(b.events.length).toBeGreaterThan(0);
        expect(b.events.length + b.omittedEvents).toBe(EVENTS);
        expect(b.effects.length).toBeGreaterThan(0);
        expect(b.effects.length + b.omittedEffects).toBe(EFFECTS);
      }
    }

    // Only the held lanes, paged the same way.
    sizes.length = 0;
    const held: number[] = [];
    laneCursor = undefined;
    do {
      const { trigger } = TriggersGetResultSchema.parse(
        await call("triggers.get", { bindingId, laneStates: ["held"], ...(laneCursor ? { laneCursor } : {}) }),
      );
      expect(trigger.lanesTotal).toBe(Math.ceil(LANES / 3));
      held.push(...trigger.laneViews.map((l) => l.prNumber));
      laneCursor = trigger.nextLaneCursor;
    } while (laneCursor !== undefined);
    for (const size of sizes) expect(size).toBeLessThanOrEqual(TRIGGERS_RESULT_MAX_BYTES);
    expect(held).toEqual(Array.from({ length: LANES }, (_, i) => LANES - i).filter((n) => (n - 1) % 3 === 0));
  });
});
