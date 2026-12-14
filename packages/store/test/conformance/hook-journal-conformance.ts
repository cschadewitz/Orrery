/**
 * The hook journal's conformance suite (#1937): what every backend's `HookJournal` guarantees.
 * Run against memory, file, and the files beside a SQLite store (`hook-journal-1937.test.ts`).
 * A durable backend's `reopen` is a new handle with nothing shared in memory, as a restarted
 * daemon has; the memory backend's is the same handle.
 */
import { describe, expect, it } from "vitest";
import { FakeClock, type LifecycleEvent } from "@orrery/core";
import { hookJournalId, type HookDeliveryOpen, type HookJournal } from "@orrery/store";

export interface HookJournalBackend {
  readonly name: string;
  readonly durable: boolean;
  create(clock: FakeClock): Promise<{
    journal: HookJournal;
    reopen: () => HookJournal;
    dispose: () => Promise<void>;
  }>;
}

export const RUN_ID = "run_01JF8Z6W3K2M4N5P6Q7R8S9T0V";
export const JOURNAL = hookJournalId("run", RUN_ID);
export const deliveryIdOf = (n: number) => `hd_${String(n).padStart(26, "0")}`;

export const opening = (n: number, extra: Partial<HookDeliveryOpen> = {}): HookDeliveryOpen => ({
  deliveryId: deliveryIdOf(n),
  hook: { ref: "daemon/notify", id: "notify" },
  event: "run.finished",
  cursor: { source: "run", key: RUN_ID, seq: n, index: 0 },
  runId: RUN_ID,
  ...extra,
});

const started: LifecycleEvent = {
  version: 1,
  name: "daemon.started",
  at: "2026-12-10T21:00:00.000Z",
  payload: {},
};

const code = (value: string) => expect.objectContaining({ code: value });

export function runHookJournalConformance(backend: HookJournalBackend): void {
  describe(`hook journal conformance: ${backend.name}`, () => {
    const withJournal = async (test: (j: Awaited<ReturnType<HookJournalBackend["create"]>>) => Promise<void>) => {
      const clock = new FakeClock(Date.UTC(2026, 11, 10, 21));
      const instance = await backend.create(clock);
      try {
        await test(instance);
      } finally {
        await instance.dispose();
      }
    };

    it("opens a delivery once: the same event again returns it, whatever state it reached", async () => {
      await withJournal(async ({ journal, reopen }) => {
        const first = await journal.open(JOURNAL, opening(1));
        expect(first).toMatchObject({ fresh: true, delivery: { state: "pending", attempts: 0, redeliveries: 0 } });
        await journal.start(JOURNAL, deliveryIdOf(1), 1);
        // A restart that sees the same event (and now another trust answer) records nothing new.
        const again = await reopen().open(JOURNAL, opening(1, { skipped: "untrusted" }));
        expect(again).toMatchObject({ fresh: false, delivery: { state: "running", attempts: 1 } });
        expect(await reopen().read(JOURNAL)).toHaveLength(2);
      });
    });

    it("refuses one delivery id for another event, hook or place, and writes nothing", async () => {
      await withJournal(async ({ journal }) => {
        await journal.open(JOURNAL, opening(1));
        for (const other of [
          opening(1, { hook: { ref: "daemon/other", id: "other" } }),
          opening(1, { event: "run.started" }),
          opening(1, { cursor: { source: "run", key: RUN_ID, seq: 2, index: 0 } }),
        ])
          await expect(journal.open(JOURNAL, other)).rejects.toThrow(code("RETRY_CONFLICT"));
        expect(await journal.read(JOURNAL)).toHaveLength(1);
      });
    });

    it("walks pending, running, pending again and one final state, and marks later attempts as redeliveries", async () => {
      await withJournal(async ({ journal, reopen }) => {
        const id = deliveryIdOf(2);
        await journal.open(JOURNAL, opening(2));
        const one = await journal.start(JOURNAL, id, 1);
        expect(one.delivery).toMatchObject({ state: "running", attempts: 1 });
        const retried = await journal.retry(JOURNAL, id, 1, {
          reason: "spawn",
          notBefore: "2026-12-10T21:00:01.000Z",
          outcome: { completion: "not-started" },
        });
        expect(retried.delivery).toMatchObject({
          state: "pending",
          reason: "spawn",
          notBefore: "2026-12-10T21:00:01.000Z",
        });
        await journal.start(JOURNAL, id, 2);
        const done = await journal.settle(JOURNAL, id, 2, { state: "succeeded", outcome: { durationMs: 3 } });
        expect(done.delivery).toMatchObject({ state: "succeeded", attempts: 2 });
        expect(done.delivery.reason).toBeUndefined();
        const records = await reopen().read(JOURNAL);
        expect(records.map((r) => r.type)).toEqual([
          "hook.delivery.opened",
          "hook.delivery.started",
          "hook.delivery.retried",
          "hook.delivery.started",
          "hook.delivery.settled",
        ]);
        expect(records.filter((r) => r.type === "hook.delivery.started").map((r) => r.redelivery)).toEqual([
          false,
          true,
        ]);
        expect(records.map((r) => r.seq)).toEqual([0, 1, 2, 3, 4]);
      });
    });

    it("keeps exactly one final state: a second, different one is refused and the same one is replayed", async () => {
      await withJournal(async ({ journal, reopen }) => {
        const id = deliveryIdOf(3);
        await journal.open(JOURNAL, opening(3));
        await journal.start(JOURNAL, id, 1);
        await journal.settle(JOURNAL, id, 1, { state: "failed", reason: "completion-unverified" });
        await expect(journal.settle(JOURNAL, id, 1, { state: "succeeded" })).rejects.toThrow(code("RETRY_CONFLICT"));
        await expect(journal.settle(JOURNAL, id, 1, { state: "skipped", reason: "untrusted" })).rejects.toThrow(
          code("RETRY_CONFLICT"),
        );
        await expect(journal.start(JOURNAL, id, 2)).rejects.toThrow(code("REVISION_STALE"));
        const replay = await reopen().settle(JOURNAL, id, 1, { state: "failed", reason: "completion-unverified" });
        expect(replay).toMatchObject({ fresh: false, delivery: { state: "failed", reason: "completion-unverified" } });
        const finals = (await reopen().read(JOURNAL)).filter((r) => r.type === "hook.delivery.settled");
        expect(finals).toHaveLength(1);
      });
    });

    it("allows at most five attempts, and counts a crash's redelivery", async () => {
      await withJournal(async ({ journal }) => {
        const id = deliveryIdOf(4);
        await journal.open(JOURNAL, opening(4));
        await journal.start(JOURNAL, id, 1);
        const interrupted = await journal.retry(JOURNAL, id, 1, { reason: "interrupted" });
        expect(interrupted.delivery).toMatchObject({ state: "pending", reason: "interrupted" });
        expect((await journal.start(JOURNAL, id, 2)).delivery.redeliveries).toBe(1);
        for (let attempt = 2; attempt < 5; attempt++) {
          await journal.retry(JOURNAL, id, attempt, { reason: "timeout" });
          await journal.start(JOURNAL, id, attempt + 1);
        }
        await expect(journal.retry(JOURNAL, id, 5, { reason: "timeout" })).rejects.toThrow(code("REVISION_STALE"));
        await expect(journal.start(JOURNAL, id, 6)).rejects.toThrow(code("INTERNAL"));
        const failed = await journal.settle(JOURNAL, id, 5, { state: "failed", reason: "timeout" });
        expect(failed.delivery).toMatchObject({ state: "failed", attempts: 5, redeliveries: 1 });
      });
    });

    it("refuses what its fold does not allow, and writes nothing", async () => {
      await withJournal(async ({ journal }) => {
        const id = deliveryIdOf(5);
        await expect(journal.start(JOURNAL, id, 1)).rejects.toThrow(code("REVISION_STALE"));
        await journal.open(JOURNAL, opening(5));
        await expect(journal.settle(JOURNAL, id, 0, { state: "succeeded" })).rejects.toThrow(code("REVISION_STALE"));
        await expect(journal.start(JOURNAL, id, 2)).rejects.toThrow(code("REVISION_STALE"));
        await expect(journal.retry(JOURNAL, id, 1, { reason: "spawn" })).rejects.toThrow(code("REVISION_STALE"));
        // Skipped from pending: nothing ran, so nothing is attempted.
        await journal.settle(JOURNAL, id, 0, { state: "skipped", reason: "program-changed" });
        const skipped = await journal.open(JOURNAL, opening(6, { skipped: "backlog" }));
        expect(skipped.delivery).toMatchObject({ state: "skipped", reason: "backlog", attempts: 0 });
        await expect(journal.start(JOURNAL, deliveryIdOf(6), 1)).rejects.toThrow(code("REVISION_STALE"));
        expect(await journal.read(JOURNAL)).toHaveLength(3);
      });
    });

    it("refuses a gate event, a free-text reason or a malformed id before any I/O", async () => {
      await withJournal(async ({ journal }) => {
        await expect(journal.open(JOURNAL, opening(7, { event: "tool.pre" as never }))).rejects.toThrow(
          code("INTERNAL"),
        );
        await expect(journal.open(JOURNAL, opening(7, { deliveryId: "hd_not-an-id" }))).rejects.toThrow(
          code("INTERNAL"),
        );
        await journal.open(JOURNAL, opening(7));
        await journal.start(JOURNAL, deliveryIdOf(7), 1);
        await expect(
          journal.settle(JOURNAL, deliveryIdOf(7), 1, { state: "failed", reason: "boom: secret-value" as never }),
        ).rejects.toThrow(code("INTERNAL"));
        await expect(journal.open("../escape", opening(8))).rejects.toThrow(code("INTERNAL"));
        expect(await journal.read(JOURNAL)).toHaveLength(2);
      });
    });

    it("leaves the journal as it was when the guard refuses, a replay included", async () => {
      await withJournal(async ({ journal }) => {
        await journal.open(JOURNAL, opening(9));
        const before = await journal.read(JOURNAL);
        const guard = () => {
          throw new Error("lease lost");
        };
        await expect(journal.start(JOURNAL, deliveryIdOf(9), 1, { guard })).rejects.toThrow("lease lost");
        await expect(journal.open(JOURNAL, opening(9), { guard })).rejects.toThrow("lease lost");
        await expect(
          journal.open(JOURNAL, opening(10), { guard: async () => Promise.reject(new Error("no")) }),
        ).rejects.toThrow("no");
        expect(await journal.read(JOURNAL)).toEqual(before);
      });
    });

    it("keeps a daemon-level event whole, and only that", async () => {
      await withJournal(async ({ journal, reopen }) => {
        const daemon = hookJournalId("daemon", "boot-1");
        expect(daemon).toBe("daemon");
        const opened = await journal.open(daemon, {
          deliveryId: deliveryIdOf(11),
          hook: { ref: "daemon/hello", id: "hello" },
          event: "daemon.started",
          cursor: { source: "daemon", key: "boot-1", seq: 0, index: 0 },
          lifecycle: started,
        });
        expect(opened.delivery.lifecycle).toEqual(started);
        expect((await reopen().deliveries(daemon))[0]?.lifecycle).toEqual(started);
        await expect(
          journal.open(JOURNAL, opening(12, { lifecycle: { ...started, name: "run.finished" } as never })),
        ).rejects.toThrow();
        await expect(
          journal.open(daemon, {
            deliveryId: deliveryIdOf(13),
            hook: { ref: "daemon/hello", id: "hello" },
            event: "daemon.started",
            cursor: { source: "daemon", key: "boot-1", seq: 1, index: 0 },
          }),
        ).rejects.toThrow(code("REVISION_STALE"));
      });
    });

    it("names journals portably and lists them", async () => {
      await withJournal(async ({ journal, reopen }) => {
        expect(hookJournalId("run", RUN_ID)).toMatch(/^run-[0-9a-f]{40}$/);
        expect(hookJournalId("run", RUN_ID)).toBe(JOURNAL);
        expect(hookJournalId("plan", "Plan")).not.toBe(hookJournalId("plan", "plan"));
        expect(await journal.list()).toEqual([]);
        expect(await journal.read(JOURNAL)).toEqual([]);
        await journal.open(JOURNAL, opening(14));
        await journal.open(hookJournalId("plan", "p1"), opening(15, { event: "plan.changed", runId: undefined }));
        expect(await reopen().list()).toEqual([JOURNAL, hookJournalId("plan", "p1")].sort());
      });
    });

    it("hands out copies: changing one changes nothing stored", async () => {
      await withJournal(async ({ journal }) => {
        const input = opening(16);
        const { delivery } = await journal.open(JOURNAL, input);
        (delivery.cursor as { seq: number }).seq = 99;
        (input.cursor as { seq: number }).seq = 98;
        expect((await journal.deliveries(JOURNAL))[0]?.cursor.seq).toBe(16);
      });
    });

    if (backend.durable)
      it("survives a restart: a new handle reads every acknowledged change", async () => {
        await withJournal(async ({ journal, reopen }) => {
          await journal.open(JOURNAL, opening(17));
          await journal.start(JOURNAL, deliveryIdOf(17), 1);
          const after = await reopen().deliveries(JOURNAL);
          expect(after).toMatchObject([{ deliveryId: deliveryIdOf(17), state: "running", attempts: 1 }]);
        });
      });

    it("reopens a failed delivery under its own id (#1944): a new round from the attempt it failed on", async () => {
      await withJournal(async ({ journal, reopen }) => {
        const id = deliveryIdOf(9);
        await journal.open(JOURNAL, opening(9));
        await journal.start(JOURNAL, id, 1);
        await journal.settle(JOURNAL, id, 1, { state: "failed", reason: "completion-unverified" });
        // Only from failed, in the next round, with the attempts it has.
        await expect(journal.reopen(JOURNAL, id, { round: 2, attempts: 1 })).rejects.toThrow(code("REVISION_STALE"));
        await expect(journal.reopen(JOURNAL, id, { round: 1, attempts: 0 })).rejects.toThrow(code("REVISION_STALE"));
        const reopened = await journal.reopen(JOURNAL, id, { round: 1, attempts: 1 });
        expect(reopened).toMatchObject({
          fresh: true,
          delivery: { deliveryId: id, state: "pending", attempts: 1, reopened: 1 },
        });
        expect(reopened.delivery.reason).toBeUndefined();
        // The same reopen again is a replay; the earlier round's end replays as itself.
        expect(await reopen().reopen(JOURNAL, id, { round: 1, attempts: 1 })).toMatchObject({ fresh: false });
        expect(
          await reopen().settle(JOURNAL, id, 1, { state: "failed", reason: "completion-unverified" }),
        ).toMatchObject({ fresh: false });
        expect((await reopen().deliveries(JOURNAL))[0]).toMatchObject({ state: "pending" });
        const two = await journal.start(JOURNAL, id, 2);
        expect(two.delivery).toMatchObject({ state: "running", attempts: 2 });
        const done = await journal.settle(JOURNAL, id, 2, { state: "succeeded" });
        expect(done.delivery).toMatchObject({ state: "succeeded", reopened: 1 });
        const records = await reopen().read(JOURNAL);
        expect(records.map((r) => r.type)).toEqual([
          "hook.delivery.opened",
          "hook.delivery.started",
          "hook.delivery.settled",
          "hook.delivery.reopened",
          "hook.delivery.started",
          "hook.delivery.settled",
        ]);
        expect(records.find((r) => r.type === "hook.delivery.started" && r.attempt === 2)).toMatchObject({
          redelivery: true,
        });
        // A succeeded delivery is not reopened.
        await expect(journal.reopen(JOURNAL, id, { round: 2, attempts: 2 })).rejects.toThrow(code("REVISION_STALE"));
      });
    });

    it("does not reopen a delivery with no attempt left", async () => {
      await withJournal(async ({ journal }) => {
        const id = deliveryIdOf(10);
        await journal.open(JOURNAL, opening(10));
        for (let attempt = 1; attempt <= 5; attempt++) {
          await journal.start(JOURNAL, id, attempt);
          if (attempt < 5) await journal.retry(JOURNAL, id, attempt, { reason: "spawn" });
        }
        await journal.settle(JOURNAL, id, 5, { state: "failed", reason: "spawn" });
        // Five attempts is the most a delivery has: the change itself is refused before any I/O.
        await expect(journal.reopen(JOURNAL, id, { round: 1, attempts: 5 })).rejects.toThrow();
        expect(await journal.read(JOURNAL)).toHaveLength(11);
      });
    });
  });
}
