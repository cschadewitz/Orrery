/**
 * The five-agent proof at level `durable` (#1856, integration of A, B and C): the same seeded
 * driver against workstream A's `JournalPeerService` over a JSONL mailbox journal, rebuilt from the
 * same file for the restart case, and with the delegate served across workstream B's delegation
 * bridge from a second service, whose tunnel the drop-tunnel case cuts and restores. With both
 * hooks every required case runs, so a run can be `passed`, never just `incomplete`. Still no agent
 * processes or daemon transport. Set ORRERY_PEER_EVIDENCE to a path to keep the evidence.
 */
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { peerRunScopeId, type Clock } from "@orrery/core";
import { JournalPeerService } from "@orrery/engine";
import { InMemoryMailboxJournal, JsonlMailboxJournal } from "@orrery/store";
import { FIVE_AGENT_FAULTS, runFiveAgents, writeFiveAgentEvidence, type FiveAgentsEvidence } from "@orrery/testing";
import {
  bridgedIdempotencyKey,
  createPeerBridge,
  localPeerBridgeEnd,
  type PeerBridgeEnd,
} from "../src/delegation/peer-bridge.js";

const SEEDS = [1, 7, 42, 1856, 20261210];
const ROOT = "run-five-agents";
const REMOTE_ROOT = "run-delegated";
const HOME_WS = "ws-home";
const REMOTE_WS = "ws-remote";

let dir: string;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-five-durable-"));
});
afterEach(async () => {
  await rm(dir, { recursive: true, force: true });
});

/** Every method of `end` throws while `down()` says the tunnel is dropped. */
function tunnelled(end: PeerBridgeEnd, down: () => boolean): PeerBridgeEnd {
  const guard =
    <A extends unknown[], R>(f: (...args: A) => Promise<R>) =>
    (...args: A): Promise<R> =>
      down() ? Promise.reject(new Error("the delegation tunnel is down")) : f(...args);
  return {
    workspaceId: end.workspaceId,
    participants: guard(() => end.participants()),
    mirror: guard((of, from) => end.mirror(of, from)),
    closeMirror: guard((mirror) => end.closeMirror(mirror)),
    claim: guard((as, o) => end.claim(as, o)),
    confirm: guard((as, id) => end.confirm(as, id)),
    release: guard((as, id, may) => end.release(as, id, may)),
    send: guard((as, input) => end.send(as, input)),
  };
}

async function durableRun(seed: number): Promise<FiveAgentsEvidence> {
  let now = Date.parse("2026-12-10T09:00:00.000Z");
  const clock: Clock = { now: () => now, isoNow: () => new Date(now).toISOString() };
  // The bounds the synthetic proof runs with, so a full mailbox is reached before the send rate.
  const limits = { mailboxDepth: 8 };
  const home = (): JournalPeerService =>
    new JournalPeerService({
      journal: new JsonlMailboxJournal(join(dir, String(seed)), clock),
      clock: () => now,
      limits,
    });
  let service = home();

  // The second daemon: the delegated run's own scope, with the delegate's real participant.
  const remote = new JournalPeerService({ journal: new InMemoryMailboxJournal(clock), clock: () => now });
  const remoteScope = { kind: "run" as const, scopeId: peerRunScopeId(REMOTE_ROOT), rootRunId: REMOTE_ROOT };
  const real = await remote.register({
    scope: remoteScope,
    binding: { kind: "step", runId: REMOTE_ROOT, delegationId: "del-remote", nodeId: "worker" },
    groups: ["five"],
    label: "delegate",
    ownerPrincipalId: "delegate-ws-home",
    attempt: { stepRunId: "step-remote-1", agentId: "worker" },
    can: ["discover", "send", "receive"],
    deliveryMode: "tools",
    steer: false,
    inboxTurns: 1,
  });

  let down = false;
  const bridge = () =>
    createPeerBridge({
      home: localPeerBridgeEnd({
        service,
        scope: { kind: "run", scopeId: peerRunScopeId(ROOT), rootRunId: ROOT },
        workspaceId: HOME_WS,
        group: "five",
        binding: { kind: "step", runId: ROOT, delegationId: "del-delegate", nodeId: "delegate" },
        attempt: { stepRunId: "step-delegate-1" },
        ownerPrincipalId: "operator",
      }),
      remote: tunnelled(
        localPeerBridgeEnd({
          service: remote,
          scope: remoteScope,
          workspaceId: REMOTE_WS,
          group: "five",
          binding: { kind: "step", runId: REMOTE_ROOT, delegationId: "del-remote", nodeId: "worker" },
          attempt: { stepRunId: "step-remote-1" },
          ownerPrincipalId: "delegate-ws-home",
        }),
        () => down,
      ),
      limits: { maxBatchMessages: 16, maxBatchBytes: 64 * 1024 },
    });

  return runFiveAgents({
    service,
    seed,
    rootRunId: ROOT,
    level: "durable",
    advance: (ms) => (now += ms),
    // The sweeper's pass, which writes expiry on a journal-backed service.
    sweep: (scopeId) => service.sweep(scopeId),
    delegateOrigin: { workspaceId: REMOTE_WS, remoteParticipantId: real.participantId },
    // A daemon restart: a new service over the same JSONL journal, nothing carried in memory.
    restart: async () => (service = home()),
    dropTunnel: async () => {
      down = true;
      return {
        // A bridge built afresh each pass, over whichever home service is current, as a restarted
        // parent's session would: it reconciles from the journals, never from memory.
        forward: async () => void (await bridge().pump()),
        restore: async () => void (down = false),
        // A forwarded copy is admitted under the original's id and the recipient's (`bridgedIdempotencyKey`): one per crossing.
        copies: async (messageId) => {
          const key = bridgedIdempotencyKey(messageId, real.participantId);
          const page = await remote.messages(remoteScope.scopeId, { participantId: real.participantId, limit: 200 });
          return page.items.filter((m) => m.envelope.idempotencyKey === key).length;
        },
      };
    },
  });
}

describe("the five-agent proof, durable (#1856)", () => {
  const runs: FiveAgentsEvidence[] = [];

  it.each(SEEDS)("passes every required case with seed %i", async (seed) => {
    const evidence = await durableRun(seed);
    runs.push(evidence);
    expect(evidence.invariants.filter((invariant) => !invariant.held)).toEqual([]);
    expect(evidence.faults.filter((f) => f.result !== "passed")).toEqual([]);
    expect(evidence.faults.map((f) => f.fault).sort()).toEqual([...FIVE_AGENT_FAULTS].sort());
    expect(evidence).toMatchObject({ level: "durable", status: "passed", missing: [] });
    expect(evidence.invariants.map((i) => i.name)).toEqual(
      expect.arrayContaining([
        "a restart keeps every admitted message",
        "a dropped tunnel holds a delivery to the delegate pending, and nothing crosses",
        "once the tunnel is back the message crosses exactly once",
      ]),
    );
  });

  it("writes evidence the report renders as passed", async () => {
    if (runs.length === 0) for (const seed of SEEDS.slice(0, 2)) runs.push(await durableRun(seed));
    const path = process.env.ORRERY_PEER_EVIDENCE ?? join(dir, "evidence.json");
    await writeFiveAgentEvidence(path, runs);
    const written = JSON.parse(await readFile(path, "utf8")) as { note: string; runs: FiveAgentsEvidence[] };
    expect(written.note).toMatch(/^Durable proof/);
    const report = (await import(new URL("../../../tools/peer-evidence-report.js", import.meta.url).href)) as {
      renderPeerEvidence: (document: unknown) => string;
      overallStatus: (runs: unknown[]) => string;
    };
    expect(report.overallStatus(written.runs)).toBe("passed");
    expect(report.renderPeerEvidence(written)).toContain("**Level: durable.**");
  });
});
