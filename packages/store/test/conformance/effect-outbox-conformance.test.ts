/**
 * Conformance for the effect outbox (`effect-outbox.ts`, #1852): one immutable intent per effect,
 * at most one settled outcome, `uncertain` kept but never settling, run on memory, file and
 * SQLite. Two `inbox()` handles on one durable root stand in for two processes.
 */
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import type { FeedbackEffectIntent, FeedbackEffectOutcome } from "@orrery/core";
import {
  EffectOutbox,
  FeedbackEffectRecordSchema,
  feedbackOutboxId,
  type FeedbackEffectOutbox,
  type FeedbackEffectRecord,
} from "@orrery/store";
import { fileBackend, memoryBackend, sqliteBackend, type BackendInstance } from "./backend.js";

const BATCH = `sha256:${"b".repeat(64)}`;
const lane = { workspaceId: "ws", repositoryId: 42, prNumber: 7 };
const push = (effectId = "push-1", over: Partial<FeedbackEffectIntent> = {}): FeedbackEffectIntent =>
  ({
    v: 1,
    effectId,
    batchId: BATCH,
    runId: "run-1",
    lane,
    createdAt: "2026-12-10T00:00:00.000Z",
    kind: "push",
    ref: "refs/heads/feature",
    expectedHead: "a".repeat(40),
    candidate: "c".repeat(40),
    ...over,
  }) as FeedbackEffectIntent;
const comment = (effectId = "comment-1"): FeedbackEffectIntent => ({
  v: 1,
  effectId,
  batchId: BATCH,
  runId: "run-1",
  lane,
  createdAt: "2026-12-10T00:00:00.000Z",
  kind: "comment",
  bodyDigest: `sha256:${"d".repeat(64)}`,
});
const at = "2026-12-10T00:01:00.000Z";
const pushed = (effectId = "push-1", remoteHead = "c".repeat(40)): FeedbackEffectOutcome => ({
  v: 1,
  kind: "push",
  effectId,
  outcome: "success",
  remoteHead,
  at,
});
const uncertain = (effectId = "push-1", kind: "push" | "comment" = "push"): FeedbackEffectOutcome => ({
  v: 1,
  kind,
  effectId,
  outcome: "uncertain",
  reason: "effect-uncertain",
  at,
});

for (const backend of [memoryBackend, fileBackend, sqliteBackend]) {
  describe(`effect outbox conformance: ${backend.name}`, () => {
    const open: BackendInstance[] = [];
    const create = async () => {
      const instance = await backend.create();
      open.push(instance);
      return instance;
    };
    const outboxOf = (b: BackendInstance): FeedbackEffectOutbox =>
      new EffectOutbox(b.inbox<FeedbackEffectRecord>("effects", FeedbackEffectRecordSchema));
    const id = feedbackOutboxId(42);

    afterEach(async () => {
      for (const instance of open.splice(0)) await instance.dispose();
    });

    it("keeps one immutable intent per effect: the same intent replays, another is a conflict", async () => {
      const b = await create();
      const outbox = outboxOf(b);
      expect(await outbox.recordIntent(id, push())).toEqual({ intent: push(), fresh: true });
      // A replay after a crash rebuilds the intent with a new time: the stored one is returned.
      const again = await outboxOf(b).recordIntent(id, push("push-1", { createdAt: "2026-12-11T00:00:00.000Z" }));
      expect(again).toEqual({ intent: push(), fresh: false });
      await expect(outbox.recordIntent(id, push("push-1", { candidate: "e".repeat(40) }))).rejects.toMatchObject({
        code: "RETRY_CONFLICT",
        details: { reason: "key-conflict" },
      });
      expect(await outbox.get(id, "push-1")).toEqual({ intent: push(), state: "pending", seq: 0 });
    });

    it("settles an effect once: the same outcome replays, another is a conflict", async () => {
      const b = await create();
      const outbox = outboxOf(b);
      await outbox.recordIntent(id, push());
      expect(await outbox.recordOutcome(id, pushed())).toEqual({ outcome: pushed(), fresh: true });
      expect(await outboxOf(b).recordOutcome(id, { ...pushed(), at: "2026-12-12T00:00:00.000Z" })).toEqual({
        outcome: pushed(),
        fresh: false,
      });
      await expect(
        outbox.recordOutcome(id, {
          v: 1,
          kind: "push",
          effectId: "push-1",
          outcome: "failed",
          reason: "head-moved",
          at,
        }),
      ).rejects.toMatchObject({ code: "RETRY_CONFLICT" });
      expect(await outbox.get(id, "push-1")).toMatchObject({ state: "success", outcome: pushed() });
    });

    it("refuses an outcome with no intent, or of another kind, writing nothing", async () => {
      const b = await create();
      const outbox = outboxOf(b);
      await expect(outbox.recordOutcome(id, pushed())).rejects.toMatchObject({
        code: "INBOX_INVALID",
        details: { reason: "effect-unknown" },
      });
      await outbox.recordIntent(id, comment());
      await expect(outbox.recordOutcome(id, pushed("comment-1"))).rejects.toMatchObject({
        code: "INBOX_INVALID",
        details: { reason: "effect-kind" },
      });
      expect(await outbox.list(id)).toEqual([{ intent: comment(), state: "pending", seq: 0 }]);
    });

    it("keeps the first uncertain record, lets the effect settle after it, and not before it", async () => {
      const b = await create();
      const outbox = outboxOf(b);
      await outbox.recordIntent(id, push());
      expect(await outbox.recordOutcome(id, uncertain())).toEqual({ outcome: uncertain(), fresh: true });
      const later = { ...uncertain(), reason: "provider-refused" as const };
      expect(await outboxOf(b).recordOutcome(id, later)).toEqual({ outcome: uncertain(), fresh: false });
      expect(await outbox.get(id, "push-1")).toMatchObject({ state: "uncertain", uncertain: uncertain() });
      expect(await outbox.list(id, { open: true })).toHaveLength(1);

      await outbox.recordOutcome(id, pushed());
      expect(await outbox.get(id, "push-1")).toMatchObject({
        state: "success",
        outcome: pushed(),
        uncertain: uncertain(),
      });
      expect(await outbox.list(id, { open: true })).toEqual([]);

      await outbox.recordIntent(id, push("push-2"));
      await outbox.recordOutcome(id, {
        v: 1,
        kind: "push",
        effectId: "push-2",
        outcome: "failed",
        reason: "head-moved",
        at,
      });
      await expect(outbox.recordOutcome(id, uncertain("push-2"))).rejects.toMatchObject({
        code: "REVISION_STALE",
        details: { reason: "effect-settled" },
      });
    });

    it("lists effects in intent order, filtered by state and by intent", async () => {
      const b = await create();
      const outbox = outboxOf(b);
      await outbox.recordIntent(id, push());
      await outbox.recordIntent(id, comment());
      await outbox.recordOutcome(id, pushed());
      expect((await outbox.list(id)).map((v) => [v.intent.effectId, v.state])).toEqual([
        ["push-1", "success"],
        ["comment-1", "pending"],
      ]);
      expect((await outbox.list(id, { open: true })).map((v) => v.intent.effectId)).toEqual(["comment-1"]);
      expect((await outbox.list(id, { where: (i) => i.kind === "push" })).map((v) => v.intent.effectId)).toEqual([
        "push-1",
      ]);
      expect(await outbox.list(feedbackOutboxId(43))).toEqual([]);
      expect(await outbox.outboxes()).toEqual([id]);
    });

    it("writes only under the current fence once the outbox has one", async () => {
      const b = await create();
      const inbox = b.inbox<FeedbackEffectRecord>("effects", FeedbackEffectRecordSchema);
      const outbox = new EffectOutbox(inbox);
      const a = await inbox.acquireFence(id, "publisher-a");
      await outbox.recordIntent(id, push(), { fence: a });
      await inbox.acquireFence(id, "publisher-b");
      for (const write of [
        () => outbox.recordIntent(id, comment(), { fence: a }),
        () => outbox.recordOutcome(id, pushed(), { fence: a }),
        () => outbox.recordOutcome(id, uncertain(), { fence: a }),
      ])
        await expect(write()).rejects.toMatchObject({ code: "REVISION_STALE", details: { reason: "fence-stale" } });
      expect(await outbox.get(id, "push-1")).toMatchObject({ state: "pending" });
    });

    it("keeps a caller's expectedSeq on an uncertain record: a stale one writes nothing", async () => {
      const b = await create();
      const outbox = outboxOf(b);
      await outbox.recordIntent(id, push());
      // The caller checked the outbox at seq 1; another effect landed since.
      await outboxOf(b).recordIntent(id, comment());
      await expect(outbox.recordOutcome(id, uncertain(), { expectedSeq: 1 })).rejects.toMatchObject({
        code: "REVISION_STALE",
        details: { reason: "moved", expectedSeq: 1, nextSeq: 2 },
      });
      expect(await outbox.get(id, "push-1")).toMatchObject({ state: "pending" });
      // At the current revision it writes, exactly there.
      expect(await outbox.recordOutcome(id, uncertain(), { expectedSeq: 2 })).toEqual({
        outcome: uncertain(),
        fresh: true,
      });
      expect((await b.inbox<FeedbackEffectRecord>("effects", FeedbackEffectRecordSchema).state(id)).nextSeq).toBe(3);
    });

    it("replays an uncertain record only at the caller's revision", async () => {
      const b = await create();
      const outbox = outboxOf(b);
      await outbox.recordIntent(id, push());
      await outbox.recordOutcome(id, uncertain(), { expectedSeq: 1 });
      // The same call again (a lost acknowledgement): the marker is the write that revision described.
      expect(await outbox.recordOutcome(id, uncertain(), { expectedSeq: 1 })).toEqual({
        outcome: uncertain(),
        fresh: false,
      });
      // At the current revision, too.
      expect(await outbox.recordOutcome(id, uncertain(), { expectedSeq: 2 })).toMatchObject({ fresh: false });
      // A caller that checked before the marker, or one that is behind later writes, is stale.
      await expect(outbox.recordOutcome(id, uncertain(), { expectedSeq: 0 })).rejects.toMatchObject({
        code: "REVISION_STALE",
        details: { reason: "moved" },
      });
      await outbox.recordIntent(id, comment());
      await expect(outbox.recordOutcome(id, uncertain(), { expectedSeq: 2 })).rejects.toMatchObject({
        code: "REVISION_STALE",
        details: { reason: "moved" },
      });
    });

    it("refuses an uncertain record on a settled effect even at the caller's revision", async () => {
      const b = await create();
      const outbox = outboxOf(b);
      await outbox.recordIntent(id, push());
      await outbox.recordOutcome(id, pushed());
      await expect(outbox.recordOutcome(id, uncertain(), { expectedSeq: 2 })).rejects.toMatchObject({
        code: "REVISION_STALE",
        details: { reason: "effect-settled" },
      });
    });

    it("checks the fence on an uncertain replay, as on a write", async () => {
      const b = await create();
      const inbox = b.inbox<FeedbackEffectRecord>("effects", FeedbackEffectRecordSchema);
      const outbox = new EffectOutbox(inbox);
      const a = await inbox.acquireFence(id, "publisher-a");
      await outbox.recordIntent(id, push(), { fence: a });
      expect(await outbox.recordOutcome(id, uncertain(), { fence: a })).toMatchObject({ fresh: true });
      expect(await outbox.recordOutcome(id, uncertain(), { fence: a })).toMatchObject({ fresh: false });
      // No fence, and a fence lost to another publisher, are both refused on the replay.
      await expect(outbox.recordOutcome(id, uncertain())).rejects.toMatchObject({
        code: "REVISION_STALE",
        details: { reason: "fence-required" },
      });
      const next = await inbox.acquireFence(id, "publisher-b");
      await expect(outbox.recordOutcome(id, uncertain(), { fence: a })).rejects.toMatchObject({
        code: "REVISION_STALE",
        details: { reason: "fence-stale" },
      });
      expect(await outbox.recordOutcome(id, uncertain(), { fence: next })).toMatchObject({ fresh: false });
    });

    it("lets exactly one of two concurrent, different settled outcomes win, across handles", async () => {
      const b = await create();
      await outboxOf(b).recordIntent(id, push());
      const failed: FeedbackEffectOutcome = {
        v: 1,
        kind: "push",
        effectId: "push-1",
        outcome: "failed",
        reason: "head-moved",
        at,
      };
      const results = await Promise.allSettled([
        outboxOf(b).recordOutcome(id, pushed()),
        outboxOf(b).recordOutcome(id, failed),
      ]);
      expect(results.filter((r) => r.status === "fulfilled")).toHaveLength(1);
      const view = await outboxOf(b).get(id, "push-1");
      expect(view?.state === "success" || view?.state === "failed").toBe(true);
    });

    it("refuses an outbox id that is not a repository id", () => {
      expect(() => feedbackOutboxId(0)).toThrow();
      expect(() => feedbackOutboxId(1.5)).toThrow();
    });

    // Another writer wrote its whole record and lost the newline (and its acknowledgement). The
    // inbox refuses to append behind it (`tail-unsettled`); the outbox settles it under the
    // caller's own fence and guard and decides the write again against it.
    if (backend === fileBackend) {
      const fileOf = (b: BackendInstance) => join(b.dir!, "effects", `${id}.jsonl`);
      /** Write `records` through the outbox, then take the newline off the last one. */
      const unsettledTail = async (b: BackendInstance) => {
        const text = await readFile(fileOf(b), "utf8");
        await writeFile(fileOf(b), text.slice(0, -1));
      };

      it("settles another writer's unterminated outcome, then replays the same outcome", async () => {
        const b = await create();
        await outboxOf(b).recordIntent(id, push());
        await outboxOf(b).recordOutcome(id, pushed());
        await unsettledTail(b);
        // Not committed: readers do not see it yet.
        expect((await outboxOf(b).get(id, "push-1"))?.state).toBe("pending");
        expect(await outboxOf(b).recordOutcome(id, pushed())).toEqual({ outcome: pushed(), fresh: false });
        expect((await readFile(fileOf(b), "utf8")).endsWith("\n")).toBe(true);
        expect(await outboxOf(b).get(id, "push-1")).toMatchObject({ state: "success", outcome: pushed() });
      });

      it("refuses a conflicting outcome once the unterminated one is settled, and an uncertain behind it", async () => {
        const b = await create();
        await outboxOf(b).recordIntent(id, push());
        await outboxOf(b).recordOutcome(id, pushed());
        await unsettledTail(b);
        await expect(
          outboxOf(b).recordOutcome(id, {
            v: 1,
            kind: "push",
            effectId: "push-1",
            outcome: "failed",
            reason: "head-moved",
            at,
          }),
        ).rejects.toMatchObject({ code: "RETRY_CONFLICT" });
        expect((await outboxOf(b).get(id, "push-1"))?.state).toBe("success");

        const c = await create();
        await outboxOf(c).recordIntent(id, push());
        await outboxOf(c).recordOutcome(id, pushed());
        await unsettledTail(c);
        await expect(outboxOf(c).recordOutcome(id, uncertain())).rejects.toMatchObject({
          code: "REVISION_STALE",
          details: { reason: "effect-settled" },
        });
      });

      it("settles only under the current fence and guard: a refused settle changes no byte", async () => {
        const b = await create();
        const inbox = b.inbox<FeedbackEffectRecord>("effects", FeedbackEffectRecordSchema);
        const stale = await inbox.acquireFence(id, "old");
        const current = await inbox.acquireFence(id, "new");
        await outboxOf(b).recordIntent(id, push(), { fence: current });
        await outboxOf(b).recordOutcome(id, pushed(), { fence: current });
        await unsettledTail(b);
        const before = await readFile(fileOf(b), "utf8");
        await expect(outboxOf(b).recordIntent(id, comment(), { fence: stale })).rejects.toMatchObject({
          code: "REVISION_STALE",
        });
        const refuse = () => Promise.reject(new Error("lease lost"));
        await expect(outboxOf(b).recordIntent(id, comment(), { fence: current, guard: refuse })).rejects.toThrow(
          "lease lost",
        );
        expect(await readFile(fileOf(b), "utf8")).toBe(before);
        // The holder settles it and appends behind it.
        expect(await outboxOf(b).recordIntent(id, comment(), { fence: current })).toMatchObject({ fresh: true });
        expect((await outboxOf(b).list(id)).map((v) => [v.intent.effectId, v.state])).toEqual([
          ["push-1", "success"],
          ["comment-1", "pending"],
        ]);
      });
    }
  });
}
