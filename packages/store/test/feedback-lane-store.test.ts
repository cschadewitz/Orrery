// Feedback lanes and sealed batches (#452; experimental `feedback-triggers`, #1852): compare-and-swap
// on the generation, a fence a stale writer cannot pass, and write-once batches.
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { FeedbackBatch, FeedbackDispatchIntent, FeedbackLane } from "@orrery/core";
import { InMemoryDocumentStore, JsonFileDocumentStore } from "../src/document-store.js";
import { sqliteCollection } from "../src/sqlite/stores.js";
import {
  feedbackBatchId,
  FeedbackLaneStore,
  StoredFeedbackBatchSchema,
  StoredFeedbackIntentSchema,
  StoredFeedbackLaneSchema,
} from "../src/feedback-lane-store.js";

const key = { workspaceId: "ws_1", repositoryId: 7001, prNumber: 42 };
const at = "2026-12-10T12:00:00.000Z";
const lane = (patch: Partial<FeedbackLane> = {}): FeedbackLane => ({
  v: 1,
  key,
  generation: 0,
  fence: 1,
  state: "idle",
  lastSequence: 0,
  pending: [],
  rounds: 0,
  quota: { day: "2026-12-10", batches: 0 },
  updatedAt: at,
  ...patch,
});
const content = {
  lane: key,
  sequence: 1,
  headSha: "a".repeat(40),
  bindingId: "fb-1",
  bindingRevision: 1,
  profileDigest: `sha256:${"d".repeat(64)}`,
  ruleVersion: 1,
  events: [{ eventId: "fev_1", kind: "review" as const, nativeId: 1, contentDigest: `sha256:${"b".repeat(64)}` }],
};
const batch: FeedbackBatch = { v: 1, batchId: feedbackBatchId(content), ...content, sealedAt: at };
const intent: FeedbackDispatchIntent = {
  v: 1,
  batchId: batch.batchId,
  lane: key,
  idempotencyKey: "feedback-1",
  principalId: "feedback-trigger.fb-1",
  command: {
    workflowId: "address-feedback",
    expectedWorkflowRevision: "rev-1",
    gitRef: "refs/heads/feature",
    expectedGitRefObject: "a".repeat(40),
    vars: { batchId: batch.batchId, repositoryId: 7001, prNumber: 42 },
  },
  createdAt: at,
};

let dir: string;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-feedback-lanes-"));
});
afterEach(async () => {
  await rm(dir, { recursive: true, force: true });
});

const backends: [string, () => FeedbackLaneStore][] = [
  [
    "memory",
    () => new FeedbackLaneStore(new InMemoryDocumentStore(), new InMemoryDocumentStore(), new InMemoryDocumentStore()),
  ],
  [
    "file",
    () =>
      new FeedbackLaneStore(
        new JsonFileDocumentStore(join(dir, "lanes.json"), StoredFeedbackLaneSchema),
        new JsonFileDocumentStore(join(dir, "batches.json"), StoredFeedbackBatchSchema),
        new JsonFileDocumentStore(join(dir, "intents.json"), StoredFeedbackIntentSchema),
      ),
  ],
  [
    "sqlite",
    () =>
      new FeedbackLaneStore(
        sqliteCollection(dir, "feedback-lanes", StoredFeedbackLaneSchema),
        sqliteCollection(dir, "feedback-batches", StoredFeedbackBatchSchema),
        sqliteCollection(dir, "feedback-intents", StoredFeedbackIntentSchema),
      ),
  ],
];

describe.each(backends)("FeedbackLaneStore (%s)", (_name, open) => {
  it("creates a lane at generation 0 and moves it one generation per write", async () => {
    const store = open();
    await store.write(lane(), null, { fence: 1 });
    await store.write(
      lane({ generation: 1, state: "accumulating", pending: ["e"], pendingFirstAt: at, pendingLastAt: at }),
      0,
      {
        fence: 1,
      },
    );
    expect(await store.get(key)).toMatchObject({ generation: 1, state: "accumulating" });
    expect(await store.list({ workspaceId: "ws_1", repositoryId: 7001 })).toHaveLength(1);
    expect(await store.list({ workspaceId: "ws_1", repositoryId: 7002 })).toHaveLength(0);
  });

  it("pages lanes in id order, at most `limit` per page, with a cursor to the next", async () => {
    const store = open();
    for (const prNumber of [43, 41, 45, 42, 44])
      await store.write(lane({ key: { ...key, prNumber } }), null, { fence: 1 });
    const numbers = (page: { lanes: FeedbackLane[] }) => page.lanes.map((l) => l.key.prNumber);
    const first = await store.page({ limit: 2 });
    expect(numbers(first)).toEqual([41, 42]);
    const second = await store.page({ limit: 2, after: first.next! });
    expect(numbers(second)).toEqual([43, 44]);
    const last = await store.page({ limit: 2, after: second.next! });
    expect(numbers(last)).toEqual([45]);
    expect(last.next).toBeUndefined();
  });

  it("refuses a write at a generation it did not read", async () => {
    const store = open();
    await store.write(lane(), null, { fence: 1 });
    await expect(store.write(lane(), null, { fence: 1 })).rejects.toMatchObject({
      code: "REVISION_STALE",
      details: { reason: "moved" },
    });
    await store.write(lane({ generation: 1 }), 0, { fence: 1 });
    await expect(store.write(lane({ generation: 1 }), 0, { fence: 1 })).rejects.toMatchObject({
      code: "REVISION_STALE",
    });
    await expect(store.write(lane({ generation: 3 }), 1, { fence: 1 })).rejects.toMatchObject({
      code: "CONFIG_INVALID",
    });
  });

  it("refuses a writer whose fence is lower than the lane's", async () => {
    const store = open();
    await store.write(lane({ fence: 2 }), null, { fence: 2 });
    await expect(store.write(lane({ generation: 1, fence: 1 }), 0, { fence: 1 })).rejects.toMatchObject({
      code: "REVISION_STALE",
      details: { reason: "fenced", fence: 2 },
    });
    await expect(store.write(lane({ generation: 1, fence: 2 }), 0, { fence: 3 })).rejects.toMatchObject({
      code: "CONFIG_INVALID",
    });
    await store.write(lane({ generation: 1, fence: 3 }), 0, { fence: 3 });
    expect(await store.get(key)).toMatchObject({ generation: 1, fence: 3 });
  });

  it("writes nothing when the writer's guard refuses (a lease that was lost)", async () => {
    const store = open();
    const lost = {
      fence: 1,
      guard: () => Promise.reject(new Error("lease lost")),
    };
    await expect(store.write(lane(), null, lost)).rejects.toThrow("lease lost");
    await expect(store.putBatch(batch, lost)).rejects.toThrow("lease lost");
    expect(await store.get(key)).toBeUndefined();
    expect(await store.getBatch(batch.batchId)).toBeUndefined();
  });

  it("lets one of two writers at one generation win", async () => {
    const store = open();
    await store.write(lane(), null, { fence: 1 });
    const results = await Promise.allSettled([
      store.write(lane({ generation: 1, rounds: 1 }), 0, { fence: 1 }),
      store.write(lane({ generation: 1, rounds: 2 }), 0, { fence: 1 }),
    ]);
    expect(results.filter((r) => r.status === "fulfilled")).toHaveLength(1);
  });

  it("stores a batch once, by the digest of its content", async () => {
    const store = open();
    expect(await store.putBatch(batch, { fence: 1 })).toEqual(batch);
    // The same batch sealed again later is the stored one.
    expect(await store.putBatch({ ...batch, sealedAt: "2026-12-10T13:00:00.000Z" }, { fence: 1 })).toEqual(batch);
    await expect(store.putBatch({ ...batch, headSha: "c".repeat(40) }, { fence: 1 })).rejects.toMatchObject({
      code: "CONFIG_INVALID",
    });
    expect(await store.getBatch(batch.batchId)).toEqual(batch);
  });
  it("stores a dispatch intent once; another intent for the batch conflicts", async () => {
    const store = open();
    expect(await store.getIntent(batch.batchId)).toBeUndefined();
    await store.putIntent(intent, { fence: 1 });
    // The same intent again, even built later, is a no-op that answers the stored one.
    expect(await store.putIntent({ ...intent, createdAt: "2026-12-10T12:05:00.000Z" }, { fence: 1 })).toEqual(intent);
    const changed = { ...intent, command: { ...intent.command, expectedWorkflowRevision: "rev-2" } };
    await expect(store.putIntent(changed, { fence: 1 })).rejects.toMatchObject({ code: "RETRY_CONFLICT" });
    expect(await store.getIntent(batch.batchId)).toEqual(intent);
    // An intent is stored before any receipt exists.
    await expect(
      store.putIntent(
        {
          ...intent,
          batchId: `sha256:${"e".repeat(64)}`,
          command: { ...intent.command, vars: { ...intent.command.vars, batchId: `sha256:${"e".repeat(64)}` } },
          receipt: { operationId: "op_1" },
        },
        { fence: 1 },
      ),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });

  it("fills a receipt once: it gains what it lacked and never changes what it said", async () => {
    const store = open();
    await expect(store.recordReceipt(batch.batchId, { operationId: "op_1" }, { fence: 1 })).rejects.toMatchObject({
      code: "CONFIG_INVALID",
    });
    await store.putIntent(intent, { fence: 1 });
    await store.recordReceipt(batch.batchId, { operationId: "op_1" }, { fence: 1 });
    const full = { operationId: "op_1", admissionId: "adm_1", runId: "run_1" };
    expect((await store.recordReceipt(batch.batchId, full, { fence: 1 })).receipt).toEqual(full);
    // The same receipt, or part of it, again is a no-op.
    expect((await store.recordReceipt(batch.batchId, { operationId: "op_1" }, { fence: 1 })).receipt).toEqual(full);
    await expect(store.recordReceipt(batch.batchId, { ...full, runId: "run_2" }, { fence: 1 })).rejects.toMatchObject({
      code: "RETRY_CONFLICT",
    });
    // A receipt on the intent does not make the intent itself a different one.
    expect(await store.putIntent(intent, { fence: 1 })).toEqual({ ...intent, receipt: full });
    expect((await store.getIntent(batch.batchId))?.receipt).toEqual(full);
  });
});

describe("feedbackBatchId", () => {
  it("changes with any part of the content and not with the seal time", () => {
    const id = feedbackBatchId(content);
    expect(id).toMatch(/^sha256:[0-9a-f]{64}$/);
    for (const patch of [
      { sequence: 2 },
      { headSha: "c".repeat(40) },
      { bindingRevision: 2 },
      { profileDigest: `sha256:${"e".repeat(64)}` },
      { ruleVersion: 2 },
      { events: [{ ...content.events[0]!, contentDigest: `sha256:${"f".repeat(64)}` }] },
    ])
      expect(feedbackBatchId({ ...content, ...patch })).not.toBe(id);
  });
});
