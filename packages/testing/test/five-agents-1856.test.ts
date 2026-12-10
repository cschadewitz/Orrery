/**
 * The five-agent proof against `FakePeerService` (#1856, #377 C5): every seed's conversation and
 * faults keep every invariant, a seed reproduces its run, and the evidence file is what C6's
 * report reads. Set ORRERY_PEER_EVIDENCE to a path to keep the evidence of the seeds below.
 */
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import {
  FIVE_AGENT_FAULTS,
  FakePeerService,
  runFiveAgents,
  seededRandom,
  writeFiveAgentEvidence,
  type FiveAgentsEvidence,
} from "../src/index.js";

const SEEDS = [1, 2, 3, 7, 42, 377, 1856, 20261210];

function fixture(seed: number, mailboxDepth = 8) {
  let now = Date.parse("2026-12-10T09:00:00.000Z");
  const service = new FakePeerService({ clock: () => now, limits: { mailboxDepth } });
  return runFiveAgents({ service, seed, advance: (ms) => (now += ms) });
}

describe("the five-agent proof", () => {
  const runs: FiveAgentsEvidence[] = [];

  it.each(SEEDS)("holds every invariant with seed %i", async (seed) => {
    const evidence = await fixture(seed);
    runs.push(evidence);
    expect(evidence.invariants.filter((invariant) => !invariant.held)).toEqual([]);
    expect(evidence.passed).toBe(true);
    expect(evidence.size.agents).toBe(5);
    // Every fault was applied or says why not; the two this service cannot stage say so.
    expect(evidence.faults.map((f) => f.fault).sort()).toEqual([...FIVE_AGENT_FAULTS].sort());
    const skipped = evidence.faults.filter((f) => !f.applied).map((f) => f.fault);
    expect(skipped).toEqual(expect.arrayContaining(["restart-daemon", "drop-tunnel"]));
    expect(evidence.participants.find((p) => p.label === "delegate")?.bridged).toBe(true);
    expect(evidence.states.pending ?? 0).toBe(0);
  });

  it("reproduces a run from its seed, and orders faults differently by seed", async () => {
    const a = await fixture(1856);
    const b = await fixture(1856);
    expect(b).toEqual(a);
    const orders = new Set(
      await Promise.all(SEEDS.map(async (seed) => (await fixture(seed)).faults.map((f) => f.fault).join())),
    );
    expect(orders.size).toBeGreaterThan(1);
    expect(seededRandom(5)()).toBe(seededRandom(5)());
  });

  it("covers the shim replacement and the steer case on every seed", async () => {
    for (const seed of SEEDS) {
      const evidence = await fixture(seed);
      const names = evidence.invariants.map((invariant) => invariant.name);
      const steer = evidence.faults.find((f) => f.fault === "steer")!;
      const shim = evidence.faults.find((f) => f.fault === "replace-session-with-shim")!;
      // Applied unless an earlier fault in this seed's order closed the agent it needs.
      if (steer.applied)
        expect(names).toContain("a steer message to an opted-in node is received into the running turn");
      else expect(steer.outcome).toMatch(/closed/);
      if (shim.applied) expect(names).toContain("a checkpoint-only agent replaced by a shim session reads with tools");
      else expect(shim.outcome).toMatch(/closed/);
    }
  });

  it("kills the daemon when the service can be rebuilt over its journal", async () => {
    let now = Date.parse("2026-12-10T09:00:00.000Z");
    const service = new FakePeerService({ clock: () => now, limits: { mailboxDepth: 8 } });
    // The fake keeps its state in memory, so "rebuilding" it is handing the same one back: this
    // checks the driver's restart path. A4's JournalPeerService over a JSONL journal is the real case.
    const evidence = await runFiveAgents({
      service,
      seed: 9,
      advance: (ms) => (now += ms),
      restart: async () => service,
      faults: ["restart-daemon", "replay-send"],
    });
    expect(evidence.faults.find((f) => f.fault === "restart-daemon")?.applied).toBe(true);
    expect(evidence.passed).toBe(true);
  });

  it("writes the evidence file the report is generated from", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-five-agents-"));
    try {
      const path = process.env.ORRERY_PEER_EVIDENCE ?? join(dir, "evidence.json");
      const evidence = runs.length ? runs : [await fixture(1)];
      await writeFiveAgentEvidence(path, evidence);
      const written = JSON.parse(await readFile(path, "utf8")) as {
        kind: string;
        runs: FiveAgentsEvidence[];
        note: string;
      };
      expect(written.kind).toBe("orrery.peer-five-agents.report-input");
      expect(written.runs).toHaveLength(evidence.length);
      expect(written.note).toMatch(/no latency promise/);
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });
});
