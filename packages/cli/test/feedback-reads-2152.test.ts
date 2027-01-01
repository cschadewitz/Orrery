/**
 * The trigger reads `orrery serve` answers with the flag on (#2152): `triggers.list` and
 * `triggers.get` over the stores the production pipeline writes, read without writing, with the
 * poller's health and the pipeline's changes.
 */
import { mkdtemp, readdir, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { triggersModel } from "@orrery/daemon";
import { feedbackEffectIds } from "@orrery/engine";
import type { IntakeHealth } from "@orrery/integrations/github";
import { FileFeedbackBindingStore, jsonlIntakeJournal, ProtectedIntakePayloadStore } from "@orrery/store";
import { feedbackReads, triggerSourceHealth } from "../src/feedback-reads.js";
import { BINDING_ID, createFeedbackWorld, openFeedbackDaemon } from "./feedback-pipeline-fixture.js";

const cleanup: (() => Promise<unknown>)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "feedback-triggers"));
afterEach(async () => {
  for (const done of cleanup.splice(0).reverse()) await done();
  vi.unstubAllEnvs();
});

/** Every file under `dir` with its size and modification time: what a write would change. */
async function snapshot(dir: string): Promise<Record<string, string>> {
  const out: Record<string, string> = {};
  for (const entry of await readdir(dir, { recursive: true, withFileTypes: true })) {
    if (!entry.isFile()) continue;
    const path = join(entry.parentPath, entry.name);
    const s = await stat(path);
    out[path] = `${s.size}:${s.mtimeMs}`;
  }
  return out;
}

const SLOW = 120_000;

describe("the trigger reads serve answers", () => {
  it(
    "shows a held lane with its batch, run and effects, from the stores, and writes nothing",
    async () => {
      const w = await createFeedbackWorld();
      cleanup.push(() => w.close());
      const d = await openFeedbackDaemon(w, { fence: 1 });
      cleanup.push(() => d.close());
      await d.cycle();
      w.github.submitReview(w.repositoryId, w.prNumber, { userId: w.reviewerId, state: "CHANGES_REQUESTED" });
      const { sealed } = await d.cycle();
      const batchId = (sealed[0] as { batch: { batchId: string } }).batch.batchId;
      const [run] = await d.runs();

      const before = await snapshot(w.configDir);
      const model = triggersModel({ source: d.reads.source });
      const { triggers } = await model.list();
      expect(triggers).toEqual([
        expect.objectContaining({
          bindingId: BINDING_ID,
          state: "enabled",
          lanes: { held: 1 },
          events: expect.objectContaining({ accepted: 1 }),
          source: expect.objectContaining({ state: "healthy" }),
        }),
      ]);
      const { trigger } = await model.get({ bindingId: BINDING_ID, laneStates: ["held"] });
      const ids = feedbackEffectIds(batchId);
      expect(trigger.laneViews).toEqual([
        expect.objectContaining({
          prNumber: w.prNumber,
          state: "held",
          reason: "verify-provisional",
          batches: [
            expect.objectContaining({
              batchId,
              dispatch: expect.objectContaining({ runId: run!.id }),
              effects: [
                expect.objectContaining({
                  effectId: ids.push,
                  kind: "push",
                  outcome: expect.objectContaining({ outcome: "held", reason: "verify-provisional" }),
                }),
                expect.objectContaining({
                  effectId: ids.comment,
                  kind: "comment",
                  outcome: expect.objectContaining({ outcome: "success" }),
                }),
              ],
            }),
          ],
        }),
      ]);
      // A run is a trigger's only when a dispatch intent recorded it as its admitted run.
      expect(await model.withTriggers([{ id: run!.id }, { id: "run-unrelated" }])).toEqual([
        {
          id: run!.id,
          trigger: { bindingId: BINDING_ID, repositoryId: w.repositoryId, prNumber: w.prNumber, batchId },
        },
        { id: "run-unrelated" },
      ]);
      // The pipeline said which pull request's lane it moved.
      expect(d.changes).toContainEqual(
        expect.objectContaining({ bindingId: BINDING_ID, kind: "lane", prNumber: w.prNumber }),
      );
      // Reader paths never write.
      expect(await snapshot(w.configDir)).toEqual(before);
    },
    SLOW,
  );

  it("reads empty stores as empty, and creates nothing", async () => {
    const root = await mkdtemp(join(tmpdir(), "orrery-feedback-reads-"));
    cleanup.push(() => rm(root, { recursive: true, force: true }));
    const reads = feedbackReads({
      storeDir: join(root, "store"),
      workspaceId: "ws_1",
      bindings: FileFeedbackBindingStore.forConfigDir(root),
      journal: jsonlIntakeJournal(join(root, "store")),
      payloads: new ProtectedIntakePayloadStore(join(root, "store")),
    });
    const model = triggersModel({ source: reads.source });
    expect((await model.list()).triggers).toEqual([]);
    await expect(model.get({ bindingId: "fb_none" })).rejects.toMatchObject({ code: "TRIGGER_NOT_FOUND" });
    expect(await reads.source.effects(`sha256:${"a".repeat(64)}`)).toEqual([]);
    expect(await reads.source.runTriggers(["run-1"])).toEqual(new Map());
    expect(await readdir(root)).toEqual([]);
  });

  it("says the poller's health in the protocol's words, unknown until it has polled", async () => {
    const base: IntakeHealth = { bindingId: "fb_1", repositoryId: 1, state: "ok", nextScanAt: "x", failures: 0 };
    expect(triggerSourceHealth(base)).toMatchObject({ state: "healthy", dropped: 0, saturatedPrs: 0 });
    expect(triggerSourceHealth({ ...base, state: "enrolling" }).state).toBe("healthy");
    expect(triggerSourceHealth({ ...base, state: "backoff" }).state).toBe("backoff");
    expect(
      triggerSourceHealth({ ...base, state: "saturated", saturated: { pullRequests: false, prNumbers: [4, 5] } }),
    ).toMatchObject({ state: "saturated", saturatedPrs: 2 });
    expect(triggerSourceHealth({ ...base, state: "blocked", reason: "source-secret-unavailable" })).toMatchObject({
      state: "failing",
      reason: "source-secret-unavailable",
    });
    const root = await mkdtemp(join(tmpdir(), "orrery-feedback-reads-"));
    cleanup.push(() => rm(root, { recursive: true, force: true }));
    const reads = feedbackReads({
      storeDir: root,
      workspaceId: "ws_1",
      bindings: FileFeedbackBindingStore.forConfigDir(root),
      journal: jsonlIntakeJournal(root),
      payloads: new ProtectedIntakePayloadStore(root),
    });
    expect(await reads.source.health("fb_1")).toBeUndefined();
    reads.attachHealth(() => [base]);
    expect(await reads.source.health("fb_1")).toMatchObject({ state: "healthy" });
  });
});
