// Feedback lanes and sealed batches (#452; incubating `feedback-triggers`, #1852): compare-and-swap
// on the generation, a fence a stale writer cannot pass, and write-once batches.
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { FeedbackBatch, FeedbackLane } from "@orrery/core";
import { InMemoryDocumentStore, JsonFileDocumentStore } from "../src/document-store.js";
import { sqliteCollection } from "../src/sqlite/stores.js";
import {
  feedbackBatchId,
  FeedbackLaneStore,
  StoredFeedbackBatchSchema,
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

let dir: string;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-feedback-lanes-"));
});
afterEach(async () => {
  await rm(dir, { recursive: true, force: true });
});

const backends: [string, () => FeedbackLaneStore][] = [
  ["memory", () => new FeedbackLaneStore(new InMemoryDocumentStore(), new InMemoryDocumentStore())],
  [
    "file",
    () =>
      new FeedbackLaneStore(
        new JsonFileDocumentStore(join(dir, "lanes.json"), StoredFeedbackLaneSchema),
        new JsonFileDocumentStore(join(dir, "batches.json"), StoredFeedbackBatchSchema),
      ),
  ],
  [
    "sqlite",
    () =>
      new FeedbackLaneStore(
        sqliteCollection(dir, "feedback-lanes", StoredFeedbackLaneSchema),
        sqliteCollection(dir, "feedback-batches", StoredFeedbackBatchSchema),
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
