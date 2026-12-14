/**
 * The five-agent proof against `FakePeerService` (#1856, #377 C5): every seed's conversation and
 * faults keep every invariant, a seed reproduces its run, and the evidence file is what C6's
 * report reads. Synthetic proof: without a durable restart and the bridge, a run is
 * `incomplete`, never `passed`. Set ORRERY_PEER_EVIDENCE to a path to keep the evidence of the seeds below.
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
    expect(evidence.level).toBe("synthetic");
    expect(evidence.size.agents).toBe(5);
    // Every required case has a result. The two this service cannot stage are skipped, so the
    // run is incomplete rather than passed; every other case ran and passed.
    expect(evidence.faults.map((f) => f.fault).sort()).toEqual([...FIVE_AGENT_FAULTS].sort());
    expect(evidence.faults.every((f) => f.required)).toBe(true);
    const skipped = evidence.faults.filter((f) => f.result === "skipped").map((f) => f.fault);
    expect(skipped.sort()).toEqual(["drop-tunnel", "restart-daemon"]);
    expect(evidence.faults.filter((f) => f.result === "failed")).toEqual([]);
    expect(evidence.status).toBe("incomplete");
    expect(evidence.missing.sort()).toEqual(["drop-tunnel", "restart-daemon"]);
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
      // No ordering closes the agent either needs, so both always run.
      expect(steer.result).toBe("passed");
      expect(shim.result).toBe("passed");
      expect(names).toContain("a steer message to an opted-in node is received into the running turn");
      expect(names).toContain("a checkpoint-only agent replaced by a shim session reads with tools");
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
    expect(evidence.faults.find((f) => f.fault === "restart-daemon")?.result).toBe("passed");
    // The other required cases were not selected: covered by nothing here, so not passed.
    expect(evidence.status).toBe("incomplete");
    expect(evidence.missing).toHaveLength(FIVE_AGENT_FAULTS.length - 2);
    expect(evidence.faults.find((f) => f.fault === "steer")?.outcome).toMatch(/not selected/);
  });

  it("passes only when every required case ran, and fails a run whose invariant broke", async () => {
    let now = Date.parse("2026-12-10T09:00:00.000Z");
    const service = new FakePeerService({ clock: () => now, limits: { mailboxDepth: 8 } });
    let dropped = 0;
    const whole = await runFiveAgents({
      service,
      seed: 11,
      advance: (ms) => (now += ms),
      restart: async () => service,
      dropTunnel: async () => {
        dropped++;
      },
    });
    expect(dropped).toBe(1);
    expect(whole.faults.every((f) => f.result === "passed")).toBe(true);
    expect(whole.status).toBe("passed");
    expect(whole.missing).toEqual([]);
    // Still synthetic: the hooks above are the driver's seams, not a daemon and a tunnel.
    expect(whole.level).toBe("synthetic");

    // A restart that loses admitted messages breaks an invariant: that case fails, and so does the run.
    let later = Date.parse("2026-12-10T09:00:00.000Z");
    const lossy = await runFiveAgents({
      service: new FakePeerService({ clock: () => later, limits: { mailboxDepth: 8 } }),
      seed: 11,
      advance: (ms) => (later += ms),
      restart: async () => new FakePeerService({ clock: () => later }),
      faults: ["restart-daemon"],
    });
    expect(lossy.faults.find((f) => f.fault === "restart-daemon")?.result).toBe("failed");
    expect(lossy.status).toBe("failed");
  });

  it("writes the evidence file the report is generated from", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-five-agents-"));
    try {
      const path = process.env.ORRERY_PEER_EVIDENCE ?? join(dir, "evidence.json");
      const evidence = runs.length ? runs : [await fixture(1)];
      await writeFiveAgentEvidence(path, evidence);
      const written = JSON.parse(await readFile(path, "utf8")) as {
        kind: string;
        version: number;
        runs: FiveAgentsEvidence[];
        note: string;
      };
      expect(written.kind).toBe("orrery.peer-five-agents.report-input");
      expect(written.version).toBe(2);
      expect(written.note).toMatch(/not a native five-agent qualification/);
      expect(written.runs).toHaveLength(evidence.length);
      expect(written.note).toMatch(/no latency promise/);
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });
});
