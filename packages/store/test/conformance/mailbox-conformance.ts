/**
 * The mailbox journal's conformance (#375, the ninth seam, `docs/contracts/store-contracts-v1.md`):
 * what every backend's `Stores.peers` must do, run on memory, file and SQLite.
 *
 * Durability and cross-process ordering are tested where the backend's matrix offers them
 * (`mailbox.durable`, `crossProcess`); a backend without `mailbox.durable` must be refused by
 * `requireDurableMailbox` unless a test allows it.
 */
import { appendFile, readFile } from "node:fs/promises";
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

function admit(state: PeerScopeState, n: number, body = `hello ${n}`): PeerEventDraft {
  const envelope: PeerEnvelope = {
    v: 1,
    messageId: keyedId("msg", "conformance", String(n)),
    scopeId,
    sender: { participantId: A, generation: 1 },
    recipients: [B],
    kind: "note",
    priority: "normal",
    intent: "inbox",
    createdAt: at(10 + n),
    expiresAt: at(3_000 + n),
    body,
    artifactRefs: [],
    idempotencyKey: `k${n}`,
    contentHash: "a".repeat(64),
    provenance: { workflowId: "w", workflowVersion: "1", configurationGeneration: "g", group: "team" },
  };
  return {
    type: "message.admitted",
    at: at(10 + n),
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
        await expect(
          journal.append(scopeId, () => register(B), {
            guard: () => {
              throw new OrreryError("LEASE_NOT_FOUND", "lost the run lease");
            },
          }),
        ).rejects.toMatchObject({ code: "PEER_INVALID" });
        // A guard that throws on a valid event refuses it, and nothing is written.
        await expect(
          journal.append(scopeId, (s) => admit(s, 1), {
            guard: () => {
              throw new OrreryError("LEASE_NOT_FOUND", "lost the run lease");
            },
          }),
        ).rejects.toMatchObject({ code: "LEASE_NOT_FOUND" });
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

    if (durable)
      it("ignores a torn last line and fails a read on a log that does not replay", async () => {
        await withJournal(async (journal, again, dir) => {
          if (!dir) return;
          await seeded(journal);
          const file = join(dir, MAILBOX_JOURNAL_DIR, `${mailboxInboxId(scopeId)}.jsonl`);
          await appendFile(file, '{"type":"inbox.item","seq":3');
          expect((await again().read(scopeId)).length).toBe(3);
          // The next append settles the torn line and writes at seq 3.
          const { event } = await again().append(scopeId, (s) => admit(s, 1));
          expect(event?.seq).toBe(3);
          await appendFile(
            file,
            `${JSON.stringify({ type: "inbox.item", seq: 4, at: at(9), key: "seq:4", digest: "x", streamSeq: 4, body: { ...register(A), seq: 4 } })}\n`,
          );
          await expect(again().state(scopeId)).rejects.toBeInstanceOf(OrreryError);
        });
      });
  });
}
