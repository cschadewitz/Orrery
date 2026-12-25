/**
 * The mailbox under load (#2368): eight participants of one group send at once, through one
 * service over a JSONL journal (one daemon drives a run and writes its mailbox), past the default
 * send rate, mailbox depth and fan-out. Every refusal names its limit and writes nothing, no queue
 * passes its depth, and what was admitted is handed over once, in order, to recipients that read
 * from two calls at the same time. Two processes writing one scope are in peers-recovery.test.ts. The numbers are the test's size; nothing here measures latency.
 * Set ORRERY_PEER_LOAD_EVIDENCE to a path to keep the evidence.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { OrreryError, PEER_LIMIT_DEFAULTS, peerRunScopeId, type PeerCaller, type PeerScope } from "@orrery/core";
import { JsonlMailboxJournal } from "@orrery/store";
import { peerCheck, writePeerCheckEvidence } from "@orrery/testing";
import { JournalPeerService } from "../src/index.js";

const ROOT = "run_LOAD";
const scope: PeerScope = { kind: "run", scopeId: peerRunScopeId(ROOT), rootRunId: ROOT };
const AGENTS = 8;
const LIVE = new Set(["pending", "claimed"]);
const dirs: string[] = [];
afterEach(async () => {
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});

describe("the peer mailbox under load (#2368)", () => {
  it("holds the send rate, mailbox depth and fan-out, and hands each admitted message over once", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-peer-load-"));
    dirs.push(dir);
    let now = Date.parse("2026-12-25T09:00:00.000Z");
    const service = new JournalPeerService({ journal: new JsonlMailboxJournal(dir), clock: () => now });
    const check = peerCheck(
      "load",
      "The journal-backed service over a JSONL mailbox journal, called directly: no daemon, transport or agents. Eight participants send concurrently.",
    );
    const L = PEER_LIMIT_DEFAULTS;
    const register = (n: number) =>
      service.register({
        scope,
        binding: { kind: "step", runId: ROOT, delegationId: `step_${n}`, nodeId: `agent-${n}` },
        groups: ["load"],
        label: `agent-${n}`,
        ownerPrincipalId: "owner",
        attempt: { stepRunId: `step_${n}` },
        can: ["discover", "send", "receive"],
        deliveryMode: "tools",
        steer: false,
        inboxTurns: 1,
        maxParticipants: { load: AGENTS },
      });
    const agents: PeerCaller[] = (await Promise.all(Array.from({ length: AGENTS }, (_, n) => register(n)))).map(
      (p) => ({ scopeId: scope.scopeId, participantId: p.participantId, generation: p.generation }),
    );
    const ninth = await register(AGENTS).catch((error: unknown) => error);
    check.holds(
      "a participant over the group's bound is refused by name",
      ninth instanceof OrreryError && (ninth.details as { limit?: string }).limit === "maxParticipants",
      String(ninth),
    );

    const refused: Record<string, number> = {};
    const admitted: { from: number; to: string[]; messageId: string }[] = [];
    const unnamed: string[] = [];
    let attempted = 0;
    const send = async (from: number, to: string[], key: string) => {
      attempted++;
      try {
        const sent = await service.send(agents[from]!, { to, body: key, idempotencyKey: key });
        admitted.push({ from, to, messageId: sent.messageId });
      } catch (error) {
        const limit =
          error instanceof OrreryError ? (error.details as { limit?: string } | undefined)?.limit : undefined;
        if (error instanceof OrreryError && error.code === "PEER_LIMIT" && limit)
          refused[limit] = (refused[limit] ?? 0) + 1;
        else unnamed.push(String(error));
      }
    };
    const others = (n: number) => agents.filter((_, i) => i !== n).map((a) => a.participantId);
    /** Every agent makes `count` sends at once; resolves with how many of each agent's were admitted. */
    const burst = async (name: string, count: number, to: (n: number) => string[]) => {
      const before = admitted.length;
      await Promise.all(
        agents.flatMap((_, n) => Array.from({ length: count }, (_x, i) => send(n, to(n), `${name}-${n}-${i}`))),
      );
      return agents.map((_, n) => admitted.slice(before).filter((m) => m.from === n).length);
    };
    const queues = async () => {
      const state = await new JsonlMailboxJournal(dir).state(scope.scopeId);
      return agents.map(
        (a) => Object.values(state.messages).filter((m) => LIVE.has(m.deliveries[a.participantId]?.state ?? "")).length,
      );
    };

    // One minute, one recipient each, five more sends than the rate allows.
    const perAgent = await burst("rate", L.sendsPerMinute + 5, (n) => [agents[(n + 1) % AGENTS]!.participantId]);
    check.holds(
      "each participant is admitted exactly its sends per minute, however many it makes at once",
      perAgent.every((n) => n === L.sendsPerMinute) && refused.sendsPerMinute === 5 * AGENTS,
      JSON.stringify({ perAgent, refused }),
    );
    // The next minute, everyone to everyone, with nobody reading.
    now += 61_000;
    await burst("depth", L.sendsPerMinute - 5, others);
    const full = await queues();
    check.holds(
      "a recipient's queue fills to its mailbox depth and never passes it",
      Math.max(...full) === L.mailboxDepth && (refused.mailboxDepth ?? 0) > 0,
      JSON.stringify({ full, refused }),
    );
    // One message to more recipients than a message may have.
    now += 61_000;
    await send(
      0,
      Array.from({ length: L.maxFanOut + 1 }, (_, i) => others(0)[i % 7]!.slice(0, -1) + String(i)),
      "wide",
    );
    check.holds("a message over the fan-out is refused by name", refused.maxFanOut === 1, JSON.stringify(refused));
    check.holds("every refusal names the limit it hit", unnamed.length === 0, unnamed.slice(0, 3).join("; "));

    const stored = await new JsonlMailboxJournal(dir).state(scope.scopeId);
    check.holds(
      "the journal holds the admitted messages and no refused one",
      Object.keys(stored.messages).sort().join() ===
        admitted
          .map((m) => m.messageId)
          .sort()
          .join(),
      `${Object.keys(stored.messages).length} stored, ${admitted.length} admitted`,
    );

    // Each recipient reads from two calls at the same time, until it is empty.
    const handed = new Map(agents.map((a) => [a.participantId, [] as string[]]));
    let oversized = 0;
    let disordered = 0;
    const seqOf = (recipient: string, messageId: string) => stored.messages[messageId]!.deliveries[recipient]!.seq;
    await Promise.all(
      agents.flatMap((agent) =>
        [1, 2].map(async () => {
          for (;;) {
            const batch = await service.claim(agent, { via: "tools" });
            if (!batch.claimId) return;
            const ids = batch.messages.map((m) => m.messageId);
            if (ids.length > L.maxBatchMessages) oversized++;
            const seqs = ids.map((id) => seqOf(agent.participantId, id));
            if (seqs.some((seq, i) => i > 0 && seq <= seqs[i - 1]!)) disordered++;
            handed.get(agent.participantId)!.push(...ids);
            await service.confirm(agent, batch.claimId);
            await service.acknowledge(agent, ids);
          }
        }),
      ),
    );
    const owed = agents.map((a) => admitted.filter((m) => m.to.includes(a.participantId)).map((m) => m.messageId));
    check.holds(
      "two simultaneous reads of one inbox hand each admitted message over exactly once",
      agents.every((a, n) => handed.get(a.participantId)!.sort().join() === owed[n]!.sort().join()),
    );
    check.holds("each batch is in admission order", disordered === 0, `${disordered} batches out of order`);
    check.holds("no batch passes its message bound", oversized === 0, `${oversized} batches`);
    const end = await new JsonlMailboxJournal(dir).state(scope.scopeId);
    const states = Object.values(end.messages).flatMap((m) => Object.values(m.deliveries).map((d) => d.state));
    check.holds(
      "every delivery ends acknowledged",
      states.every((s) => s === "acknowledged"),
      [...new Set(states)].join(", "),
    );

    const evidence = check.evidence(
      {
        participants: AGENTS,
        "sends attempted": attempted,
        "messages admitted": admitted.length,
        "deliveries handed over": states.length,
        ...Object.fromEntries(Object.entries(refused).map(([limit, n]) => [`refused at ${limit}`, n])),
        "deepest queue": Math.max(...full),
      },
      {
        maxParticipants: AGENTS,
        sendsPerMinute: L.sendsPerMinute,
        mailboxDepth: L.mailboxDepth,
        maxFanOut: L.maxFanOut,
        maxBatchMessages: L.maxBatchMessages,
      },
    );
    await writePeerCheckEvidence(process.env.ORRERY_PEER_LOAD_EVIDENCE, evidence);
    expect(evidence.invariants.filter((i) => !i.held)).toEqual([]);
  }, 60_000);
});
