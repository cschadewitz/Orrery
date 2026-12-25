/**
 * Conformance for the intake journal (`intake-journal.ts`; #450, feedback triggers #1852): unique
 * observations by `(repositoryId, kind, nativeId, contentDigest)`, the observation sequence,
 * tombstones, checkpoints after the records they cover, consumer cursors and fencing, run against
 * every backend. `store-conformance.test.ts` calls it for memory, file and SQLite. Two journal
 * handles on one durable root stand in for two processes.
 */
import { readFile, readdir, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  INTAKE_JOURNAL_DIR,
  InboxIntakeJournal,
  IntakeRecordSchema,
  intakeEventId,
  type IntakeJournal,
  type IntakeObservation,
} from "@orrery/store";
import type { BackendInstance, ConformanceBackend } from "./backend.js";

const REPO = 2_000;
const SHA = "a".repeat(40);
const OTHER_SHA = "b".repeat(40);
const digest = (n: number) => `sha256:${n.toString(16).padStart(64, "0")}`;

/** A review observation; `n` varies its content digest. */
export function reviewObservation(
  nativeId: number,
  n = 1,
  overrides: Partial<IntakeObservation> = {},
): IntakeObservation {
  return {
    v: 1,
    source: { provider: "github", bindingId: "b1", repositoryId: REPO },
    subject: { prNumber: 7, prNodeId: "PR_7" },
    kind: "review",
    nativeId,
    reviewState: "CHANGES_REQUESTED",
    actor: { id: 101, login: "reviewer", type: "user" },
    headSha: SHA,
    contentDigest: digest(n),
    payloadRef: `payload-${nativeId}-${n}`,
    state: "accepted",
    ...overrides,
  };
}

export function runIntakeJournalConformance(backend: ConformanceBackend): void {
  const durable = backend.capabilities.capabilities.durable;
  const open: BackendInstance[] = [];
  const create = async () => {
    const instance = await backend.create();
    open.push(instance);
    return instance;
  };
  const journalOf = (b: BackendInstance): IntakeJournal =>
    new InboxIntakeJournal(b.inbox(INTAKE_JOURNAL_DIR, IntakeRecordSchema));

  describe(`intake journal conformance: ${backend.name}`, () => {
    afterEach(async () => {
      for (const instance of open.splice(0)) await instance.dispose();
    });

    it("records an observation once: a replay returns it, another digest is a new observation of the event", async () => {
      const b = await create();
      const journal = journalOf(b);
      const first = await journal.observe(reviewObservation(1));
      expect(first.fresh).toBe(true);
      expect(first.event).toMatchObject({
        eventId: intakeEventId({
          repositoryId: REPO,
          bindingId: "b1",
          kind: "review",
          nativeId: 1,
          contentDigest: digest(1),
        }),
        observationSeq: 0,
        observedAt: b.clock.isoNow(),
        state: "accepted",
      });
      // A rescan sees it again, with another head and from another handle: nothing is written.
      const again = await journalOf(b).observe(reviewObservation(1, 1, { headSha: OTHER_SHA }));
      expect(again).toEqual({ fresh: false, event: first.event });
      const edit = await journal.observe(reviewObservation(1, 2));
      expect(edit).toMatchObject({ fresh: true, event: { observationSeq: 1, contentDigest: digest(2) } });
      expect(edit.event.eventId).not.toBe(first.event.eventId);
      expect((await journal.history(REPO, "review", 1)).map((e) => e.contentDigest)).toEqual([digest(1), digest(2)]);
      expect((await journal.events(REPO)).map((e) => e.seq)).toEqual([0, 1]);
    });

    it("keeps each binding's observations of one repository apart", async () => {
      const journal = journalOf(await create());
      const other = { provider: "github" as const, bindingId: "b2", repositoryId: REPO };
      const mine = await journal.observe(reviewObservation(1));
      const theirs = await journal.observe(reviewObservation(1, 1, { source: other, state: "baseline" }));
      // The same provider item and content: a new observation for the other binding, its own state.
      expect(theirs.fresh).toBe(true);
      expect(theirs.event.eventId).not.toBe(mine.event.eventId);
      expect((await journal.history(REPO, "review", 1, "b1")).map((e) => e.state)).toEqual(["accepted"]);
      expect((await journal.history(REPO, "review", 1, "b2")).map((e) => e.state)).toEqual(["baseline"]);
      // A tombstone is one binding's: the other still observes the event.
      await journal.tombstone({
        repositoryId: REPO,
        bindingId: "b1",
        kind: "review",
        nativeId: 1,
        reason: "event-deleted",
      });
      expect((await journal.observe(reviewObservation(1, 2, { source: other, state: "baseline" }))).fresh).toBe(true);
      await expect(journal.observe(reviewObservation(1, 2))).rejects.toMatchObject({ code: "RETRY_CONFLICT" });
    });

    it("refuses the same identity with another subject or actor, and an envelope the schema refuses", async () => {
      const journal = journalOf(await create());
      await journal.observe(reviewObservation(1));
      await expect(
        journal.observe(reviewObservation(1, 1, { actor: { id: 999, login: "x", type: "user" } })),
      ).rejects.toMatchObject({ code: "RETRY_CONFLICT", details: { reason: "key-conflict" } });
      await expect(
        journal.observe(reviewObservation(1, 1, { subject: { prNumber: 8, prNodeId: "PR_8" } })),
      ).rejects.toMatchObject({ code: "RETRY_CONFLICT" });
      // An accepted event needs its payload; a review needs its state; only three states are written.
      const { payloadRef: _p, ...noPayload } = reviewObservation(2);
      await expect(journal.observe(noPayload as IntakeObservation)).rejects.toMatchObject({ code: "INBOX_INVALID" });
      await expect(journal.observe(reviewObservation(3, 1, { reviewState: undefined }))).rejects.toMatchObject({
        code: "INBOX_INVALID",
      });
      await expect(
        journal.observe(reviewObservation(4, 1, { state: "tombstoned", reason: "event-deleted" })),
      ).rejects.toMatchObject({ code: "INBOX_INVALID", details: { reason: "state" } });
      expect(await journal.events(REPO)).toHaveLength(1);
    });

    it("lets exactly one of concurrent identical observations write, across handles", async () => {
      const b = await create();
      const results = await Promise.all(Array.from({ length: 6 }, () => journalOf(b).observe(reviewObservation(1))));
      expect(results.filter((r) => r.fresh)).toHaveLength(1);
      expect(await journalOf(b).events(REPO)).toHaveLength(1);
    });

    it("numbers observations gap-free across handles and concurrent writers", async () => {
      const b = await create();
      await Promise.all(Array.from({ length: 8 }, (_, i) => journalOf(b).observe(reviewObservation(10 + i))));
      const events = await journalOf(b).events(REPO);
      expect(events.map((e) => e.event.observationSeq)).toEqual([0, 1, 2, 3, 4, 5, 6, 7]);
      expect(new Set(events.map((e) => e.event.nativeId)).size).toBe(8);
    });

    it("tombstones the last observation of a deleted event, keeps its identity, and observes nothing after", async () => {
      const journal = journalOf(await create());
      expect(
        await journal.tombstone({
          repositoryId: REPO,
          bindingId: "b1",
          kind: "review",
          nativeId: 1,
          reason: "event-deleted",
        }),
      ).toBe(undefined);
      await journal.observe(reviewObservation(1, 2));
      const gone = await journal.tombstone({
        repositoryId: REPO,
        bindingId: "b1",
        kind: "review",
        nativeId: 1,
        reason: "event-deleted",
      });
      expect(gone?.fresh).toBe(true);
      expect(gone?.event).toMatchObject({ state: "tombstoned", reason: "event-deleted", contentDigest: digest(2) });
      expect(gone?.event).not.toHaveProperty("payloadRef");
      const replay = await journal.tombstone({
        repositoryId: REPO,
        bindingId: "b1",
        kind: "review",
        nativeId: 1,
        reason: "event-deleted",
      });
      expect(replay?.fresh).toBe(false);
      await expect(journal.observe(reviewObservation(1, 3))).rejects.toMatchObject({
        code: "RETRY_CONFLICT",
        details: { reason: "tombstoned" },
      });
      // The observation the tombstone ended is still there; a replay of it is still a no-op.
      expect((await journal.observe(reviewObservation(1, 2))).fresh).toBe(false);
      expect((await journal.history(REPO, "review", 1)).map((e) => e.state)).toEqual(["accepted", "tombstoned"]);
    });

    it("tombstones the observation in the log it appends to, even when an edit lands mid-write", async () => {
      const b = await create();
      const editor = journalOf(b);
      await editor.observe(reviewObservation(1, 1));
      // The tombstoning handle reads the log; before it appends, another writer records an edit.
      let interleave: (() => Promise<unknown>) | undefined = () => editor.observe(reviewObservation(1, 2));
      const inbox = b.inbox(INTAKE_JOURNAL_DIR, IntakeRecordSchema);
      const hooked = new Proxy(inbox, {
        get(target, prop, receiver) {
          if (prop !== "read") return Reflect.get(target, prop, receiver) as unknown;
          return async (id: string) => {
            const records = await target.read(id);
            const step = interleave;
            interleave = undefined;
            await step?.();
            return records;
          };
        },
      });
      const gone = await new InboxIntakeJournal(hooked).tombstone({
        repositoryId: REPO,
        bindingId: "b1",
        kind: "review",
        nativeId: 1,
        reason: "event-deleted",
      });
      expect(interleave).toBeUndefined();
      // The tombstone stands for the edit, the last observation before it in the log.
      expect(gone?.event).toMatchObject({ state: "tombstoned", contentDigest: digest(2), observationSeq: 2 });
      expect((await editor.history(REPO, "review", 1)).map((e) => [e.state, e.contentDigest])).toEqual([
        ["accepted", digest(1)],
        ["accepted", digest(2)],
        ["tombstoned", digest(2)],
      ]);
    });

    it("writes at the caller's own revision or not at all, and never retries it", async () => {
      const b = await create();
      const journal = journalOf(b);
      await journal.observe(reviewObservation(1));
      const read = (await journal.state(REPO)).nextSeq;
      // Another writer moves the log after the caller's read.
      await journalOf(b).observe(reviewObservation(2));
      const stale = { code: "REVISION_STALE", details: { reason: "moved" } };
      await expect(journal.observe(reviewObservation(3), { expectedSeq: read })).rejects.toMatchObject(stale);
      await expect(
        journal.tombstone(
          { repositoryId: REPO, bindingId: "b1", kind: "review", nativeId: 1, reason: "event-deleted" },
          {
            expectedSeq: read,
          },
        ),
      ).rejects.toMatchObject(stale);
      const scan = { repositoryId: REPO, bindingId: "b1", completedAt: b.clock.isoNow(), prs: [] };
      await expect(journal.writeCheckpoint(scan, 0, { expectedSeq: read })).rejects.toMatchObject(stale);
      expect(await journal.state(REPO)).toMatchObject({ observations: 2, generation: 0, nextSeq: read + 1 });
      await expect(journal.observe(reviewObservation(3), { expectedSeq: -1 })).rejects.toMatchObject({
        code: "INBOX_INVALID",
      });
      // At the current revision each write goes through.
      const now = (await journal.state(REPO)).nextSeq;
      expect((await journal.observe(reviewObservation(3), { expectedSeq: now })).fresh).toBe(true);
      expect(
        (
          await journal.tombstone(
            { repositoryId: REPO, bindingId: "b1", kind: "review", nativeId: 1, reason: "event-deleted" },
            {
              expectedSeq: now + 1,
            },
          )
        )?.fresh,
      ).toBe(true);
      expect(await journal.writeCheckpoint(scan, 0, { expectedSeq: now + 2 })).toMatchObject({ generation: 1 });
    });

    it("writes checkpoints after the records they cover, one generation at a time", async () => {
      const b = await create();
      const journal = journalOf(b);
      expect(await journal.checkpoint(REPO)).toBeUndefined();
      await journal.observe(reviewObservation(1));
      const scan = {
        repositoryId: REPO,
        bindingId: "b1",
        completedAt: b.clock.isoNow(),
        prs: [{ number: 7, headSha: SHA }],
      };
      const one = await journal.writeCheckpoint(scan, 0);
      expect(one).toMatchObject({ v: 1, generation: 1 });
      // A replay of the same checkpoint returns it; a writer that read generation 0 again cannot write 1.
      expect(await journalOf(b).writeCheckpoint(scan, 0)).toEqual(one);
      await expect(journalOf(b).writeCheckpoint({ ...scan, prs: [] }, 0)).rejects.toMatchObject({
        code: "RETRY_CONFLICT",
      });
      await expect(journal.writeCheckpoint(scan, 5)).rejects.toMatchObject({
        code: "RETRY_CONFLICT",
        details: { reason: "checkpoint-moved", generation: 1 },
      });
      await journal.observe(reviewObservation(2));
      await journal.writeCheckpoint({ ...scan, prs: [] }, 1);
      expect(await journalOf(b).checkpoint(REPO)).toMatchObject({ generation: 2, prs: [] });
      expect(await journal.state(REPO)).toMatchObject({ observations: 2, generation: 2 });
      // Checkpoints are never observations, and consumers never see them.
      expect((await journal.events(REPO)).map((e) => e.event.nativeId)).toEqual([1, 2]);
    });

    it("appends nothing for a scan that read what the last checkpoint says, and still checks the writer", async () => {
      const b = await create();
      const journal = journalOf(b);
      const other = "b".repeat(40);
      const scan = {
        repositoryId: REPO,
        bindingId: "b1",
        completedAt: b.clock.isoNow(),
        prs: [
          { number: 7, headSha: SHA },
          { number: 8, headSha: SHA },
        ],
      };
      const mine = await journal.acquireFence(REPO, "daemon-a");
      const one = await journal.writeCheckpoint(scan, 0, { fence: mine });
      const { nextSeq } = await journal.state(REPO);
      // Later scans of the same heads, in any order: the stored checkpoint, and not one more record.
      const later = { ...scan, completedAt: "2027-01-01T00:00:00.000Z", prs: [...scan.prs].reverse() };
      for (let i = 0; i < 3; i++) expect(await journalOf(b).writeCheckpoint(later, 1, { fence: mine })).toEqual(one);
      expect(await journal.state(REPO)).toMatchObject({ generation: 1, nextSeq });
      // It is authorized like a write: the fence, then the guard.
      const guard = () => {
        throw new Error("lease lost");
      };
      await expect(journal.writeCheckpoint(later, 1, { fence: mine, guard })).rejects.toThrow("lease lost");
      const theirs = await journal.acquireFence(REPO, "daemon-b");
      await expect(journal.writeCheckpoint(later, 1, { fence: mine })).rejects.toMatchObject({
        code: "REVISION_STALE",
      });
      // A moved head, a pull request gone, and another binding are each a checkpoint of their own.
      const fence = theirs;
      const moved = { ...scan, prs: [scan.prs[0]!, { number: 8, headSha: other }] };
      expect(await journal.writeCheckpoint(moved, 1, { fence })).toMatchObject({ generation: 2 });
      const gone = { ...scan, prs: [scan.prs[0]!] };
      expect(await journal.writeCheckpoint(gone, 2, { fence })).toMatchObject({ generation: 3 });
      expect(await journal.writeCheckpoint({ ...gone, bindingId: "b2" }, 3, { fence })).toMatchObject({
        generation: 4,
      });
      // Back to heads an earlier checkpoint had is a change from the last one.
      expect(await journal.writeCheckpoint(scan, 4, { fence })).toMatchObject({ generation: 5 });
      // A writer that read an older generation is refused, whatever it read.
      await expect(journal.writeCheckpoint(scan, 1, { fence })).rejects.toMatchObject({ code: "RETRY_CONFLICT" });
    });

    it("lets exactly one of two writers that read the same generation write the next checkpoint", async () => {
      const b = await create();
      const scan = (n: number) => ({
        repositoryId: REPO,
        bindingId: "b1",
        completedAt: b.clock.isoNow(),
        prs: [{ number: n, headSha: SHA }],
      });
      const results = await Promise.allSettled([1, 2, 3].map((n) => journalOf(b).writeCheckpoint(scan(n), 0)));
      expect(results.filter((r) => r.status === "fulfilled")).toHaveLength(1);
      expect(await journalOf(b).state(REPO)).toMatchObject({ generation: 1 });
    });

    it("writes a binding's baseline once, after its observations, and adopts only below its number", async () => {
      const b = await create();
      const journal = journalOf(b);
      expect(await journal.baseline(REPO, "b1")).toBeUndefined();
      await expect(journal.adopt({ repositoryId: REPO, bindingId: "b1", prNumber: 3 })).rejects.toMatchObject({
        code: "INBOX_INVALID",
        details: { reason: "no-baseline" },
      });
      await journal.observe(reviewObservation(1, 1, { state: "baseline" }));
      const input = {
        repositoryId: REPO,
        bindingId: "b1",
        maxPrNumber: 9,
        prNumbers: [7, 5, 7],
        completedAt: b.clock.isoNow(),
      };
      const first = await journal.writeBaseline(input);
      expect(first).toMatchObject({ fresh: true, baseline: { v: 1, prNumbers: [5, 7], maxPrNumber: 9 } });
      // Taken again on resume: the same baseline, whenever it finished, is a replay.
      const again = await journalOf(b).writeBaseline({ ...input, completedAt: new Date(0).toISOString() });
      expect(again).toEqual({ fresh: false, baseline: first.baseline });
      await expect(journalOf(b).writeBaseline({ ...input, maxPrNumber: 10 })).rejects.toMatchObject({
        code: "RETRY_CONFLICT",
      });
      expect(await journal.adopt({ repositoryId: REPO, bindingId: "b1", prNumber: 3 })).toEqual({ fresh: true });
      expect(await journalOf(b).adopt({ repositoryId: REPO, bindingId: "b1", prNumber: 3 })).toEqual({ fresh: false });
      for (const prNumber of [7, 10])
        await expect(journal.adopt({ repositoryId: REPO, bindingId: "b1", prNumber })).rejects.toMatchObject({
          details: { reason: "not-adoptable" },
        });
      expect(await journalOf(b).baseline(REPO, "b1")).toEqual({ ...first.baseline, adopted: [3] });
      // Another binding of the repository has none; baselines are neither observations nor checkpoints.
      expect(await journal.baseline(REPO, "b2")).toBeUndefined();
      expect(await journal.state(REPO)).toMatchObject({ observations: 1, generation: 0 });
      expect(await journal.events(REPO)).toHaveLength(1);
    });

    it("gives each consumer its own cursor over observations only", async () => {
      const b = await create();
      const journal = journalOf(b);
      const a = await journal.observe(reviewObservation(1));
      await journal.writeCheckpoint({ repositoryId: REPO, bindingId: "b1", completedAt: b.clock.isoNow(), prs: [] }, 0);
      await journal.observe(reviewObservation(2));
      const routerFirst = await journal.pending(REPO, "router");
      expect(routerFirst.map((e) => e.event.nativeId)).toEqual([1, 2]);
      await journal.advance(REPO, "router", routerFirst[0]!.seq);
      expect((await journalOf(b).pending(REPO, "router")).map((e) => e.event.nativeId)).toEqual([2]);
      expect((await journalOf(b).pending(REPO, "coordinator")).map((e) => e.event.eventId)).toEqual([
        a.event.eventId,
        expect.any(String),
      ]);
      await expect(journal.advance(REPO, "router", -1)).rejects.toMatchObject({ code: "INBOX_INVALID" });
    });

    it("refuses every write from a holder whose fence is no longer current", async () => {
      const b = await create();
      const first = await journalOf(b).acquireFence(REPO, "daemon-a");
      await journalOf(b).observe(reviewObservation(1), { fence: first });
      const second = await journalOf(b).acquireFence(REPO, "daemon-b");
      const stale = journalOf(b);
      await expect(stale.observe(reviewObservation(2), { fence: first })).rejects.toMatchObject({
        code: "REVISION_STALE",
        details: { reason: "fence-stale" },
      });
      await expect(stale.observe(reviewObservation(2))).rejects.toMatchObject({ code: "REVISION_STALE" });
      await expect(
        stale.writeCheckpoint({ repositoryId: REPO, bindingId: "b1", completedAt: b.clock.isoNow(), prs: [] }, 0, {
          fence: first,
        }),
      ).rejects.toMatchObject({ code: "REVISION_STALE" });
      await expect(stale.advance(REPO, "router", 0, { fence: first })).rejects.toMatchObject({
        code: "REVISION_STALE",
      });
      expect((await journalOf(b).observe(reviewObservation(2), { fence: second })).fresh).toBe(true);
    });

    // Another writer wrote its whole record and lost the newline (and its acknowledgement). The
    // inbox refuses to append behind it (`tail-unsettled`); the journal settles it under the
    // caller's own fence and guard and decides the write again against it.
    const fileOf = (b: BackendInstance) => join(b.dir!, INTAKE_JOURNAL_DIR, `github-${REPO}.jsonl`);
    const unsettledTail = async (b: BackendInstance) => {
      const text = await readFile(fileOf(b), "utf8");
      await writeFile(fileOf(b), text.slice(0, -1));
    };

    it.runIf(durable)(
      "settles another writer's unterminated baseline, then replays it and adopts behind it",
      async () => {
        const b = await create();
        const input = {
          repositoryId: REPO,
          bindingId: "b1",
          maxPrNumber: 9,
          prNumbers: [5],
          completedAt: b.clock.isoNow(),
        };
        await journalOf(b).observe(reviewObservation(1, 1, { state: "baseline" }));
        const first = await journalOf(b).writeBaseline(input);
        await unsettledTail(b);
        // Not committed: readers do not see it yet.
        expect(await journalOf(b).baseline(REPO, "b1")).toBeUndefined();
        expect(await journalOf(b).writeBaseline(input)).toEqual({ fresh: false, baseline: first.baseline });
        // Another writer's unterminated observation: an adoption settles it and is appended after it.
        await journalOf(b).observe(reviewObservation(2, 1, { state: "baseline" }));
        await unsettledTail(b);
        expect(await journalOf(b).adopt({ repositoryId: REPO, bindingId: "b1", prNumber: 3 })).toEqual({ fresh: true });
        expect(await journalOf(b).baseline(REPO, "b1")).toEqual({ ...first.baseline, adopted: [3] });
        expect(await journalOf(b).events(REPO)).toHaveLength(2);
      },
    );

    it.runIf(durable)(
      "settles another writer's unterminated observation, then replays or writes behind it",
      async () => {
        const b = await create();
        await journalOf(b).observe(reviewObservation(1));
        await journalOf(b).observe(reviewObservation(2));
        await unsettledTail(b);
        // Not committed: readers do not see it yet.
        expect(await journalOf(b).events(REPO)).toHaveLength(1);
        expect((await journalOf(b).observe(reviewObservation(2))).fresh).toBe(false);
        expect((await readFile(fileOf(b), "utf8")).endsWith("\n")).toBe(true);
        expect(await journalOf(b).events(REPO)).toHaveLength(2);

        await unsettledTail(b);
        expect((await journalOf(b).observe(reviewObservation(3))).fresh).toBe(true);
        expect((await journalOf(b).events(REPO)).map((entry) => entry.event.nativeId)).toEqual([1, 2, 3]);

        await unsettledTail(b);
        await journalOf(b).advance(REPO, "router", 0);
        expect(await journalOf(b).pending(REPO, "router")).toHaveLength(2);
      },
    );

    it.runIf(durable)("at the caller's revision, settles the unterminated tail and then refuses as moved", async () => {
      const b = await create();
      const fence = await journalOf(b).acquireFence(REPO, "daemon-a");
      await journalOf(b).observe(reviewObservation(1), { fence });
      const read = (await journalOf(b).state(REPO)).nextSeq;
      await journalOf(b).observe(reviewObservation(2), { fence });
      await unsettledTail(b);
      expect((await journalOf(b).state(REPO)).nextSeq).toBe(read);
      await expect(
        journalOf(b).writeCheckpoint(
          { repositoryId: REPO, bindingId: "b1", completedAt: b.clock.isoNow(), prs: [] },
          0,
          {
            fence,
            expectedSeq: read,
          },
        ),
      ).rejects.toMatchObject({ code: "REVISION_STALE", details: { reason: "moved" } });
      // Settled under the caller's fence; the checkpoint was not written.
      expect(await journalOf(b).state(REPO)).toMatchObject({ observations: 2, generation: 0, nextSeq: read + 1 });
    });

    it.runIf(durable)("settles an unterminated tail only under the current fence or a takeover guard", async () => {
      const b = await create();
      const first = await journalOf(b).acquireFence(REPO, "daemon-a");
      await journalOf(b).observe(reviewObservation(1), { fence: first });
      await journalOf(b).observe(reviewObservation(2), { fence: first });
      await unsettledTail(b);
      // A new holder with no guard cannot publish the old holder's tail, so it cannot take over.
      await expect(journalOf(b).acquireFence(REPO, "daemon-b")).rejects.toMatchObject({
        code: "REVISION_STALE",
        details: { reason: "fence-required" },
      });
      // A guard that refuses settles nothing.
      const refused = new Error("lease lost");
      await expect(
        journalOf(b).acquireFence(REPO, "daemon-b", {
          guard: () => {
            throw refused;
          },
        }),
      ).rejects.toBe(refused);
      expect(await journalOf(b).events(REPO)).toHaveLength(1);
      // A takeover guard that passes settles the tail, then fences the old holder out.
      const second = await journalOf(b).acquireFence(REPO, "daemon-b", { guard: () => {} });
      expect(await journalOf(b).events(REPO)).toHaveLength(2);
      await expect(journalOf(b).observe(reviewObservation(3), { fence: first })).rejects.toMatchObject({
        code: "REVISION_STALE",
        details: { reason: "fence-stale" },
      });
      expect((await journalOf(b).observe(reviewObservation(3), { fence: second })).fresh).toBe(true);
      expect((await journalOf(b).events(REPO)).map((entry) => entry.event.nativeId)).toEqual([1, 2, 3]);
    });

    it("keeps sources apart and lists them", async () => {
      const b = await create();
      const journal = journalOf(b);
      await journal.observe(reviewObservation(1));
      await journal.observe(
        reviewObservation(1, 1, { source: { provider: "github", bindingId: "b2", repositoryId: 3_000 } }),
      );
      expect(await journal.sources()).toEqual([REPO, 3_000]);
      expect(await journal.events(3_000)).toHaveLength(1);
      expect((await journal.events(3_000))[0]!.event.observationSeq).toBe(0);
    });

    it.runIf(durable)("survives a reopen and keeps one file per source under intake/", async () => {
      const b = await create();
      await journalOf(b).observe(reviewObservation(1));
      await journalOf(b).writeCheckpoint(
        { repositoryId: REPO, bindingId: "b1", completedAt: b.clock.isoNow(), prs: [] },
        0,
      );
      const reopened = journalOf(b);
      expect(await reopened.events(REPO)).toHaveLength(1);
      expect(await reopened.checkpoint(REPO)).toMatchObject({ generation: 1 });
      expect(await readdir(join(b.dir!, INTAKE_JOURNAL_DIR))).toEqual([`github-${REPO}.jsonl`]);
    });

    it("never writes on a read path", async () => {
      const b = await create();
      const journal = journalOf(b);
      await journal.observe(reviewObservation(1));
      const before = await journal.state(REPO);
      await journal.events(REPO);
      await journal.pending(REPO, "router");
      await journal.history(REPO, "review", 1);
      await journal.checkpoint(REPO);
      await journal.baseline(REPO, "b1");
      await journal.events(9_999);
      await journal.checkpoint(9_999);
      expect(await journal.state(REPO)).toEqual(before);
      expect(await journal.sources()).toEqual([REPO]);
    });
  });
}
