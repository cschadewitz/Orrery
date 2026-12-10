// The five-agent evidence report (#1856, C6): rendered from a real run of the proof, honest about
// its level and about skipped cases, and loud on a file that is not evidence.
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import {
  FIVE_AGENT_FAULTS,
  FakePeerService,
  runFiveAgents,
  writeFiveAgentEvidence,
} from "../../packages/testing/src/index.js";
import { REQUIRED_CASES, renderPeerEvidence } from "../peer-evidence-report.js";

async function evidence(seeds, hooks = false) {
  const runs = [];
  for (const seed of seeds) {
    let now = Date.parse("2026-12-10T09:00:00.000Z");
    const service = new FakePeerService({ clock: () => now, limits: { mailboxDepth: 8 } });
    const seams = hooks ? { restart: async () => service, dropTunnel: async () => {} } : {};
    runs.push(await runFiveAgents({ service, seed, advance: (ms) => (now += ms), ...seams }));
  }
  return { kind: "orrery.peer-five-agents.report-input", version: 2, note: "test size", runs };
}

/** Run the command line on `doc`; its exit status and the report it wrote. */
async function command(doc) {
  const dir = mkdtempSync(join(tmpdir(), "orrery-peer-report-"));
  try {
    const input = join(dir, "evidence.json");
    const output = join(dir, "report.md");
    await writeFiveAgentEvidence(input, doc.runs);
    let status = 0;
    try {
      execFileSync(process.execPath, ["tools/peer-evidence-report.js", input, "--out", output], { stdio: "pipe" });
    } catch (error) {
      status = error.status;
    }
    return { status, report: readFileSync(output, "utf8") };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

describe("the peer evidence report", () => {
  it("says the proof is synthetic and that skipped required cases leave it incomplete", async () => {
    const doc = await evidence([1, 1856]);
    const report = renderPeerEvidence(doc);
    expect(report).toContain("**Level: synthetic.** Fixture evidence:");
    expect(report).toContain("It is not a native five-agent qualification of an installed Orrery.");
    expect(report).toContain("Overall: *incomplete*. 2 seeded runs: 0 passed, 2 incomplete, 0 failed.");
    expect(report).toContain("They make no latency promise.");
    expect(report).toMatch(
      /\| 1856 \| synthetic \| \*incomplete\* \| \d+ \| \d+ \| 9 of 11 \| restart-daemon, drop-tunnel \|/,
    );
    expect(report).toContain("| drop-tunnel | 0 | 0 | 2 | needs the delegation bridge (B6) |");
    expect(report).toContain("| steer | 2 | 0 | 0 | — |");
    expect(report).toMatch(/All \d+ invariants held/);
    expect(report).toContain("- a replayed send admits nothing new");
    // Nothing failed, but a skipped case is not a pass: the command line says incomplete.
    expect((await command(doc)).status).toBe(3);
  });

  it("reports a required case the evidence leaves out as missing, and the run as incomplete", async () => {
    const doc = await evidence([2], true);
    const run = doc.runs[0];
    run.faults = run.faults.filter((f) => f.fault !== "steer");
    run.status = "incomplete";
    run.missing = ["steer"];
    const { status, report } = await command(doc);
    expect(status).toBe(3);
    expect(report).toContain("| steer | 0 | 0 | 1 | not in the evidence |");
    expect(report).toMatch(/\| 2 \| synthetic \| \*incomplete\* \| \d+ \| \d+ \| 10 of 11 \| steer \|/);
  });

  it("refuses a run whose recorded status claims more than its results", async () => {
    const doc = await evidence([4]);
    // Skipped the restart and the tunnel, yet says passed: the report will not render it as a pass.
    doc.runs[0].status = "passed";
    expect(() => renderPeerEvidence(doc)).toThrow(/recorded as passed, but its results are incomplete/);
    const odd = await evidence([4]);
    odd.runs[0].faults[0].result = "maybe";
    expect(() => renderPeerEvidence(odd)).toThrow(/unknown name or result/);
  });

  it("requires exactly the cases the driver knows", () => {
    expect(REQUIRED_CASES).toEqual([...FIVE_AGENT_FAULTS]);
  });

  it("passes only when every required case ran", async () => {
    const doc = await evidence([2], true);
    const { status, report } = await command(doc);
    expect(report).toContain("Overall: passed. 1 seeded run: 1 passed, 0 incomplete, 0 failed.");
    expect(status).toBe(0);
  });

  it("lists a broken invariant and exits non-zero from the command line", async () => {
    const doc = await evidence([3]);
    doc.runs[0].status = "failed";
    doc.runs[0].invariants.push({ name: "a made-up rule", held: false, detail: "for the test" });
    expect(renderPeerEvidence(doc)).toContain("- seed 3: a made-up rule (for the test)");
    const { status, report } = await command(doc);
    expect(status).toBe(1);
    expect(report).toContain("| 3 | synthetic | **failed** |");
  });

  it("refuses a file that is not evidence", () => {
    expect(() => renderPeerEvidence({ kind: "something-else", version: 2, runs: [] })).toThrow(
      /not five-agent evidence/,
    );
    // Version 1 had a bare `passed` that counted skipped cases as fine: refused, not misread.
    expect(() => renderPeerEvidence({ kind: "orrery.peer-five-agents.report-input", version: 1, runs: [] })).toThrow(
      /version 2/,
    );
  });
});
