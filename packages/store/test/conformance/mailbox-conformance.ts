/**
 * The mailbox journal's conformance (#375, the ninth seam, `docs/contracts/store-contracts-v1.md`):
 * what every backend's `Stores.peers` must do, run on memory, file and SQLite.
 *
 * Durability and cross-process ordering are tested where the backend's matrix offers them
 * (`mailbox.durable`, `crossProcess`); a backend without `mailbox.durable` must be refused by
 * `requireDurableMailbox` unless a test allows it.
 */
import { appendFile, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import {
  keyedId,
  OrreryError,
  peerParticipantId,
  peerRunScopeId,
  replayPeerEvents,
  resolvePeerLimits,
  type PeerEnvelope,
  type PeerEventDraft,
  type PeerParticipant,
  type PeerScopeState,
} from "@orrery/core";
import { MAILBOX_JOURNAL_DIR, mailboxInboxId, requireDurableMailbox, type MailboxJournal } from "@orrery/store";
import type { ConformanceBackend } from "./backend.js";

const scopeId = peerRunScopeId("run_MAILBOX");
const other = peerRunScopeId("run_OTHER");
const A = peerParticipantId(scopeId, "step_A");
const B = peerParticipantId(scopeId, "step_B");
const at = (s: number) => new Date(Date.UTC(2026, 11, 10, 0, 0, s)).toISOString();

const opened = (id = scopeId): PeerEventDraft => ({
  type: "scope.opened",
  at: at(0),
  version: 1,
  scope: { kind: "run", scopeId: id, rootRunId: id === scopeId ? "run_MAILBOX" : "run_OTHER" },
});

const participant = (participantId: string): PeerParticipant => ({
  participantId,
  scopeId,
  groups: ["team"],
  binding: { kind: "step", runId: "run_MAILBOX", delegationId: participantId, nodeId: "n" },
  label: "p",
  ownerPrincipalId: "owner",
  generation: 1,
  attempt: { stepRunId: participantId },
  can: ["discover", "send", "receive"],
  deliveryMode: "tools",
  steer: false,
  inboxTurns: 1,
  state: "registered",
  registeredAt: at(0),
});

const register = (id: string): PeerEventDraft => ({
  type: "participant.registered",
  at: at(1),
  participant: participant(id),
});

const LOST = () => {
  throw new OrreryError("LEASE_NOT_FOUND", "lost the run lease");
};

/** One journal event as the file backend stores it: a complete inbox item line. */
const itemLine = (seq: number, body: object, digest = `d${seq}`) =>
  JSON.stringify({
    type: "inbox.item",
    v: 1,
    seq,
    at: at(9),
    key: `seq:${seq}`,
    digest,
    streamSeq: seq,
    body: { ...body, seq },
  });

function admit(state: PeerScopeState, n: number, body = `hello ${n}`): PeerEventDraft {
  // Event time never goes backwards, so a writer deciding later in the journal writes later.
  const t = 10 + state.nextSeq;
  const envelope: PeerEnvelope = {
    v: 1,
    messageId: keyedId("msg", "conformance", String(n)),
    scopeId,
    sender: { participantId: A, generation: 1 },
    recipients: [B],
    kind: "note",
    priority: "normal",
    intent: "inbox",
    createdAt: at(t),
    expiresAt: at(3_000 + t),
    body,
    artifactRefs: [],
    idempotencyKey: `k${n}`,
    contentHash: "a".repeat(64),
    provenance: { workflowId: "w", workflowVersion: "1", configurationGeneration: "g", group: "team" },
  };
  return {
    type: "message.admitted",
    at: at(t),
    envelope,
    deliveries: [{ recipient: B, seq: state.nextRecipientSeq[B] ?? 0 }],
  };
}

async function seeded(journal: MailboxJournal): Promise<void> {
  for (const draft of [opened(), register(A), register(B)]) await journal.append(scopeId, () => draft);
}

export function runMailboxConformance(backend: ConformanceBackend): void {
  const durable = backend.capabilities.capabilities["mailbox.durable"];
  const crossProcess = backend.capabilities.capabilities.crossProcess;

  describe(`mailbox journal conformance: ${backend.name}`, () => {
    const withJournal = async (
      test: (journal: MailboxJournal, again: () => MailboxJournal, dir?: string) => Promise<void>,
    ) => {
      const instance = await backend.create();
      try {
        const journal = instance.stores().peers ?? expect.fail("the backend has no mailbox journal");
        await test(journal, () => instance.stores().peers!, instance.dir);
      } finally {
        await instance.dispose();
      }
    };

    it("says whether it is durable, as its matrix does, and the production gate follows it", async () => {
      await withJournal(async (journal) => {
        expect(journal.durable).toBe(durable);
        const stores = { peers: journal, capabilities: backend.capabilities };
        if (durable) expect(requireDurableMailbox(stores)).toBe(journal);
        else {
          expect(() => requireDurableMailbox(stores)).toThrow(
            expect.objectContaining({
              code: "PEER_UNAVAILABLE",
              details: expect.objectContaining({ capability: "mailbox.durable" }),
            }),
          );
          expect(requireDurableMailbox(stores, { allowMemory: true })).toBe(journal);
        }
        expect(() => requireDurableMailbox({ capabilities: backend.capabilities }, { allowMemory: true })).toThrow(
          expect.objectContaining({ code: "PEER_UNAVAILABLE" }),
        );
      });
    });

    it("appends at the gap-free seq the decision saw, and reads back exactly what it wrote", async () => {
      await withJournal(async (journal) => {
        expect(await journal.read(scopeId)).toEqual([]);
        expect((await journal.state(scopeId)).nextSeq).toBe(0);
        await seeded(journal);
        const seen: number[] = [];
        const { event, state } = await journal.append(scopeId, (s) => {
          seen.push(s.nextSeq);
          return admit(s, 1);
        });
        expect(seen).toEqual([3]);
        expect(event?.seq).toBe(3);
        expect(state.messages[keyedId("msg", "conformance", "1")]).toBeDefined();
        const events = await journal.read(scopeId);
        expect(events.map((e) => e.seq)).toEqual([0, 1, 2, 3]);
        expect(replayPeerEvents(events)).toEqual(await journal.state(scopeId));
        expect(await journal.list()).toEqual([scopeId]);
      });
    });

    it("writes nothing when the decision is nothing, or the reducer refuses", async () => {
      await withJournal(async (journal) => {
        await seeded(journal);
        const none = await journal.append(scopeId, () => undefined);
        expect(none.event).toBeUndefined();
        await expect(journal.append(scopeId, () => register(A))).rejects.toMatchObject({ code: "PEER_INVALID" });
        await expect(
          journal.append(scopeId, (s) => admit(s, 1, "x".repeat(40)), {
            limits: resolvePeerLimits({ maxBodyBytes: 8 }),
          }),
        ).rejects.toMatchObject({ code: "PEER_LIMIT", details: expect.objectContaining({ limit: "maxBodyBytes" }) });
        await expect(journal.append(scopeId, () => register(B), { guard: LOST })).rejects.toMatchObject({
          code: "PEER_INVALID",
        });
        // A guard that throws on a valid event refuses it, and nothing is written.
        await expect(journal.append(scopeId, (s) => admit(s, 1), { guard: LOST })).rejects.toMatchObject({
          code: "LEASE_NOT_FOUND",
        });
        expect((await journal.read(scopeId)).length).toBe(3);
      });
    });

    it("keeps scopes apart", async () => {
      await withJournal(async (journal) => {
        await seeded(journal);
        await journal.append(other, () => opened(other));
        expect((await journal.read(other)).length).toBe(1);
        expect((await journal.read(scopeId)).length).toBe(3);
        expect((await journal.list()).sort()).toEqual([scopeId, other].sort());
      });
    });

    it("orders concurrent writers: each decision is made against the state it is written after", async () => {
      await withJournal(async (journal, again) => {
        await seeded(journal);
        // Two handles stand in for two processes on a cross-process backend.
        const writers = [journal, crossProcess ? again() : journal];
        await Promise.all(
          Array.from({ length: 12 }, (_, i) => writers[i % 2]!.append(scopeId, (s) => admit(s, i + 1))),
        );
        const events = await journal.read(scopeId);
        expect(events.map((e) => e.seq)).toEqual(Array.from({ length: 15 }, (_, i) => i));
        const state = replayPeerEvents(events);
        expect(state.admittedCount).toBe(12);
        expect(state.nextRecipientSeq[B]).toBe(12);
      });
    });

    if (durable)
      it("survives a reopen: a new handle reads what an acknowledged append wrote", async () => {
        await withJournal(async (journal, again, dir) => {
          await seeded(journal);
          await journal.append(scopeId, (s) => admit(s, 1));
          const reopened = again();
          expect(await reopened.read(scopeId)).toEqual(await journal.read(scopeId));
          expect(await reopened.state(scopeId)).toEqual(await journal.state(scopeId));
          if (dir) {
            const file = join(dir, MAILBOX_JOURNAL_DIR, `${mailboxInboxId(scopeId)}.jsonl`);
            expect((await readFile(file, "utf8")).trim().split("\n")).toHaveLength(4);
          }
        });
      });

    it("binds a journal to the scope it is stored under", async () => {
      await withJournal(async (journal) => {
        // A first append that opens another scope is refused and leaves no journal.
        await expect(journal.append(scopeId, () => opened(other))).rejects.toMatchObject({ code: "PEER_INVALID" });
        expect(await journal.read(scopeId)).toEqual([]);
        expect(await journal.list()).toEqual([]);
        await seeded(journal);
        expect((await journal.state(scopeId)).scope?.scopeId).toBe(scopeId);
      });
    });

    it("refuses what is not a scope id, and one scope's other spelling", async () => {
      await withJournal(async (journal) => {
        await expect(journal.append("not-a-scope", () => opened())).rejects.toMatchObject({ code: "PEER_INVALID" });
        await expect(journal.append(scopeId.toLowerCase(), () => opened())).rejects.toMatchObject({
          code: "PEER_INVALID",
        });
        await expect(journal.read(scopeId.toLowerCase())).rejects.toMatchObject({ code: "PEER_INVALID" });
        await expect(journal.state("psc_x")).rejects.toMatchObject({ code: "PEER_INVALID" });
        expect(await journal.list()).toEqual([]);
      });
    });

    it("refuses a malformed proposal with a peer code, and a record too large as itself, not as a limit", async () => {
      await withJournal(async (journal) => {
        await seeded(journal);
        await expect(
          journal.append(scopeId, () => ({ type: "scope.opened", at: at(0) }) as unknown as PeerEventDraft),
        ).rejects.toMatchObject({
          code: "PEER_INVALID",
          details: expect.objectContaining({ issues: expect.any(Array) }),
        });
        // Within the default maxBodyBytes, but six bytes of JSON per character.
        const escaped = "\u0001".repeat(16_320);
        const refusal = await journal.append(scopeId, (s) => admit(s, 1, escaped)).catch((error: unknown) => error);
        expect(refusal).toMatchObject({ code: "PEER_LIMIT", details: { reason: "record-too-large", scopeId } });
        expect((refusal as OrreryError).details).not.toHaveProperty("limit");
        expect((await journal.read(scopeId)).length).toBe(3);
      });
    });

    it("hands out a state no caller can change, so later decisions see only the journal", async () => {
      await withJournal(async (journal) => {
        await journal.append(scopeId, () => opened());
        await journal.append(scopeId, () => register(A));
        const state = await journal.state(scopeId);
        expect(() => {
          (state.participants as Record<string, PeerParticipant>)[B] = participant(B);
        }).toThrow(TypeError);
        expect(() => {
          (state.participants[A] as { label: string }).label = "changed";
        }).toThrow(TypeError);
        const { state: after, event } = await journal.append(scopeId, () => register(B));
        expect(event?.seq).toBe(2);
        expect(() => {
          (after.participants[B] as { groups: string[] }).groups.push("other");
        }).toThrow(TypeError);
        const events = await journal.read(scopeId);
        expect(events).toHaveLength(3);
        expect(await journal.state(scopeId)).toEqual(replayPeerEvents(events));
        expect((await journal.state(scopeId)).participants[A]!.label).toBe("p");
      });
    });

    if (durable)
      it("fails every read, not only state, on a log that does not replay or names another scope", async () => {
        await withJournal(async (journal, again, dir) => {
          if (!dir) return;
          await seeded(journal);
          const file = join(dir, MAILBOX_JOURNAL_DIR, `${mailboxInboxId(scopeId)}.jsonl`);
          await appendFile(file, `${itemLine(3, register(A))}\n`);
          await expect(again().read(scopeId)).rejects.toMatchObject({ code: "PEER_INVALID" });
          await expect(again().state(scopeId)).rejects.toMatchObject({ code: "PEER_INVALID" });
          // A journal stored under one scope that opened another is not returned as the first.
          const elsewhere = join(dir, MAILBOX_JOURNAL_DIR, `${mailboxInboxId(other)}.jsonl`);
          await writeFile(elsewhere, `${itemLine(0, opened(scopeId))}\n`);
          await expect(again().read(other)).rejects.toMatchObject({ code: "PEER_INVALID" });
          await expect(again().state(other)).rejects.toMatchObject({ code: "PEER_INVALID" });
          // A record that is not a journal item fails closed too.
          await writeFile(
            elsewhere,
            `${itemLine(0, opened(other))}\n${JSON.stringify({ type: "inbox.cursor", v: 1, seq: 1, at: at(9), consumer: "c", after: 0 })}\n`,
          );
          await expect(again().state(other)).rejects.toMatchObject({ code: "PEER_INVALID" });
        });
      });

    if (durable)
      it("binds its cache to the log it folded, not only to its length", async () => {
        await withJournal(async (journal, _again, dir) => {
          if (!dir) return;
          await seeded(journal);
          expect(Object.keys((await journal.state(scopeId)).participants)).toHaveLength(2);
          // The log is replaced by another, longer one (a restore): the same handle folds it afresh.
          const file = join(dir, MAILBOX_JOURNAL_DIR, `${mailboxInboxId(scopeId)}.jsonl`);
          const C = peerParticipantId(scopeId, "step_C");
          const D = peerParticipantId(scopeId, "step_D");
          const lines = [opened(), register(C), register(D), register(A)].map((e, i) => itemLine(i, e, `r${i}`));
          await writeFile(file, `${lines.join("\n")}\n`);
          expect(Object.keys((await journal.state(scopeId)).participants).sort()).toEqual([A, C, D].sort());
          expect(await journal.state(scopeId)).toEqual(replayPeerEvents(await journal.read(scopeId)));
        });
      });

    if (durable)
      it("never makes another writer's unterminated event reader-visible from a refused write", async () => {
        await withJournal(async (journal, again, dir) => {
          if (!dir) return;
          await seeded(journal);
          const file = join(dir, MAILBOX_JOURNAL_DIR, `${mailboxInboxId(scopeId)}.jsonl`);
          const C = peerParticipantId(scopeId, "step_C");
          // A writer crashed after writing its whole event but before the newline.
          await appendFile(file, itemLine(3, register(C), "crashed"));
          const before = await readFile(file);
          const unchanged = async () => {
            expect(await readFile(file)).toEqual(before);
            expect(await again().read(scopeId)).toHaveLength(3);
            expect(Object.keys((await again().state(scopeId)).participants)).not.toContain(C);
          };
          await unchanged();
          // A guard that refuses before the journal is touched, under the lock on the append, or
          // under the lock on the settle that would commit the tail: each changes no byte.
          for (const refuseAt of [1, 2, 3]) {
            let calls = 0;
            const guard = () => {
              if (++calls >= refuseAt) LOST();
            };
            await expect(
              again().append(scopeId, (s) => admit(s, 1), { guard }),
              `call ${refuseAt}`,
            ).rejects.toMatchObject({ code: "LEASE_NOT_FOUND" });
            expect(calls).toBe(refuseAt);
            await unchanged();
          }
          // The next writer whose guard passes settles it (its outcome was unknown, not refused),
          // decides again against it, and its own event follows.
          let calls = 0;
          const { event } = await again().append(scopeId, (s) => admit(s, 1), { guard: () => void calls++ });
          expect(event?.seq).toBe(4);
          // Before the journal and under the lock on the refused append, on the settle, then both
          // again for the append that wrote.
          expect(calls).toBe(5);
          expect(Object.keys((await again().state(scopeId)).participants)).toContain(C);
          expect((await readFile(file, "utf8")).endsWith("}\n")).toBe(true);
        });
      });

    if (durable)
      it("ignores a torn last line and fails a read on a log that does not replay", async () => {
        await withJournal(async (journal, again, dir) => {
          if (!dir) return;
          await seeded(journal);
          const file = join(dir, MAILBOX_JOURNAL_DIR, `${mailboxInboxId(scopeId)}.jsonl`);
          await appendFile(file, '{"type":"inbox.item","seq":3');
          expect((await again().read(scopeId)).length).toBe(3);
          // A write refused under the lock leaves even the torn line in place.
          const before = await readFile(file);
          let calls = 0;
          const guard = () => {
            if (++calls >= 2) LOST();
          };
          await expect(again().append(scopeId, (s) => admit(s, 1), { guard })).rejects.toMatchObject({
            code: "LEASE_NOT_FOUND",
          });
          expect(await readFile(file)).toEqual(before);
          // The next append settles the torn line and writes at seq 3.
          const { event } = await again().append(scopeId, (s) => admit(s, 1));
          expect(event?.seq).toBe(3);
          await appendFile(
            file,
            `${JSON.stringify({ type: "inbox.item", seq: 4, at: at(9), key: "seq:4", digest: "x", streamSeq: 4, body: { ...register(A), seq: 4 } })}\n`,
          );
          await expect(again().state(scopeId)).rejects.toBeInstanceOf(OrreryError);
          await expect(again().read(scopeId)).rejects.toBeInstanceOf(OrreryError);
        });
      });
  });
}
